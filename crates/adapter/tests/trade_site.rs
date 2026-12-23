//! A trade site that misbehaves, and visitors who make the app ask it a lot.
//! Only the gem names are asked of it (ADR 0018).

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use support::{StubGem, gem_stack, serve, spawn_with};

type Seen = Arc<Mutex<Vec<String>>>;

/// Serves `answer()` to every request after `delay`, recording the paths.
async fn trade_site(delay: Duration, answer: fn() -> Response) -> (String, Seen) {
    let seen = Seen::default();
    let log = seen.clone();
    let app = axum::Router::new().fallback(move |req: Request| {
        log.lock().unwrap().push(req.uri().path().to_string());
        async move {
            tokio::time::sleep(delay).await;
            answer()
        }
    });
    (serve(app).await, seen)
}

/// A tracker that takes any gem the trade site lists.
async fn tracker_url() -> (String, support::GemStack) {
    let stack = gem_stack(vec![StubGem {
        name: "Spark",
        median: Some(10.0),
        total: 1,
    }])
    .await;
    (stack.tracker_url.clone(), stack)
}

#[tokio::test]
async fn a_huge_retry_after_is_not_a_server_error() {
    let (site, _) = trade_site(Duration::ZERO, || {
        let retry = [("retry-after", "18446744073709551615")];
        (StatusCode::TOO_MANY_REQUESTS, retry).into_response()
    })
    .await;
    let (tracker, _stack) = tracker_url().await;
    let app = spawn_with(|c| {
        c.trade.url = site;
        c.tracker.url = Some(tracker);
    })
    .await;
    let res = app.get("/items?gem=Spark", None).await;
    assert!(!res.status().is_server_error(), "{}", res.status());
}

#[tokio::test]
async fn gem_lookups_share_one_failing_load_of_the_names() {
    let (site, seen) = trade_site(Duration::from_secs(1), || {
        StatusCode::BAD_GATEWAY.into_response()
    })
    .await;
    let (tracker, stack) = tracker_url().await;
    let app = spawn_with(|c| {
        c.trade.url = site;
        c.tracker.url = Some(tracker);
    })
    .await;
    let get = |path| app.page(path, None);
    tokio::join!(
        get("/items?gem=a"),
        get("/items?gem=b"),
        get("/items?gem=c"),
        get("/items?gem=d"),
    );
    let page = get("/items?gem=e").await;
    assert!(page.contains("Gem names unavailable"), "{page}");
    assert_eq!(
        seen.lock().unwrap().len(),
        1,
        "one load, and the failure is remembered for later lookups"
    );
    assert!(stack.registered.lock().unwrap().is_empty());
}

#[tokio::test]
async fn made_up_gems_cost_nothing_but_one_load_of_the_names() {
    let (site, seen) = trade_site(Duration::ZERO, || {
        r#"{"result":[{"id":"gem","entries":[{"type":"Spark"}]}]}"#.into_response()
    })
    .await;
    let (tracker, stack) = tracker_url().await;
    let app = spawn_with(|c| {
        c.trade.url = site;
        c.tracker.url = Some(tracker);
    })
    .await;
    for i in 0..30 {
        let page = app.page(&format!("/items?gem=nonsense{i}"), None).await;
        assert!(page.contains("The trade site has no gem called"), "{page}");
    }
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert!(stack.registered.lock().unwrap().is_empty());
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM gem_prices")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(rows, 0);
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracked_searches")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}
