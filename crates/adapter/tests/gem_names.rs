//! The gem names come from the tracker's list of item types (ADR 0018): a
//! tracker that isn't ready, and visitors who make the app ask for names a lot.

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use support::{StubGem, gem_stack, serve, spawn_with};

type Seen = Arc<Mutex<Vec<String>>>;

/// A tracker that answers every request for its item types as not ready
/// yet, after `delay`, recording the paths.
async fn tracker_not_ready(delay: Duration) -> (String, Seen) {
    let seen = Seen::default();
    let log = seen.clone();
    let app = axum::Router::new().fallback(move |req: Request| {
        log.lock().unwrap().push(req.uri().path().to_string());
        async move {
            tokio::time::sleep(delay).await;
            let problem = r#"{"type":"urn:poe-trade-tracker:problem-item-types-not-ready","title":"not ready","status":503}"#;
            (
                StatusCode::SERVICE_UNAVAILABLE,
                [("retry-after", "30"), ("content-type", "application/problem+json")],
                problem,
            )
                .into_response()
        }
    });
    (serve(app).await, seen)
}

#[tokio::test]
async fn gem_lookups_share_one_failing_load_of_the_names() {
    let (tracker, seen) = tracker_not_ready(Duration::from_secs(1)).await;
    let app = spawn_with(|c| c.tracker.url = Some(tracker)).await;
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
}

#[tokio::test]
async fn made_up_gems_cost_nothing_but_one_load_of_the_names() {
    let stack = gem_stack(vec![StubGem::skill("Spark", Some(10.0), 1)]).await;
    let tracker = stack.tracker_url.clone();
    let app = spawn_with(|c| c.tracker.url = Some(tracker)).await;
    for i in 0..30 {
        let page = app.page(&format!("/items?gem=nonsense{i}"), None).await;
        assert!(page.contains("The trade site has no gem called"), "{page}");
    }
    assert_eq!(stack.name_requests.lock().unwrap().len(), 1);
    assert!(stack.registered.lock().unwrap().is_empty());
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracked_searches")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}
