//! The gem names come from `RePoE` (ADR 0019): before its list is loaded a
//! lookup says the names are unavailable and waits on nothing, and visitors
//! who make the app ask for names a lot cost one load.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::http::StatusCode;
use support::{StubGem, gem_stack, serve, spawn_gems, spawn_with};

/// A `RePoE` that answers every request with an error after `delay`, counting them.
async fn repoe_down(delay: Duration) -> (String, Arc<AtomicUsize>) {
    let seen = Arc::new(AtomicUsize::new(0));
    let count = seen.clone();
    let app = axum::Router::new().fallback(move |_: Request| {
        count.fetch_add(1, Ordering::SeqCst);
        async move {
            tokio::time::sleep(delay).await;
            StatusCode::SERVICE_UNAVAILABLE
        }
    });
    (serve(app).await, seen)
}

#[tokio::test]
async fn names_not_loaded_yet_are_unavailable_and_nothing_waits_for_them() {
    let (repoe, seen) = repoe_down(Duration::from_secs(5)).await;
    let app = spawn_with(|c| {
        c.pricing.repoe_url = Some(repoe);
        c.tracker.url = Some("http://127.0.0.1:1".into());
    })
    .await;
    let started = Instant::now();
    for gem in ["a", "b", "c"] {
        let page = app.page(&format!("/items?gem={gem}"), None).await;
        assert!(page.contains("Gem names unavailable"), "{page}");
        assert!(!page.contains("has no gem called"), "{page}");
    }
    assert!(started.elapsed() < Duration::from_secs(4));
    assert_eq!(seen.load(Ordering::SeqCst), 1, "one load at a time");
}

#[tokio::test]
async fn made_up_gems_cost_nothing_but_one_load_of_the_names() {
    let stack = gem_stack(vec![StubGem::skill("Spark", Some(10.0), 1)]).await;
    let app = spawn_gems(&stack).await;
    for i in 0..30 {
        let page = app.page(&format!("/items?gem=nonsense{i}"), None).await;
        assert!(page.contains("The trade site has no gem called"), "{page}");
    }
    assert_eq!(stack.repoe_requests.load(Ordering::SeqCst), 1);
    assert!(stack.registered.lock().unwrap().is_empty());
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracked_searches")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}
