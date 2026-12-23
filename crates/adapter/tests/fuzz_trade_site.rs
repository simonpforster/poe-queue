//! A misbehaving trade site, and visitors who make the app call it a lot.

mod support;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use support::{Via, spawn_with};

const GEMS: &str = r#"{"result":[{"id":"gem","entries":[{"type":"Spark"}]}]}"#;

type Seen = Arc<Mutex<Vec<String>>>;

/// The longest the client waits between its three tries: its 2s and 8s
/// backoffs, each with up to a quarter more as jitter.
const WORST_BACKOFFS: Duration = Duration::from_millis(12_500);
/// Room for a loaded machine. Lookups that queued up instead of sharing a
/// load would take several times the whole wait, so this stays well short of that.
const SLACK: Duration = Duration::from_secs(15);

/// Serves `answer(path)` for every request, recording the paths.
async fn stub<F>(delay: Duration, answer: F) -> (String, Seen)
where
    F: Fn(&str) -> Response + Clone + Send + Sync + 'static,
{
    let seen = Seen::default();
    let log = seen.clone();
    let app = axum::Router::new().fallback(move |req: Request| {
        let (answer, log) = (answer.clone(), log.clone());
        async move {
            let path = req.uri().path().to_string();
            log.lock().unwrap().push(path.clone());
            tokio::time::sleep(delay).await;
            answer(&path)
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen)
}

#[tokio::test]
async fn a_huge_retry_after_is_not_a_server_error() {
    let (url, _) = stub(Duration::ZERO, |_| {
        (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "18446744073709551615")],
        )
            .into_response()
    })
    .await;
    let app = spawn_with(|c| c.trade.url = url).await;
    let res = app.get("/items?gem=Spark", None).await;
    assert!(!res.status().is_server_error(), "{}", res.status());
}

#[tokio::test]
async fn slow_gem_lookups_do_not_queue_up() {
    let (url, seen) = stub(Duration::from_secs(2), |_| {
        StatusCode::BAD_GATEWAY.into_response()
    })
    .await;
    let app = spawn_with(|c| c.trade.url = url).await;
    let start = Instant::now();
    let get = |g| app.get(g, None);
    tokio::join!(
        get("/items?gem=a"),
        get("/items?gem=b"),
        get("/items?gem=c"),
        get("/items?gem=d"),
        get("/items?gem=e"),
    );
    // One 2s load of the gem names, tried three times, which the five lookups
    // share; not five loads.
    assert_eq!(seen.lock().unwrap().len(), 3, "one load, tried three times");
    assert!(
        start.elapsed() < 3 * Duration::from_secs(2) + WORST_BACKOFFS + SLACK,
        "5 lookups of 2s took {:?}",
        start.elapsed()
    );
}

#[tokio::test]
async fn made_up_gems_are_not_stored_without_limit() {
    let (url, _) = stub(Duration::ZERO, |_| GEMS.into_response()).await;
    let app = spawn_with(|c| c.trade.url = url).await;
    for i in 0..100 {
        app.page(&format!("/items?gem=nonsense{i}"), None).await;
    }
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM gem_prices")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert!(rows < 100, "{rows} rows from 100 anonymous requests");
}

#[tokio::test]
async fn trade_links_only_reach_the_search_endpoint() {
    // `{}`, gzipped and encoded.
    const EMPTY_QUERY: &str = "H4sIAAAAAAAAA6uuBQBDv6ajAgAAAA";
    let (url, seen) = stub(Duration::ZERO, |_| r#"{"id":"x"}"#.into_response()).await;
    let app = spawn_with(|c| c.trade.url = url).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let link = format!("https://www.pathofexile.com/trade2/search/poe2/../{EMPTY_QUERY}");
    app.post(
        &format!("/groups/{group}/entries"),
        Some(&alice),
        Via::Fixi,
        &[("custom_name", "x"), ("trade_link", &link)],
    )
    .await;
    for _ in 0..50 {
        if !seen.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let paths = seen.lock().unwrap().clone();
    assert!(
        paths
            .iter()
            .all(|p| p.starts_with("/api/trade2/search/poe2/")),
        "{paths:?}"
    );
}
