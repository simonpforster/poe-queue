//! A trade site that misbehaves, and visitors who make the app call it a lot.

mod support;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use poe_queue_adapter::outbound::persistence::gem_price_repo::SqliteGemPriceRepository;
use poe_queue_application::port::outbound::gem_price_repo::{GemPriceRecord, GemPriceRepository};
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::league::League;
use poe_queue_domain::time::{Duration as TimeDelta, now};
use support::{Via, spawn, spawn_with};

type Seen = Arc<Mutex<Vec<String>>>;

/// The longest the client waits between its three tries: its 2s and 8s
/// backoffs, each with up to a quarter more as jitter.
const WORST_BACKOFFS: Duration = Duration::from_millis(12_500);
/// Room for a loaded machine. Lookups that queued up instead of sharing a
/// load would take several times the whole wait, so this stays well short of that.
const SLACK: Duration = Duration::from_secs(15);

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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, seen)
}

#[tokio::test]
async fn a_huge_retry_after_is_not_a_server_error() {
    let (url, _) = trade_site(Duration::ZERO, || {
        let retry = [("retry-after", "18446744073709551615")];
        (StatusCode::TOO_MANY_REQUESTS, retry).into_response()
    })
    .await;
    let app = spawn_with(|c| c.trade.url = url).await;
    let page = app.page("/items?gem=Spark", None).await;
    assert!(page.contains("Trade search is busy"));
}

#[tokio::test]
async fn gem_lookups_share_one_failing_load_of_the_names() {
    let (url, seen) = trade_site(Duration::from_secs(1), || {
        StatusCode::BAD_GATEWAY.into_response()
    })
    .await;
    let app = spawn_with(|c| c.trade.url = url).await;
    let start = Instant::now();
    let get = |path| app.page(path, None);
    tokio::join!(
        get("/items?gem=a"),
        get("/items?gem=b"),
        get("/items?gem=c"),
        get("/items?gem=d"),
    );
    let page = get("/items?gem=e").await;
    assert!(page.contains("The trade site didn&#39;t answer"));
    assert!(
        start.elapsed() < 3 * Duration::from_secs(1) + WORST_BACKOFFS + SLACK,
        "5 lookups sharing one load of 1s, tried three times, took {:?}",
        start.elapsed()
    );
    assert_eq!(
        seen.lock().unwrap().len(),
        3,
        "one load, tried three times, and the failure is remembered for later lookups"
    );
}

#[tokio::test]
async fn made_up_gems_are_not_stored() {
    let (url, _) = trade_site(Duration::ZERO, || {
        r#"{"result":[{"id":"gem","entries":[{"type":"Spark"}]}]}"#.into_response()
    })
    .await;
    let app = spawn_with(|c| c.trade.url = url).await;
    for i in 0..5 {
        let page = app.page(&format!("/items?gem=nonsense{i}"), None).await;
        assert!(page.contains("The trade site has no gem called"), "{page}");
    }
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM gem_prices")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn only_old_records_of_unknown_gems_are_deleted() {
    let app = spawn().await;
    let repo = SqliteGemPriceRepository::new(app.db.clone());
    let league = League::standard();
    for (name, known, days_old) in [
        ("Old unknown", false, 2),
        ("New unknown", false, 0),
        ("Old known", true, 2),
    ] {
        repo.save(&GemPriceRecord {
            league: league.clone(),
            target: GemTarget::new(name).unwrap(),
            known,
            kind: None,
            price_exalted: None,
            listings: 0,
            search_url: String::new(),
            icon: None,
            fetched_at: now() - TimeDelta::days(days_old),
        })
        .await
        .unwrap();
    }
    repo.delete_unknown_before(now() - TimeDelta::days(1))
        .await
        .unwrap();
    let left: Vec<String> = sqlx::query_scalar("SELECT name FROM gem_prices ORDER BY name")
        .fetch_all(&app.db)
        .await
        .unwrap();
    assert_eq!(left, ["New unknown", "Old known"]);
}

#[tokio::test]
async fn trade_links_only_reach_the_search_endpoint() {
    // `{}`, gzipped and encoded.
    const EMPTY_QUERY: &str = "H4sIAAAAAAAAA6uuBQBDv6ajAgAAAA";
    let (url, seen) = trade_site(Duration::ZERO, || r#"{"id":"x"}"#.into_response()).await;
    let app = spawn_with(|c| c.trade.url = url).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    // The second link is searched, so waiting for it covers the first.
    for league in ["..", "Standard"] {
        let link = format!("https://www.pathofexile.com/trade2/search/poe2/{league}/{EMPTY_QUERY}");
        app.post(
            &format!("/groups/{group}/entries"),
            Some(&alice),
            Via::Fixi,
            &[("custom_name", "x"), ("trade_link", &link)],
        )
        .await;
    }
    let good = "/api/trade2/search/poe2/Standard";
    for _ in 0..100 {
        if seen.lock().unwrap().iter().any(|p| p == good) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(*seen.lock().unwrap(), [good]);
}
