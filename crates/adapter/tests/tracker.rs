//! The poe-trade-tracker client against a stand-in tracker (ADR 0018).

mod support;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use poe_queue_adapter::outbound::tracker::HttpPriceTracker;
use poe_queue_application::port::outbound::tracker::{
    BatchOutcome, ClientKey, PriceTracker, PriceUnit, Realm, Resolution, TrackedOutcome,
    TrackedState, TrackerError, TrackerId, TrackerQuery, ViewReport,
};
use poe_queue_domain::time::from_unix_seconds;
use serde_json::{Value, json};
use support::serve;

const ID: &str = "1e78fd4b61b6b51320a9c4d1aa774b54";
const OTHER: &str = "512cd477ca5774eef3ddcbcafa922aef";
const CLIENT: &str = "00112233445566778899aabbccddeeff";
const TOKEN: &str = "s3cret-token.value";
const LINK: &str = "https://www.pathofexile.com/trade2/search/poe2/Standard/x";

/// One request the stand-in saw.
struct Call {
    method: String,
    path: String,
    bearer: Option<String>,
    body: Value,
}

type Seen = Arc<Mutex<Vec<Call>>>;
/// Answers the n-th request (from 0) with its path and body.
type Answer = Arc<dyn Fn(usize, &str, &Value) -> Response + Send + Sync>;

fn id(s: &str) -> TrackerId {
    TrackerId::parse(s).unwrap()
}

fn price(median: f64) -> Value {
    json!({"taken_at": 1_798_031_661, "outcome": "priced", "median": median,
           "cheapest": 3.5, "total": 12, "currency": "exalted"})
}

fn problem(status: StatusCode, kind: &str, detail: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/problem+json")],
        json!({"type": format!("/api/v1/docs#problem-{kind}"), "title": kind,
               "status": status.as_u16(), "detail": detail})
        .to_string(),
    )
        .into_response()
}

fn ok(answer: &str) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        answer.to_string(),
    )
        .into_response()
}

/// A stand-in that records each request and answers with `answer`.
async fn tracker(
    answer: impl Fn(usize, &str, &Value) -> Response + Send + Sync + 'static,
) -> (String, Seen) {
    let seen = Seen::default();
    let answer: Answer = Arc::new(answer);
    let app =
        Router::new()
            .fallback(
                |State((seen, answer)): State<(Seen, Answer)>,
                 headers: HeaderMap,
                 request: Request| async move {
                    let method = request.method().to_string();
                    let path = request
                        .uri()
                        .path_and_query()
                        .map_or_else(String::new, ToString::to_string);
                    let bearer = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .map(ToString::to_string);
                    let bytes = axum::body::to_bytes(request.into_body(), 1 << 20)
                        .await
                        .unwrap();
                    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
                    let n = {
                        let mut seen = seen.lock().unwrap();
                        seen.push(Call {
                            method,
                            path: path.clone(),
                            bearer,
                            body: body.clone(),
                        });
                        seen.len() - 1
                    };
                    answer(n, &path, &body)
                },
            )
            .with_state((seen.clone(), answer));
    (serve(app).await, seen)
}

/// The ids a `/latest` call asked for, answered one item each, active.
fn echo_latest(path: &str) -> Response {
    let ids = path
        .split("ids=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    let items: Vec<Value> = ids
        .split(',')
        .map(|i| json!({"id": i, "state": "active", "currency": "exalted", "latest": price(4.5)}))
        .collect();
    ok(&json!({"items": items, "not_found": []}).to_string())
}

fn working(_: usize, path: &str, body: &Value) -> Response {
    if path.starts_with("/api/v1/latest") {
        echo_latest(path)
    } else if path.contains("/history") {
        ok(&json!({
            "id": ID, "currency": "exalted", "unit": "base", "resolution": "1h",
            "from": 0, "to": 7200,
            "points": [
                {"t": 0, "median": 4.0, "low": 3.0, "high": 5.0, "total": 9, "outcome": "priced"},
                {"t": 3600, "median": null, "low": null, "high": null, "total": 0, "outcome": "no_listings"},
            ]
        })
        .to_string())
    } else if path == "/api/v1/status" {
        ok(&json!({"paused": true, "paused_until": 1_798_035_261,
                   "scheduler": {"running": true, "stretch_factor": 1.5},
                   "budget": {}, "queue": {}})
        .to_string())
    } else if path == "/api/v1/views" {
        let n = body["views"].as_array().map_or(0, Vec::len);
        (
            StatusCode::ACCEPTED,
            ok(&json!({"accepted": n, "unknown": 0}).to_string()),
        )
            .into_response()
    } else if path == "/api/v1/searches" {
        let status = if body.get("client").is_some() {
            StatusCode::OK
        } else {
            StatusCode::CREATED
        };
        (
            status,
            ok(
                &json!({"id": ID, "realm": "poe2", "league": "Standard", "label": "x",
                       "state": "pending", "refresh_interval_s": 3600, "latest": null,
                       "next_refresh_at": 1_798_035_261})
                .to_string(),
            ),
        )
            .into_response()
    } else {
        problem(StatusCode::NOT_FOUND, "route-not-found", "no")
    }
}

fn client(base: &str, token: Option<&str>) -> HttpPriceTracker {
    HttpPriceTracker::new(base, token).unwrap()
}

fn report() -> ViewReport {
    ViewReport {
        id: id(ID),
        client: ClientKey::parse(CLIENT).unwrap(),
    }
}

async fn history_error(base: &str) -> TrackerError {
    client(base, None)
        .history(
            &id(ID),
            from_unix_seconds(0).unwrap(),
            from_unix_seconds(3600).unwrap(),
            Resolution::Hour,
            PriceUnit::Base,
        )
        .await
        .unwrap_err()
}

#[tokio::test]
async fn reads_the_latest_prices_of_many_searches() {
    let (base, seen) = tracker(|_, path, _| {
        if path.starts_with("/api/v1/latest") {
            ok(&json!({
                "items": [
                    {"id": ID, "state": "active", "currency": "exalted", "latest": price(4.5)},
                    {"id": OTHER, "state": "dormant", "currency": "exalted", "latest": null},
                ],
                "not_found": ["ffffffffffffffffffffffffffffffff"]
            })
            .to_string())
        } else {
            unreachable!()
        }
    })
    .await;
    let latest = client(&base, None)
        .latest_many(&[id(ID), id(OTHER)], PriceUnit::Divine)
        .await
        .unwrap();
    assert_eq!(latest.items.len(), 2);
    assert_eq!(latest.items[0].state, TrackedState::Active);
    let first = latest.items[0].latest.as_ref().unwrap();
    assert_eq!(first.median, Some(4.5));
    assert_eq!(first.outcome, TrackedOutcome::Priced);
    assert_eq!(first.taken_at, from_unix_seconds(1_798_031_661).unwrap());
    assert_eq!(latest.items[1].state, TrackedState::Dormant);
    assert!(latest.items[1].latest.is_none());
    assert_eq!(latest.not_found, [id("ffffffffffffffffffffffffffffffff")]);
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].method, "GET");
    assert_eq!(
        seen[0].path,
        format!("/api/v1/latest?ids={ID},{OTHER}&unit=divine")
    );
}

#[tokio::test]
async fn many_ids_go_in_calls_of_a_hundred_and_the_answers_merge() {
    let (base, seen) = tracker(working).await;
    let ids: Vec<_> = (0..250).map(|n| id(&format!("{n:032x}"))).collect();
    let latest = client(&base, None)
        .latest_many(&ids, PriceUnit::Base)
        .await
        .unwrap();
    let sizes: Vec<usize> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|c| {
            c.path
                .split("ids=")
                .nth(1)
                .unwrap()
                .split('&')
                .next()
                .unwrap()
                .split(',')
                .count()
        })
        .collect();
    assert_eq!(sizes, [100, 100, 50]);
    let got: Vec<_> = latest.items.iter().map(|i| i.id.clone()).collect();
    assert_eq!(got, ids, "every chunk's items, in the order asked");
}

#[tokio::test]
async fn a_failing_second_chunk_fails_the_read() {
    let (base, seen) = tracker(|n, path, body| {
        if n == 1 {
            problem(StatusCode::INTERNAL_SERVER_ERROR, "storage", "down")
        } else {
            working(n, path, body)
        }
    })
    .await;
    let ids: Vec<_> = (0..150).map(|n| id(&format!("{n:032x}"))).collect();
    let err = client(&base, None)
        .latest_many(&ids, PriceUnit::Base)
        .await
        .unwrap_err();
    assert!(matches!(err, TrackerError::Unavailable(_)), "{err:?}");
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn reads_a_history() {
    let (base, seen) = tracker(working).await;
    let history = client(&base, None)
        .history(
            &id(ID),
            from_unix_seconds(0).unwrap(),
            from_unix_seconds(7200).unwrap(),
            Resolution::Hour,
            PriceUnit::Base,
        )
        .await
        .unwrap();
    assert_eq!(history.currency, "exalted");
    assert_eq!(history.resolution, Resolution::Hour);
    assert_eq!(history.points.len(), 2);
    assert_eq!(history.points[0].high, Some(5.0));
    assert_eq!(history.points[1].median, None);
    assert_eq!(history.points[1].outcome, TrackedOutcome::NoListings);
    assert_eq!(
        seen.lock().unwrap()[0].path,
        format!("/api/v1/searches/{ID}/history?from=0&to=7200&resolution=1h&unit=base")
    );
}

#[tokio::test]
async fn a_history_range_is_widened_to_whole_buckets() {
    let (base, seen) = tracker(working).await;
    let tracker = client(&base, None);
    for (resolution, name, bucket) in [
        (Resolution::Minutes15, "15m", 900),
        (Resolution::Hour, "1h", 3600),
        (Resolution::Hours6, "6h", 21_600),
        (Resolution::Day, "1d", 86_400),
    ] {
        let from = 10 * bucket + 5;
        let to = 12 * bucket + 1;
        tracker
            .history(
                &id(ID),
                from_unix_seconds(from).unwrap(),
                from_unix_seconds(to).unwrap(),
                resolution,
                PriceUnit::Base,
            )
            .await
            .unwrap();
        let path = seen.lock().unwrap().last().unwrap().path.clone();
        assert!(
            path.contains(&format!(
                "from={}&to={}&resolution={name}",
                10 * bucket,
                13 * bucket
            )),
            "{path}"
        );
    }
}

#[tokio::test]
async fn an_empty_or_huge_history_range_is_refused_without_asking() {
    let (base, seen) = tracker(working).await;
    let tracker = client(&base, None);
    let at = |s| from_unix_seconds(s).unwrap();
    let known = id(ID);
    let ask = |from, to, resolution| {
        tracker.history(&known, at(from), at(to), resolution, PriceUnit::Base)
    };
    assert!(matches!(
        ask(7200, 7200, Resolution::Hour).await,
        Err(TrackerError::Rejected(_))
    ));
    assert!(matches!(
        ask(7200, 0, Resolution::Hour).await,
        Err(TrackerError::Rejected(_))
    ));
    assert!(matches!(
        ask(0, 1501 * 900, Resolution::Minutes15).await,
        Err(TrackerError::Rejected(_))
    ));
    assert!(ask(0, 1500 * 900, Resolution::Minutes15).await.is_ok());
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn registers_by_link_and_by_query() {
    let (base, seen) = tracker(working).await;
    let tracker = client(&base, None);
    let found = tracker
        .register(&TrackerQuery::Link(LINK.into()), None)
        .await
        .unwrap();
    assert_eq!(found.id, id(ID));
    assert_eq!(found.state, TrackedState::Pending);
    assert!(found.latest.is_none());
    assert!(found.next_refresh_at.is_some());
    let query = TrackerQuery::Query {
        realm: Realm::Poe2,
        league: "Standard".into(),
        json: r#"{"type":"Exalted Orb"}"#.into(),
    };
    tracker.register(&query, None).await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].body, json!({"link": LINK}));
    assert_eq!(
        seen[1].body,
        json!({"realm": "poe2", "league": "Standard", "query": {"type": "Exalted Orb"}})
    );
}

#[tokio::test]
async fn a_query_that_is_not_an_object_is_refused_without_asking() {
    let (base, seen) = tracker(working).await;
    let query = TrackerQuery::Query {
        realm: Realm::Poe2,
        league: "Standard".into(),
        json: "[1]".into(),
    };
    let err = client(&base, None)
        .register(&query, None)
        .await
        .unwrap_err();
    assert!(matches!(err, TrackerError::Rejected(_)), "{err:?}");
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_token_goes_only_on_registrations_and_views() {
    let (base, seen) = tracker(working).await;
    let tracker = client(&base, Some(TOKEN));
    let viewer = ClientKey::parse(CLIENT).unwrap();
    tracker
        .register(&TrackerQuery::Link(LINK.into()), Some(&viewer))
        .await
        .unwrap();
    tracker.report_views(&[report()]).await.unwrap();
    tracker
        .latest_many(&[id(ID)], PriceUnit::Base)
        .await
        .unwrap();
    tracker
        .history(
            &id(ID),
            from_unix_seconds(0).unwrap(),
            from_unix_seconds(3600).unwrap(),
            Resolution::Hour,
            PriceUnit::Base,
        )
        .await
        .unwrap();
    tracker.status().await.unwrap();
    let seen = seen.lock().unwrap();
    let bearer = format!("Bearer {TOKEN}");
    assert_eq!(seen[0].bearer.as_deref(), Some(bearer.as_str()));
    assert_eq!(seen[0].body["client"], CLIENT);
    assert_eq!(seen[1].bearer.as_deref(), Some(bearer.as_str()));
    for read in &seen[2..] {
        assert_eq!(read.bearer, None, "{}", read.path);
    }
}

#[tokio::test]
async fn without_a_token_a_registration_has_no_viewer_and_nothing_is_reported() {
    let (base, seen) = tracker(working).await;
    let tracker = client(&base, None);
    let viewer = ClientKey::parse(CLIENT).unwrap();
    tracker
        .register(&TrackerQuery::Link(LINK.into()), Some(&viewer))
        .await
        .unwrap();
    assert_eq!(tracker.report_views(&[report()]).await, Ok(0));
    assert_eq!(tracker.report_keepalives(&[report()]).await, Ok(0));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].body.get("client").is_none());
    assert_eq!(seen[0].bearer, None);
}

#[tokio::test]
async fn views_and_keepalives_are_batched_with_their_kind_and_counted() {
    let (base, seen) = tracker(working).await;
    let tracker = client(&base, Some(TOKEN));
    assert_eq!(tracker.report_views(&[report()]).await, Ok(1));
    assert_eq!(
        tracker.report_keepalives(&vec![report(); 501]).await,
        Ok(501)
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3, "501 keep-alives are two calls");
    assert_eq!(seen[0].path, "/api/v1/views");
    assert_eq!(
        seen[0].body,
        json!({"views": [{"id": ID, "client": CLIENT, "kind": "view"}]})
    );
    assert_eq!(seen[1].body["views"].as_array().unwrap().len(), 500);
    assert_eq!(seen[1].body["views"][0]["kind"], "keepalive");
    assert_eq!(seen[2].body["views"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn a_failing_second_views_call_fails_the_report() {
    let (base, seen) = tracker(|n, path, body| {
        if n == 1 {
            problem(StatusCode::TOO_MANY_REQUESTS, "rate-limited", "slow down")
        } else {
            working(n, path, body)
        }
    })
    .await;
    let err = client(&base, Some(TOKEN))
        .report_views(&vec![report(); 600])
        .await
        .unwrap_err();
    assert_eq!(
        err,
        TrackerError::RateLimited {
            retry_after_secs: 60
        }
    );
    assert_eq!(seen.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn reads_the_status() {
    let (base, _) = tracker(working).await;
    let status = client(&base, None).status().await.unwrap();
    assert!(status.paused);
    assert_eq!(
        status.paused_until,
        Some(from_unix_seconds(1_798_035_261).unwrap())
    );
    assert_eq!(status.stretch_factor, Some(1.5));
}

#[tokio::test]
async fn a_status_without_fields_means_running() {
    let (base, _) = tracker(|_, _, _| ok("{}")).await;
    let status = client(&base, None).status().await.unwrap();
    assert!(!status.paused);
    assert_eq!(status.paused_until, None);
    assert_eq!(status.stretch_factor, None);
}

#[tokio::test]
async fn an_older_tracker_without_status_is_unsupported() {
    let (base, _) =
        tracker(|_, _, _| problem(StatusCode::NOT_FOUND, "route-not-found", "no")).await;
    assert_eq!(
        client(&base, None).status().await,
        Err(TrackerError::Unsupported)
    );
}

#[tokio::test]
async fn only_a_missing_search_is_not_found() {
    let (base, _) =
        tracker(|_, _, _| problem(StatusCode::NOT_FOUND, "search-not-found", "no")).await;
    assert_eq!(history_error(&base).await, TrackerError::NotFound);
    // A wrong path, an old tracker or a proxy's page must not look like an
    // unknown search: the caller would forget a search the tracker has.
    let (base, _) =
        tracker(|_, _, _| problem(StatusCode::NOT_FOUND, "route-not-found", "no")).await;
    assert_eq!(history_error(&base).await, TrackerError::Unsupported);
    let (base, _) =
        tracker(|_, _, _| (StatusCode::NOT_FOUND, "<html>nginx</html>").into_response()).await;
    assert!(matches!(
        history_error(&base).await,
        TrackerError::Unavailable(_)
    ));
}

#[tokio::test]
async fn problems_map_to_errors() {
    let (base, _) =
        tracker(|_, _, _| problem(StatusCode::BAD_REQUEST, "bad", "unknown league")).await;
    assert_eq!(
        history_error(&base).await,
        TrackerError::Rejected("unknown league".into())
    );
    let (base, _) = tracker(|_, _, _| {
        problem(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too-big",
            "body over 256 KiB",
        )
    })
    .await;
    assert_eq!(
        history_error(&base).await,
        TrackerError::Rejected("body over 256 KiB".into())
    );
    let (base, _) =
        tracker(|_, _, _| problem(StatusCode::INTERNAL_SERVER_ERROR, "x", "down")).await;
    assert!(matches!(
        history_error(&base).await,
        TrackerError::Unavailable(_)
    ));
    let (base, _) =
        tracker(|_, _, _| (StatusCode::BAD_GATEWAY, "<html>nginx</html>").into_response()).await;
    assert!(matches!(
        history_error(&base).await,
        TrackerError::Unavailable(_)
    ));
}

#[tokio::test]
async fn a_refused_token_is_unauthorized_after_one_request() {
    for status in [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN] {
        let (base, seen) = tracker(move |_, _, _| problem(status, "unauthorized", "no")).await;
        let tracker = client(&base, Some(TOKEN));
        let err = tracker
            .report_views(&vec![report(); 1000])
            .await
            .unwrap_err();
        assert_eq!(err, TrackerError::Unauthorized);
        assert_eq!(
            seen.lock().unwrap().len(),
            1,
            "no second chunk after a refusal"
        );
        let err = tracker
            .register(&TrackerQuery::Link(LINK.into()), None)
            .await
            .unwrap_err();
        assert_eq!(err, TrackerError::Unauthorized);
        for shown in [format!("{err:?}"), err.to_string(), format!("{tracker:?}")] {
            assert!(!shown.contains(TOKEN), "{shown}");
        }
    }
}

#[tokio::test]
async fn a_401_on_a_read_that_carries_no_token_is_not_blamed_on_the_token() {
    let (base, _) =
        tracker(|_, _, _| problem(StatusCode::UNAUTHORIZED, "unauthorized", "no")).await;
    let err = client(&base, Some(TOKEN))
        .latest_many(&[id(ID)], PriceUnit::Base)
        .await
        .unwrap_err();
    assert!(matches!(err, TrackerError::Unavailable(_)), "{err:?}");
}

#[tokio::test]
async fn a_too_large_registration_is_rejected() {
    let (base, _) =
        tracker(|_, _, _| problem(StatusCode::PAYLOAD_TOO_LARGE, "too-big", "big")).await;
    let err = client(&base, Some(TOKEN))
        .register(&TrackerQuery::Link(LINK.into()), None)
        .await
        .unwrap_err();
    assert_eq!(err, TrackerError::Rejected("big".into()));
}

#[tokio::test]
async fn a_rate_limit_says_when_to_come_back() {
    let limited = |header: Option<&'static str>, body: &'static str| {
        move |_: usize, _: &str, _: &Value| {
            let mut response = (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::CONTENT_TYPE, "application/problem+json")],
                body,
            )
                .into_response();
            if let Some(v) = header {
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, v.parse().unwrap());
            }
            response
        }
    };
    let wait = |answer| async move {
        let (base, _) = tracker(answer).await;
        match client(&base, None).status().await.unwrap_err() {
            TrackerError::RateLimited { retry_after_secs } => retry_after_secs,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(wait(limited(Some("42"), "{}")).await, 42, "the header");
    assert_eq!(
        wait(limited(None, r#"{"retry_after_s":17}"#)).await,
        17,
        "the body"
    );
    assert_eq!(
        wait(limited(Some("42"), r#"{"retry_after_s":17}"#)).await,
        42,
        "the header wins"
    );
    assert_eq!(wait(limited(None, "{}")).await, 60, "the default");
    assert_eq!(
        wait(limited(Some("0"), "{}")).await,
        1,
        "never an instant retry"
    );
    assert_eq!(wait(limited(None, "not json")).await, 60);
    assert_eq!(
        wait(limited(Some("999999"), "{}")).await,
        3600,
        "never more than an hour"
    );
}

#[tokio::test]
async fn an_answer_that_is_not_json_is_an_invalid_response() {
    let (base, _) = tracker(|_, _, _| ok("not json")).await;
    let err = client(&base, None)
        .latest_many(&[id(ID)], PriceUnit::Base)
        .await
        .unwrap_err();
    assert!(matches!(err, TrackerError::InvalidResponse(_)), "{err:?}");
}

#[tokio::test]
async fn an_item_with_a_bad_id_is_skipped_and_the_rest_are_read() {
    let (base, _) = tracker(|_, _, _| {
        ok(&json!({"items": [
            {"id": "short", "state": "active", "latest": null},
            {"id": OTHER, "state": "sleeping", "latest": null},
            {"id": ID, "state": "active", "latest": null},
        ], "not_found": ["bad"]})
        .to_string())
    })
    .await;
    let got = client(&base, None)
        .latest_many(&[id(ID)], PriceUnit::Base)
        .await
        .unwrap();
    assert_eq!(got.items.len(), 2);
    assert_eq!(got.items[1].id, id(ID));
    assert_eq!(got.not_found, []);
}

#[tokio::test]
async fn states_and_outcomes_a_newer_tracker_adds_are_read_as_unknown() {
    let (base, _) = tracker(|_, _, _| {
        ok(&json!({"items": [
            {"id": ID, "state": "sleeping", "latest": null},
            {"id": OTHER, "state": "active", "currency": "exalted",
             "latest": {"taken_at": 1, "outcome": "frozen", "median": 5.0,
                        "cheapest": 1.0, "total": 1, "currency": "exalted"}},
        ], "not_found": []})
        .to_string())
    })
    .await;
    let got = client(&base, None)
        .latest_many(&[id(ID), id(OTHER)], PriceUnit::Base)
        .await
        .unwrap();
    assert_eq!(got.items.len(), 2, "nothing is dropped for being new");
    assert_eq!(got.items[0].state, TrackedState::Unknown);
    let price = got.items[1].latest.as_ref().unwrap();
    assert_eq!(price.outcome, TrackedOutcome::Unknown);
}

#[tokio::test]
async fn a_registration_answer_with_a_new_state_is_still_taken() {
    let (base, _) = tracker(|_, _, _| {
        (
            StatusCode::CREATED,
            [(header::CONTENT_TYPE, "application/json")],
            json!({"id": ID, "realm": "poe2", "league": "Standard", "label": "x",
                   "state": "sleeping", "refresh_interval_s": 900,
                   "latest": null, "next_refresh_at": null})
            .to_string(),
        )
            .into_response()
    })
    .await;
    let found = client(&base, None)
        .register(&TrackerQuery::Link(LINK.into()), None)
        .await
        .unwrap();
    assert_eq!(found.state, TrackedState::Unknown);
}

#[tokio::test]
async fn a_price_that_is_not_a_sensible_number_is_dropped() {
    let (base, _) = tracker(|_, _, _| {
        ok(
            &json!({"items": [{"id": ID, "state": "active", "currency": "exalted",
            "latest": {"taken_at": 1, "outcome": "priced", "median": -2.0,
                       "cheapest": 1.0, "total": 1, "currency": "exalted"}}],
            "not_found": []})
            .to_string(),
        )
    })
    .await;
    let latest = client(&base, None)
        .latest_many(&[id(ID)], PriceUnit::Base)
        .await
        .unwrap();
    let price = latest.items[0].latest.as_ref().unwrap();
    assert_eq!(price.median, None);
    assert_eq!(price.cheapest, Some(1.0));
}

#[tokio::test]
async fn a_slow_tracker_times_out_and_a_dead_one_is_unavailable() {
    let app = Router::new().route(
        "/api/v1/status",
        get(|| async {
            std::future::pending::<()>().await;
            ok("{}")
        }),
    );
    let base = serve(app).await;
    let slow = HttpPriceTracker::with_timeout(&base, None, Duration::from_millis(100)).unwrap();
    let started = Instant::now();
    let err = slow.status().await.unwrap_err();
    assert!(matches!(err, TrackerError::Unavailable(_)), "{err:?}");
    assert!(started.elapsed() < Duration::from_secs(30));
    // Nothing listens here.
    let err = client("http://127.0.0.1:1", None)
        .status()
        .await
        .unwrap_err();
    assert!(matches!(err, TrackerError::Unavailable(_)), "{err:?}");
}

#[tokio::test]
async fn a_token_that_cannot_be_a_header_is_refused() {
    let err = HttpPriceTracker::new("http://x", Some("a\nb")).unwrap_err();
    assert!(!err.to_string().contains("a\nb"));
}

#[test]
fn ids_and_keys_are_32_lowercase_hex_characters() {
    assert!(TrackerId::parse(ID).is_some());
    assert!(ClientKey::parse(CLIENT).is_some());
    for bad in [
        "",
        "abc",
        &ID.to_uppercase(),
        &format!("{ID}0"),
        "g".repeat(32).as_str(),
    ] {
        assert!(TrackerId::parse(bad).is_none(), "{bad}");
        assert!(ClientKey::parse(bad).is_none(), "{bad}");
    }
    assert_eq!(
        format!("{:?}", ClientKey::parse(CLIENT).unwrap()),
        "ClientKey(..)"
    );
}

#[test]
fn a_key_from_bytes_is_the_hex_of_them() {
    let key = ClientKey::from_bytes([
        0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee,
        0xff,
    ]);
    assert_eq!(key.as_str(), CLIENT);
    assert_eq!(ClientKey::parse(key.as_str()), Some(key));
}

#[tokio::test]
async fn a_batch_is_registered_in_one_call_and_answered_in_order() {
    let (base, seen) = tracker(|_, _, _| {
        ok(&json!({"results": [
            {"index": 0, "result": "created", "id": ID, "state": "pending"},
            {"index": 1, "result": "invalid", "problem": {"detail": "unknown league"}},
            {"index": 2, "result": "existing", "id": OTHER, "state": "dormant"},
            {"index": 3, "result": "teleported"},
        ]})
        .to_string())
    })
    .await;
    let query = TrackerQuery::Query {
        realm: Realm::Poe2,
        league: "Standard".into(),
        json: r#"{"type":"Spark"}"#.into(),
    };
    let outcomes = client(&base, Some(TOKEN))
        .register_batch(&[
            TrackerQuery::Link(LINK.into()),
            query.clone(),
            query.clone(),
            query,
        ])
        .await
        .unwrap();
    assert_eq!(
        outcomes,
        [
            BatchOutcome::Taken {
                id: id(ID),
                state: TrackedState::Pending
            },
            BatchOutcome::Invalid("unknown league".into()),
            BatchOutcome::Taken {
                id: id(OTHER),
                state: TrackedState::Dormant
            },
            BatchOutcome::Unknown,
        ]
    );
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/api/v1/searches/batch");
    assert_eq!(
        seen[0].bearer.as_deref(),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    assert_eq!(seen[0].body["searches"][0]["link"], LINK);
    assert_eq!(seen[0].body["searches"][1]["query"]["type"], "Spark");
    assert!(seen[0].body["searches"][1].get("client").is_none());
}

#[tokio::test]
async fn a_batch_needs_the_token_and_a_query_that_is_not_an_object_is_invalid() {
    let (base, seen) = tracker(|_, _, _| {
        ok(&json!({"results": [{"index": 0, "result": "created", "id": ID}]}).to_string())
    })
    .await;
    let link = TrackerQuery::Link(LINK.into());
    let err = client(&base, None)
        .register_batch(std::slice::from_ref(&link))
        .await
        .unwrap_err();
    assert!(matches!(err, TrackerError::Unsupported), "{err:?}");
    assert!(seen.lock().unwrap().is_empty());

    let bad = TrackerQuery::Query {
        realm: Realm::Poe2,
        league: "Standard".into(),
        json: "[1]".into(),
    };
    let outcomes = client(&base, Some(TOKEN))
        .register_batch(&[bad, link])
        .await
        .unwrap();
    assert!(matches!(outcomes[0], BatchOutcome::Invalid(_)));
    assert!(matches!(outcomes[1], BatchOutcome::Taken { .. }));
    assert_eq!(
        seen.lock().unwrap()[0].body["searches"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

const HH: &str = "https://web.poecdn.com/gen/image/HH.png";

#[tokio::test]
async fn reads_the_cheapest_listings_item_and_checks_its_image() {
    let (base, _) = tracker(|_, _, _| {
        let item = |name: Value, rarity: Value, icon: &str| {
            json!({"name": name, "type_line": "Heavy Belt", "base_type": "Heavy Belt",
                   "rarity": rarity, "icon": icon, "properties": []})
        };
        let latest = |item: Value| {
            json!({"taken_at": 1, "outcome": "priced", "median": 5.0, "cheapest": 5.0,
                   "total": 1, "currency": "exalted", "cheapest_item": item})
        };
        ok(&json!({"items": [
            {"id": ID, "state": "active", "currency": "exalted",
             "latest": latest(item(json!("Headhunter"), json!("unique"), HH))},
            {"id": OTHER, "state": "active", "currency": "exalted",
             "latest": latest(item(json!("Odd"), json!("newrarity"), "https://evil.test/x.png"))},
            {"id": "00000000000000000000000000000001", "state": "active", "currency": "exalted",
             "latest": {"taken_at": 1, "outcome": "priced", "median": 5.0, "cheapest": 5.0,
                        "total": 1, "currency": "exalted", "cheapest_item": null}},
        ], "not_found": []})
        .to_string())
    })
    .await;
    let latest = client(&base, None)
        .latest_many(
            &[id(ID), id(OTHER), id("00000000000000000000000000000001")],
            PriceUnit::Base,
        )
        .await
        .unwrap();
    let items: Vec<_> = latest
        .items
        .iter()
        .map(|i| i.latest.as_ref().unwrap().cheapest_item.as_ref())
        .collect();
    let belt = items[0].unwrap();
    assert_eq!(belt.unique_name(), Some("Headhunter"));
    assert_eq!(
        belt.icon
            .as_ref()
            .map(poe_queue_domain::item::icon::ItemIcon::as_str),
        Some(HH)
    );
    let odd = items[1].unwrap();
    assert_eq!(odd.rarity.as_deref(), Some("newrarity"), "an open set");
    assert_eq!(odd.unique_name(), None);
    assert_eq!(odd.icon, None, "only the game's image server");
    assert!(items[2].is_none(), "an older snapshot has no item");
}

#[tokio::test]
async fn reads_one_search_with_its_properties() {
    let (base, seen) = tracker(|_, _, _| {
        ok(
            &json!({"id": ID, "realm": "poe2", "league": "Standard", "label": "x",
            "state": "active", "tier": null, "refresh_interval_s": 900, "next_refresh_at": null,
            "latest": {"taken_at": 1, "outcome": "priced", "median": 5.0, "cheapest": 5.0,
                "total": 1, "currency": "exalted",
                "cheapest_item": {"name": null, "type_line": "Arc", "base_type": null,
                    "rarity": "gem", "icon": null, "properties": [
                        {"name": "Level", "values": ["21"]},
                        {"name": "Reservation", "values": ["30 Spirit"]}]}}})
            .to_string(),
        )
    })
    .await;
    let found = client(&base, None).search(&id(ID)).await.unwrap();
    let item = found.latest.unwrap().cheapest_item.unwrap();
    assert_eq!(item.property("reservation"), Some("30 Spirit"));
    assert_eq!(item.property("Level"), Some("21"));
    assert_eq!(item.property("Cost"), None);
    assert_eq!(
        seen.lock().unwrap()[0].path,
        format!("/api/v1/searches/{ID}?unit=base")
    );
}

#[tokio::test]
async fn item_types_come_with_their_etag_and_an_unchanged_list_is_a_304() {
    use poe_queue_application::port::outbound::tracker::ItemTypes;
    let (base, seen) = tracker(|n, _, _| {
        if n == 0 {
            (
                [
                    (header::ETAG, "W/\"v1\""),
                    (header::CONTENT_TYPE, "application/json"),
                ],
                json!({"realm": "poe2", "categories": [
                    {"id": "currency", "label": "Currency", "entries": [
                        {"base_type": "Divine Orb", "name": null}]},
                    {"id": "gem", "label": "Gems", "entries": [
                        {"base_type": "Spark", "name": null}]}]})
                .to_string(),
            )
                .into_response()
        } else {
            StatusCode::NOT_MODIFIED.into_response()
        }
    })
    .await;
    let tracker = client(&base, None);
    let first = tracker.item_types(Realm::Poe2, "gem", None).await.unwrap();
    let ItemTypes::Listed { etag, entries } = first else {
        panic!("{first:?}")
    };
    assert_eq!(etag.as_deref(), Some("W/\"v1\""));
    let names: Vec<_> = entries.iter().map(|e| e.base_type.as_str()).collect();
    assert_eq!(names, ["Spark"], "only the category asked for");
    let second = tracker
        .item_types(Realm::Poe2, "gem", etag.as_deref())
        .await
        .unwrap();
    assert_eq!(second, ItemTypes::NotModified);
    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].path, "/api/v1/item-types?realm=poe2&category=gem");
    assert_eq!(seen[0].bearer, None, "a public call");
}

#[tokio::test]
async fn item_types_not_ready_is_unavailable() {
    let (base, _) = tracker(|_, _, _| {
        problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "item-types-not-ready",
            "not yet",
        )
    })
    .await;
    let err = client(&base, None)
        .item_types(Realm::Poe2, "gem", None)
        .await
        .unwrap_err();
    assert!(matches!(err, TrackerError::Unavailable(_)), "{err:?}");
}

#[tokio::test]
async fn item_types_not_ready_says_when_to_come_back() {
    let (base, _) = tracker(|_, _, _| {
        let mut res = problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "item-types-not-ready",
            "not yet",
        );
        res.headers_mut()
            .insert(header::RETRY_AFTER, "45".parse().unwrap());
        res
    })
    .await;
    let err = client(&base, None)
        .item_types(Realm::Poe2, "gem", None)
        .await
        .unwrap_err();
    assert_eq!(
        err,
        TrackerError::RateLimited {
            retry_after_secs: 45
        }
    );
}
