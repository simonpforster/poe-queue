//! The poe-trade-tracker client against a stand-in that answers wrongly:
//! malformed, truncated, wrong-typed, extreme and huge bodies, and every
//! error status. Whatever it answers the client must not panic, must return a
//! typed error or values it can show, and must not hang. Local stand-ins
//! only. Run longer with
//! `PROPTEST_CASES=20000 cargo test -p poe-queue-adapter --release --test fuzz_tracker`.

mod support;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderName, HeaderValue, StatusCode, header};
use axum::response::IntoResponse;
use poe_queue_adapter::outbound::tracker::HttpPriceTracker;
use poe_queue_application::port::outbound::tracker::{
    BatchOutcome, ClientKey, PriceTracker, PriceUnit, Realm, Resolution, TrackerError, TrackerId,
    TrackerQuery, ViewReport,
};
use poe_queue_domain::time::from_unix_seconds;
use proptest::prelude::*;
use serde_json::{Value, json};

const ID: &str = "1e78fd4b61b6b51320a9c4d1aa774b54";
const OTHER: &str = "512cd477ca5774eef3ddcbcafa922aef";
const LINK: &str = "https://www.pathofexile.com/trade2/search/poe2/Standard/x";

#[derive(Clone)]
struct Reply {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
    headers: Vec<(&'static str, String)>,
}

impl Reply {
    fn json(value: &Value) -> Self {
        Self::raw(200, value.to_string().into_bytes())
    }

    fn raw(status: u16, body: Vec<u8>) -> Self {
        Self {
            status,
            content_type: "application/json",
            body,
            headers: vec![],
        }
    }
}

/// A tracker that gives the one answer it was last told to.
struct Stub {
    rt: tokio::runtime::Runtime,
    reply: Arc<Mutex<Reply>>,
    base: String,
}

impl Stub {
    fn new() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let reply = Arc::new(Mutex::new(Reply::raw(200, b"{}".to_vec())));
        let app = Router::new()
            .fallback(|State(reply): State<Arc<Mutex<Reply>>>| async move {
                let reply = reply.lock().unwrap().clone();
                let mut res = (
                    StatusCode::from_u16(reply.status).unwrap(),
                    [(header::CONTENT_TYPE, reply.content_type)],
                    reply.body,
                )
                    .into_response();
                for (name, value) in reply.headers {
                    if let Ok(value) = HeaderValue::from_str(&value) {
                        res.headers_mut()
                            .insert(HeaderName::from_static(name), value);
                    }
                }
                res
            })
            .with_state(reply.clone());
        let base = rt.block_on(support::serve(app));
        Self { rt, reply, base }
    }

    fn client(&self, token: Option<&str>) -> HttpPriceTracker {
        HttpPriceTracker::with_timeout(&self.base, token, Duration::from_secs(5)).unwrap()
    }

    fn answer(&self, reply: Reply) {
        *self.reply.lock().unwrap() = reply;
    }
}

fn id() -> TrackerId {
    TrackerId::parse(ID).unwrap()
}

fn scalar() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<u64>().prop_map(Value::from),
        (-1e30f64..1e30).prop_map(Value::from),
        prop::sample::select(vec![
            0.0,
            -0.0,
            -1.0,
            1e-300,
            5e-324,
            1e300,
            f64::MAX,
            f64::MIN,
            4_294_967_296.0,
            -4_294_967_296.0,
            9_007_199_254_740_993.0,
        ])
        .prop_map(Value::from),
        "[ -~]{0,12}".prop_map(Value::from),
        any::<String>().prop_map(Value::from),
    ]
}

/// A value of any shape.
fn any_json() -> impl Strategy<Value = Value> {
    scalar().prop_recursive(3, 32, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::hash_map("[a-z_]{1,12}", inner, 0..5)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

/// Mostly the right thing, sometimes any other thing.
fn field(good: impl Strategy<Value = Value> + 'static) -> BoxedStrategy<Value> {
    prop_oneof![8 => good, 3 => scalar(), 1 => any_json()].boxed()
}

fn price_number() -> BoxedStrategy<Value> {
    prop_oneof![
        4 => (0.0f64..1e6).prop_map(Value::from),
        1 => prop::sample::select(vec![
            0.0, -0.0, -1.0, -1e-300, 1e-300, 1e300, f64::MAX, f64::MIN, f64::MIN_POSITIVE,
        ])
        .prop_map(Value::from),
        1 => Just(Value::Null),
    ]
    .boxed()
}

fn secs() -> BoxedStrategy<Value> {
    prop_oneof![
        4 => (1_700_000_000i64..1_900_000_000).prop_map(Value::from),
        1 => prop::sample::select(vec![
            0i64, -1, i64::MIN, i64::MAX, 253_402_300_800, -62_135_596_801, 1 << 40,
        ])
        .prop_map(Value::from),
    ]
    .boxed()
}

fn icon() -> BoxedStrategy<Value> {
    prop_oneof![
        2 => Just(json!("https://web.poecdn.com/gen/image/x.png")),
        1 => prop::sample::select(vec![
            "https://web.poecdn.com/\"onerror=\"x", "https://web.poecdn.com.evil.test/a.png",
            "javascript:alert(1)", "//evil.test/a.png", "https://web.poecdn.com/a b", "",
            "https://web.poecdn.com\\@evil.test/a",
        ])
        .prop_map(Value::from),
        1 => Just(Value::Null),
    ]
    .boxed()
}

fn price() -> BoxedStrategy<Value> {
    (
        field(secs()),
        field(
            prop::sample::select(vec!["priced", "no_listings", "expired", "no_rates", "new"])
                .prop_map(Value::from),
        ),
        field(price_number()),
        field(price_number()),
        field(
            prop::sample::select(vec![0u64, 1, 12, 4_294_967_295, 4_294_967_296])
                .prop_map(Value::from),
        ),
        field(prop::sample::select(vec!["exalted", "divine", "", "<zq"]).prop_map(Value::from)),
        field(icon().prop_map(|i| json!({"name": "<zq", "type_line": "x", "icon": i}))),
    )
        .prop_map(|(t, o, m, c, n, cur, item)| {
            json!({"taken_at": t, "outcome": o, "median": m, "cheapest": c, "total": n,
                   "currency": cur, "cheapest_item": item})
        })
        .boxed()
}

fn state() -> BoxedStrategy<Value> {
    field(
        prop::sample::select(vec![
            "pending", "active", "dormant", "expired", "ended", "new", "",
        ])
        .prop_map(Value::from),
    )
}

fn hex_id() -> BoxedStrategy<Value> {
    field(
        prop::sample::select(vec![
            ID,
            OTHER,
            "",
            "ZZ",
            "1E78FD4B61B6B51320A9C4D1AA774B54",
            "../x",
        ])
        .prop_map(Value::from),
    )
}

fn latest_body() -> BoxedStrategy<Value> {
    let item = (hex_id(), state(), field(price()))
        .prop_map(|(i, s, l)| json!({"id": i, "state": s, "latest": l}));
    prop_oneof![
        8 => (
            field(prop::collection::vec(item, 0..5).prop_map(Value::from)),
            field(prop::collection::vec(hex_id(), 0..3).prop_map(Value::from)),
        )
            .prop_map(|(items, nf)| json!({"items": items, "not_found": nf})),
        1 => any_json(),
    ]
    .boxed()
}

fn history_body() -> BoxedStrategy<Value> {
    let point = (
        field(secs()),
        field(price_number()),
        field(price_number()),
        field(price_number()),
        field(prop::sample::select(vec![0u64, 9, 4_294_967_296]).prop_map(Value::from)),
        field(prop::sample::select(vec!["priced", "no_listings", "x"]).prop_map(Value::from)),
    )
        .prop_map(|(t, m, l, h, n, o)| json!({"t": t, "median": m, "low": l, "high": h, "total": n, "outcome": o}));
    prop_oneof![
        8 => (
            field(prop::sample::select(vec!["exalted", "divine", "<zq", ""]).prop_map(Value::from)),
            field(prop::sample::select(vec!["1h", "15m", "6h", "1d", "5m", ""]).prop_map(Value::from)),
            field(prop::collection::vec(point, 0..8).prop_map(Value::from)),
        )
            .prop_map(|(c, r, p)| json!({"currency": c, "resolution": r, "points": p})),
        1 => any_json(),
    ]
    .boxed()
}

fn search_body() -> BoxedStrategy<Value> {
    prop_oneof![
        8 => (hex_id(), state(), field(price()), field(secs()))
            .prop_map(|(i, s, l, n)| json!({"id": i, "state": s, "latest": l, "next_refresh_at": n})),
        1 => any_json(),
    ]
    .boxed()
}

fn batch_body() -> BoxedStrategy<Value> {
    let item = (
        field(prop::sample::select(vec![0u64, 1, 2, 99, u64::MAX]).prop_map(Value::from)),
        field(prop::sample::select(vec!["created", "existing", "invalid", "new"]).prop_map(Value::from)),
        hex_id(),
        state(),
        field(any_json()),
    )
        .prop_map(|(index, r, i, s, p)| json!({"index": index, "result": r, "id": i, "state": s, "problem": p}));
    prop_oneof![
        8 => field(prop::collection::vec(item, 0..6).prop_map(Value::from))
            .prop_map(|r| json!({"results": r})),
        1 => any_json(),
    ]
    .boxed()
}

fn status_body() -> BoxedStrategy<Value> {
    prop_oneof![
        8 => (
            field(any::<bool>().prop_map(Value::from)),
            field(secs()),
            field(price_number().prop_map(|n| json!({"stretch_factor": n}))),
        )
            .prop_map(|(p, u, s)| json!({"paused": p, "paused_until": u, "scheduler": s})),
        1 => any_json(),
    ]
    .boxed()
}

fn queries() -> Vec<TrackerQuery> {
    vec![
        TrackerQuery::Link(LINK.into()),
        TrackerQuery::Query {
            realm: Realm::Poe2,
            league: "Standard".into(),
            json: "{\"type\":\"Spark\"}".into(),
        },
    ]
}

fn views() -> Vec<ViewReport> {
    vec![ViewReport {
        id: id(),
        client: ClientKey::from_bytes([7; 16]),
    }]
}

fn sensible(p: Option<f64>) -> bool {
    p.is_none_or(|p| p.is_finite() && p >= 0.0)
}

fn history(
    stub: &Stub,
) -> Result<poe_queue_application::port::outbound::tracker::History, TrackerError> {
    stub.rt.block_on(stub.client(None).history(
        &id(),
        from_unix_seconds(1_800_000_000).unwrap(),
        from_unix_seconds(1_800_007_200).unwrap(),
        Resolution::Hour,
        PriceUnit::Base,
    ))
}

/// Each case is a real request, so fewer by default; `PROPTEST_CASES` sets it.
fn config() -> ProptestConfig {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|c| c.parse().ok())
        .unwrap_or(48);
    ProptestConfig {
        cases,
        ..ProptestConfig::default()
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn latest_prices_of_any_shape_are_read_or_refused_cleanly(body in latest_body()) {
        let stub = stub();
        stub.answer(Reply::json(&body));
        let got = stub.rt.block_on(stub.client(None).latest_many(&[id(), TrackerId::parse(OTHER).unwrap()], PriceUnit::Base));
        if let Ok(got) = got {
            for item in got.items {
                if let Some(latest) = item.latest {
                    prop_assert!(sensible(latest.median) && sensible(latest.cheapest), "{latest:?}");
                    if let Some(icon) = latest.cheapest_item.and_then(|i| i.icon) {
                        prop_assert!(icon.as_str().starts_with("https://web.poecdn.com/"));
                        prop_assert!(!icon.as_str().contains(['"', '\'', '<', '>', '\\', ' ']));
                    }
                }
            }
        }
    }

    #[test]
    fn a_history_of_any_shape_is_read_or_refused_cleanly(body in history_body()) {
        let stub = stub();
        stub.answer(Reply::json(&body));
        if let Ok(h) = history(&stub) {
            for p in h.points {
                prop_assert!(sensible(p.median) && sensible(p.low) && sensible(p.high), "{p:?}");
            }
        }
    }

    #[test]
    fn a_registration_of_any_shape_is_taken_or_refused_cleanly(body in search_body()) {
        let stub = stub();
        stub.answer(Reply::json(&body));
        let one = stub.rt.block_on(stub.client(Some("t")).register(&queries()[0], None));
        if let Ok(found) = one {
            prop_assert_eq!(found.id.as_str().len(), 32);
        }
    }

    #[test]
    fn a_batch_answer_of_any_shape_gives_one_outcome_per_query(body in batch_body()) {
        let stub = stub();
        stub.answer(Reply::json(&body));
        let qs = queries();
        if let Ok(out) = stub.rt.block_on(stub.client(Some("t")).register_batch(&qs)) {
            prop_assert_eq!(out.len(), qs.len());
            for o in out {
                if let BatchOutcome::Taken { id, .. } = o {
                    prop_assert_eq!(id.as_str().len(), 32);
                }
            }
        }
    }

    #[test]
    fn a_status_of_any_shape_is_read_or_refused_cleanly(body in status_body()) {
        let stub = stub();
        stub.answer(Reply::json(&body));
        if let Ok(s) = stub.rt.block_on(stub.client(None).status()) {
            prop_assert!(sensible(s.stretch_factor));
        }
    }

    #[test]
    fn views_answers_never_fail_a_report_that_was_accepted(body in any_json()) {
        let stub = stub();
        stub.answer(Reply { status: 202, ..Reply::json(&body) });
        // The tracker took the views; what it says back only adds a count.
        let sent = stub.rt.block_on(stub.client(Some("t")).report_views(&views()));
        prop_assert!(sent.is_ok(), "{sent:?}");
    }

    #[test]
    fn junk_bytes_are_an_invalid_response_not_a_panic(bytes in prop::collection::vec(any::<u8>(), 0..400)) {
        let stub = stub();
        stub.answer(Reply::raw(200, bytes));
        let err = history(&stub);
        prop_assert!(matches!(err, Ok(_) | Err(TrackerError::InvalidResponse(_))), "{err:?}");
    }

    /// Any status, any body, any Retry-After: an error that says what to do.
    #[test]
    fn error_statuses_map_to_typed_errors(
        status in prop::sample::select(vec![
            400u16, 401, 403, 404, 408, 413, 418, 422, 429, 500, 502, 503, 504,
        ]),
        kind in prop::sample::select(vec![
            "search-not-found", "route-not-found", "other", "", "problem-", "x/problem-search-not-found/y",
        ]),
        detail in prop_oneof![any::<String>(), Just(String::new())],
        retry in prop::sample::select(vec!["0", "1", "30", "3601", "99999999999999999999", "-5", "soon", "Wed, 21 Oct 2026 07:28:00 GMT", ""]),
        body_retry in prop::option::of(any::<u64>()),
    ) {
        let stub = stub();
        let mut reply = Reply::json(&json!({
            "type": format!("/api/v1/docs#problem-{kind}"), "title": kind, "status": status,
            "detail": detail, "retry_after_s": body_retry,
        }));
        reply.status = status;
        reply.headers.push(("retry-after", retry.to_string()));
        stub.answer(reply);
        let err = history(&stub).unwrap_err();
        if let TrackerError::RateLimited { retry_after_secs } = err {
            prop_assert!((1..=3600).contains(&retry_after_secs), "{retry_after_secs}");
            prop_assert_eq!(status, 429);
        } else {
            prop_assert!(status != 429, "{err:?}");
        }
        // Without a token a refusal is the tracker's own, never ours.
        prop_assert!(!matches!(err, TrackerError::Unauthorized));
    }
}

thread_local! {
    static STUB: Arc<Stub> = Arc::new(Stub::new());
}

/// One stand-in per test thread: a runtime and a port apiece, not per case.
fn stub() -> Arc<Stub> {
    STUB.with(Arc::clone)
}

#[test]
fn a_hung_tracker_times_out_instead_of_waiting_forever() {
    let stub = Stub::new();
    // Headers promise a body that never arrives.
    stub.answer(Reply {
        headers: vec![("content-length", "1000000".into())],
        ..Reply::raw(200, b"{\"items\":".to_vec())
    });
    let client =
        HttpPriceTracker::with_timeout(&stub.base, None, Duration::from_millis(500)).unwrap();
    let started = Instant::now();
    let got = stub
        .rt
        .block_on(client.latest_many(&[id()], PriceUnit::Base));
    assert!(got.is_err());
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
}

/// One item the client can't read is dropped, not the whole read (the comment
/// on `latest_many` says so for ids and times; a count is the same kind of fault).
#[test]
#[ignore = "finding: one item with an out-of-range `total` fails the whole /latest page"]
fn one_item_with_a_count_out_of_range_does_not_lose_the_others() {
    let stub = Stub::new();
    let good = json!({"id": ID, "state": "active", "latest": {
        "taken_at": 1_800_000_000, "outcome": "priced", "median": 4.0, "cheapest": 3.0,
        "total": 5, "currency": "exalted"}});
    let bad = json!({"id": OTHER, "state": "active", "latest": {
        "taken_at": 1_800_000_000, "outcome": "priced", "median": 4.0, "cheapest": 3.0,
        "total": -1, "currency": "exalted"}});
    stub.answer(Reply::json(&json!({"items": [bad, good], "not_found": []})));
    let got = stub
        .rt
        .block_on(stub.client(None).latest_many(&[id()], PriceUnit::Base))
        .expect("the readable item is still good");
    assert_eq!(got.items.len(), 1);
}

#[test]
#[ignore = "finding: a tracker answer has no size limit, so a runaway answer is read whole"]
fn a_runaway_answer_is_refused_not_buffered() {
    let stub = Stub::new();
    let pad = "x".repeat(1 << 20);
    let items: Vec<Value> = (0..64).map(|_| json!({"id": ID, "state": pad})).collect();
    stub.answer(Reply::json(&json!({"items": items, "not_found": []})));
    let got = stub
        .rt
        .block_on(stub.client(None).latest_many(&[id()], PriceUnit::Base));
    assert!(
        got.is_err(),
        "a 64 MiB answer to a 100-id read was accepted"
    );
}

#[test]
#[ignore = "finding: a tracker's `detail` goes into errors, and so into logs, with its control characters"]
fn an_error_detail_cannot_forge_a_log_line() {
    let stub = Stub::new();
    let mut reply = Reply::json(
        &json!({"type": "/x#problem-other", "detail": "boom\nERROR forged line\u{1b}[31m"}),
    );
    reply.status = 503;
    stub.answer(reply);
    let err = history(&stub).unwrap_err().to_string();
    assert!(!err.contains(['\n', '\r', '\u{1b}']), "{err:?}");
}
