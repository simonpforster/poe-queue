//! The poe-trade-tracker client against a stand-in tracker (ADR 0018).

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use poe_queue_adapter::outbound::tracker::HttpPriceTracker;
use poe_queue_application::port::outbound::tracker::{
    ClientKey, PriceTracker, PriceUnit, Realm, Resolution, TrackedOutcome, TrackedState,
    TrackerError, TrackerId, TrackerQuery, ViewReport,
};
use poe_queue_domain::time::from_unix_seconds;
use serde_json::{Value, json};
use support::serve;

const ID: &str = "1e78fd4b61b6b51320a9c4d1aa774b54";
const OTHER: &str = "512cd477ca5774eef3ddcbcafa922aef";
const CLIENT: &str = "00112233445566778899aabbccddeeff";

type Answer = fn(&str, &Value) -> Response;

/// What the stand-in saw: method, path and query, the bearer header, the body.
type Seen = Arc<Mutex<Vec<(String, String, Option<String>, Value)>>>;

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

/// A stand-in that records each request and answers with `answer`.
async fn tracker(answer: Answer) -> (String, Seen) {
    let seen = Seen::default();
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
                    seen.lock()
                        .unwrap()
                        .push((method, path.clone(), bearer, body.clone()));
                    answer(&path, &body)
                },
            )
            .with_state((seen.clone(), answer));
    (serve(app).await, seen)
}

fn ok(answer: &str) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        answer.to_string(),
    )
        .into_response()
}

fn working(path: &str, body: &Value) -> Response {
    if path.starts_with("/api/v1/latest") {
        ok(&json!({
            "items": [
                {"id": ID, "state": "active", "currency": "exalted", "latest": price(4.5)},
                {"id": OTHER, "state": "dormant", "currency": "exalted", "latest": null},
            ],
            "not_found": ["ffffffffffffffffffffffffffffffff"]
        })
        .to_string())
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
        ok(r#"{"paused":true,"paused_until":1798035261,"stretch_factor":1.5}"#)
    } else if path == "/api/v1/views" {
        (StatusCode::ACCEPTED, ok(r#"{"accepted":1,"unknown":0}"#)).into_response()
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
        problem(StatusCode::NOT_FOUND, "x", "no")
    }
}

fn client(base: &str, token: Option<&str>) -> HttpPriceTracker {
    HttpPriceTracker::new(base, token).unwrap()
}

#[tokio::test]
async fn reads_the_latest_prices_of_many_searches() {
    let (base, seen) = tracker(working).await;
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
    assert_eq!(
        seen[0].1,
        format!("/api/v1/latest?ids={ID},{OTHER}&unit=divine")
    );
}

#[tokio::test]
async fn more_than_a_hundred_ids_go_in_several_calls() {
    let (base, seen) = tracker(working).await;
    let ids: Vec<_> = (0..250).map(|n| id(&format!("{n:032x}"))).collect();
    client(&base, None)
        .latest_many(&ids, PriceUnit::Base)
        .await
        .unwrap();
    assert_eq!(seen.lock().unwrap().len(), 3);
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
        seen.lock().unwrap()[0].1,
        format!("/api/v1/searches/{ID}/history?from=0&to=7200&resolution=1h&unit=base")
    );
}

#[tokio::test]
async fn registers_by_link_and_by_query() {
    let (base, seen) = tracker(working).await;
    let tracker = client(&base, None);
    let link =
        TrackerQuery::Link("https://www.pathofexile.com/trade2/search/poe2/Standard/x".into());
    let found = tracker.register(&link, None).await.unwrap();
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
    assert_eq!(
        seen[0].3,
        json!({"link": "https://www.pathofexile.com/trade2/search/poe2/Standard/x"})
    );
    assert_eq!(
        seen[1].3,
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
async fn a_registration_carries_the_viewer_only_with_a_token() {
    let (base, seen) = tracker(working).await;
    let link =
        TrackerQuery::Link("https://www.pathofexile.com/trade2/search/poe2/Standard/x".into());
    let viewer = ClientKey::parse(CLIENT).unwrap();
    client(&base, None)
        .register(&link, Some(&viewer))
        .await
        .unwrap();
    client(&base, Some("s3cret"))
        .register(&link, Some(&viewer))
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    assert!(seen[0].3.get("client").is_none());
    assert_eq!(seen[0].2, None);
    assert_eq!(seen[1].3["client"], CLIENT);
    assert_eq!(seen[1].2.as_deref(), Some("Bearer s3cret"));
}

#[tokio::test]
async fn views_and_keepalives_are_batched_with_their_kind() {
    let (base, seen) = tracker(working).await;
    let report = ViewReport {
        id: id(ID),
        client: ClientKey::parse(CLIENT).unwrap(),
    };
    let tracker = client(&base, Some("s3cret"));
    tracker
        .report_views(std::slice::from_ref(&report))
        .await
        .unwrap();
    tracker
        .report_keepalives(&vec![report.clone(); 501])
        .await
        .unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 3, "501 keep-alives are two calls");
    assert_eq!(seen[0].1, "/api/v1/views");
    assert_eq!(
        seen[0].3,
        json!({"views": [{"id": ID, "client": CLIENT, "kind": "view"}]})
    );
    assert_eq!(seen[1].3["views"].as_array().unwrap().len(), 500);
    assert_eq!(seen[1].3["views"][0]["kind"], "keepalive");
    assert_eq!(seen[2].3["views"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn without_a_token_nothing_is_reported() {
    let (base, seen) = tracker(working).await;
    let report = ViewReport {
        id: id(ID),
        client: ClientKey::parse(CLIENT).unwrap(),
    };
    let tracker = client(&base, None);
    tracker
        .report_views(std::slice::from_ref(&report))
        .await
        .unwrap();
    tracker.report_keepalives(&[report]).await.unwrap();
    assert!(seen.lock().unwrap().is_empty());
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
    let (base, _) = tracker(|_, _| ok("{}")).await;
    let status = client(&base, None).status().await.unwrap();
    assert!(!status.paused);
    assert_eq!(status.paused_until, None);
}

#[tokio::test]
async fn the_status_of_an_older_tracker_is_not_found() {
    let (base, _) = tracker(|_, _| problem(StatusCode::NOT_FOUND, "x", "no")).await;
    assert_eq!(
        client(&base, None).status().await,
        Err(TrackerError::NotFound)
    );
}

#[tokio::test]
async fn problems_map_to_errors() {
    let history = |base: String| async move {
        client(&base, None)
            .history(
                &id(ID),
                from_unix_seconds(0).unwrap(),
                from_unix_seconds(1).unwrap(),
                Resolution::Day,
                PriceUnit::Base,
            )
            .await
            .unwrap_err()
    };
    let (base, _) = tracker(|_, _| problem(StatusCode::NOT_FOUND, "search-not-found", "no")).await;
    assert_eq!(history(base).await, TrackerError::NotFound);
    let (base, _) = tracker(|_, _| problem(StatusCode::UNAUTHORIZED, "unauthorized", "no")).await;
    assert_eq!(history(base).await, TrackerError::Unauthorized);
    let (base, _) = tracker(|_, _| problem(StatusCode::BAD_REQUEST, "bad", "unknown league")).await;
    assert_eq!(
        history(base).await,
        TrackerError::Rejected("unknown league".into())
    );
    let (base, _) = tracker(|_, _| problem(StatusCode::INTERNAL_SERVER_ERROR, "x", "down")).await;
    assert!(matches!(history(base).await, TrackerError::Unavailable(_)));
    let (base, _) =
        tracker(|_, _| (StatusCode::BAD_GATEWAY, "<html>nginx</html>").into_response()).await;
    assert!(matches!(history(base).await, TrackerError::Unavailable(_)));
}

#[tokio::test]
async fn a_rate_limit_says_when_to_come_back() {
    let (base, _) = tracker(|_, _| {
        (
            StatusCode::TOO_MANY_REQUESTS,
            [(header::RETRY_AFTER, "42")],
            "{}",
        )
            .into_response()
    })
    .await;
    let err = client(&base, None).status().await.unwrap_err();
    assert_eq!(
        err,
        TrackerError::RateLimited {
            retry_after_secs: 42
        }
    );
}

#[tokio::test]
async fn answers_that_are_not_understood_are_invalid_responses() {
    for answer in [
        "not json".to_string(),
        json!({"items": [{"id": "short", "state": "active", "latest": null}], "not_found": []})
            .to_string(),
        json!({"items": [{"id": ID, "state": "sleeping", "latest": null}], "not_found": []})
            .to_string(),
    ] {
        let seen = Arc::new(answer);
        let app = Router::new().route(
            "/api/v1/latest",
            get(move || {
                let seen = seen.clone();
                async move { ok(&seen) }
            }),
        );
        let base = serve(app).await;
        let err = client(&base, None)
            .latest_many(&[id(ID)], PriceUnit::Base)
            .await
            .unwrap_err();
        assert!(matches!(err, TrackerError::InvalidResponse(_)), "{err:?}");
    }
}

#[tokio::test]
async fn a_price_that_is_not_a_sensible_number_is_dropped() {
    let (base, _) = tracker(|_, _| {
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
            tokio::time::sleep(Duration::from_secs(3600)).await;
            ok("{}")
        }),
    );
    let base = serve(app).await;
    let slow = HttpPriceTracker::with_timeout(&base, None, Duration::from_millis(100)).unwrap();
    let started = std::time::Instant::now();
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
    assert!(HttpPriceTracker::new("http://x", Some("a\nb")).is_err());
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
