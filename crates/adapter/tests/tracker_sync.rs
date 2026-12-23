//! Trade link prices from a stand-in poe-trade-tracker, falling back to the
//! stored trade site prices (ADR 0018). Never the real tracker.

mod support;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::json;
use support::{TestApp, Via, serve, spawn, spawn_with};

const ID: &str = "1e78fd4b61b6b51320a9c4d1aa774b54";
const LINK: &str = "https://www.pathofexile.com/trade2/search/poe2/Standard/tracked";

fn json_body(value: &serde_json::Value) -> Response {
    let text = value.to_string();
    ([(header::CONTENT_TYPE, "application/json")], text).into_response()
}

/// A tracker that prices every search it is given at `median`, and counts
/// its registrations.
async fn tracker(median: f64, state: &'static str) -> (String, Arc<Mutex<usize>>) {
    let registered = Arc::new(Mutex::new(0));
    let latest = json!({"taken_at": poe_queue_domain::time::now().unix_timestamp(), "outcome": "priced", "median": median,
                        "cheapest": 1.0, "total": 17, "currency": "exalted"});
    let on_latest = latest;
    let app = Router::new()
        .route(
            "/api/v1/searches",
            post(|State(n): State<Arc<Mutex<usize>>>| async move {
                *n.lock().unwrap() += 1;
                json_body(
                    &json!({"id": ID, "realm": "poe2", "league": "Standard", "label": "x",
                                  "state": "pending", "refresh_interval_s": 900,
                                  "latest": null, "next_refresh_at": null}),
                )
            }),
        )
        .route(
            "/api/v1/latest",
            get(move || async move {
                json_body(
                    &json!({"items": [{"id": ID, "state": state, "currency": "exalted",
                                             "latest": on_latest}], "not_found": []}),
                )
            }),
        )
        .with_state(registered.clone());
    (serve(app).await, registered)
}

async fn seed_stored_price(app: &TestApp, price: f64) {
    sqlx::query(
        "INSERT INTO trade_link_prices
             (league, search_id, outcome, price_exalted, listings, fetched_at)
         VALUES ('Standard', 'tracked', 'priced', ?, 3, ?)",
    )
    .bind(price)
    .bind(poe_queue_domain::time::to_db_string(
        poe_queue_domain::time::now(),
    ))
    .execute(&app.db)
    .await
    .unwrap();
}

async fn add_linked(app: &TestApp, user: &support::User, group: &str) -> String {
    app.post(
        &format!("/groups/{group}/entries"),
        Some(user),
        Via::Fixi,
        &[("custom_name", "Ring"), ("trade_link", LINK)],
    )
    .await
    .text()
    .await
    .unwrap()
}

/// The page once it says `wanted`: the lookup runs after the entry is added.
async fn page_with(app: &TestApp, user: &support::User, group: &str, wanted: &str) -> String {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let page = app.page(&format!("/groups/{group}"), Some(user)).await;
        if page.contains(wanted) || Instant::now() > until {
            return page;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn an_added_link_is_registered_with_the_tracker_and_priced_by_the_sync() {
    let (url, registered) = tracker(1234.0, "active").await;
    let app = spawn_with(|c| {
        c.tracker.url = Some(url);
        c.tracker.sync_interval = Duration::from_millis(100);
    })
    .await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    add_linked(&app, &alice, &group).await;

    let page = page_with(&app, &alice, &group, "1234.00 exalted").await;
    assert!(
        page.contains("of the 17 on the trade link in Standard"),
        "{page}"
    );
    assert_eq!(*registered.lock().unwrap(), 1);
    let stored: (String,) = sqlx::query_as("SELECT tracker_id FROM tracked_searches")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(stored.0, ID, "the id is kept, not the price");
}

#[tokio::test]
async fn the_tracker_price_wins_over_a_stored_one() {
    let (url, _) = tracker(1234.0, "active").await;
    let app = spawn_with(|c| {
        c.tracker.url = Some(url);
        c.tracker.sync_interval = Duration::from_millis(100);
    })
    .await;
    seed_stored_price(&app, 7.0).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    add_linked(&app, &alice, &group).await;

    let page = page_with(&app, &alice, &group, "1234.00 exalted").await;
    assert!(page.contains("1234.00 exalted"), "{page}");
}

#[tokio::test]
async fn a_tracker_that_is_down_leaves_the_stored_prices_in_place() {
    // Nothing listens at the tracker's address.
    let app = spawn_with(|c| c.tracker.url = Some("http://127.0.0.1:9".into())).await;
    seed_stored_price(&app, 7.0).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let board = add_linked(&app, &alice, &group).await;
    assert!(
        board.contains("of the 3 on the trade link in Standard"),
        "{board}"
    );
}

#[tokio::test]
async fn without_a_tracker_nothing_is_registered() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    add_linked(&app, &alice, &group).await;
    let rows: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM tracked_searches")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(rows.0, 0);
}

#[tokio::test]
async fn a_dormant_search_shows_the_stored_price_instead() {
    let (url, registered) = tracker(1234.0, "dormant").await;
    let app = spawn_with(|c| {
        c.tracker.url = Some(url);
        c.tracker.sync_interval = Duration::from_millis(100);
    })
    .await;
    seed_stored_price(&app, 7.0).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    add_linked(&app, &alice, &group).await;
    // Wait for a few passes of the sync.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert!(page.contains("7.00 exalted"), "{page}");
    assert!(!page.contains("1234.00"));
    assert_eq!(
        *registered.lock().unwrap(),
        1,
        "not woken again within a day"
    );
}
