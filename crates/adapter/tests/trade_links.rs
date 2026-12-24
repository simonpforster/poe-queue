//! Queue entries priced from their trade link, by a stand-in poe-trade-tracker
//! and by nothing else (ADR 0018). Never the real tracker.

mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::{Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use support::{TestApp, User, Via, serve, spawn, spawn_with};

const LEAGUE: &str = "Standard";

/// What the stand-in says about one search, by its link's last path segment.
struct Search {
    id: &'static str,
    state: &'static str,
    latest: Value,
}

#[derive(Default)]
struct Tracker {
    searches: HashMap<&'static str, Search>,
    registered: usize,
}

type Shared = Arc<Mutex<Tracker>>;

fn link(id: &str) -> String {
    format!("https://www.pathofexile.com/trade2/search/poe2/{LEAGUE}/{id}")
}

fn json_body(value: &Value) -> Response {
    let text = value.to_string();
    ([(header::CONTENT_TYPE, "application/json")], text).into_response()
}

fn priced(median: f64) -> Value {
    json!({"taken_at": poe_queue_domain::time::now().unix_timestamp(), "outcome": "priced",
           "median": median, "cheapest": 1.0, "total": 17, "currency": "exalted"})
}

fn unpriced(outcome: &str) -> Value {
    json!({"taken_at": poe_queue_domain::time::now().unix_timestamp(), "outcome": outcome,
           "median": null, "cheapest": null, "total": 0, "currency": "exalted"})
}

fn search(id: &'static str, state: &'static str, latest: Value) -> Search {
    Search { id, state, latest }
}

/// A tracker that registers every link it knows as pending, and then answers
/// `/latest` with what it says about them.
async fn tracker(searches: Vec<(&'static str, Search)>) -> (String, Shared) {
    let shared: Shared = Arc::new(Mutex::new(Tracker {
        searches: searches.into_iter().collect(),
        registered: 0,
    }));
    let app = Router::new()
        .route(
            "/api/v1/searches",
            post(
                |State(t): State<Shared>, axum::Json(body): axum::Json<Value>| async move {
                    let mut t = t.lock().unwrap();
                    t.registered += 1;
                    let link = body["link"].as_str().unwrap_or_default();
                    let key = link.rsplit('/').next().unwrap_or_default();
                    let id = t
                        .searches
                        .get(key)
                        .map_or("0".repeat(32), |s| s.id.to_string());
                    json_body(
                        &json!({"id": id, "realm": "poe2", "league": LEAGUE, "label": "x",
                                      "state": "pending", "refresh_interval_s": 900,
                                      "latest": null, "next_refresh_at": null}),
                    )
                },
            ),
        )
        .route(
            "/api/v1/latest",
            get(
                |State(t): State<Shared>, Query(q): Query<HashMap<String, String>>| async move {
                    let t = t.lock().unwrap();
                    let wanted = q.get("ids").cloned().unwrap_or_default();
                    let items: Vec<Value> = t
                        .searches
                        .values()
                        .filter(|s| wanted.contains(s.id))
                        .map(|s| {
                            json!({"id": s.id, "state": s.state, "currency": "exalted",
                                        "latest": s.latest})
                        })
                        .collect();
                    json_body(&json!({"items": items, "not_found": []}))
                },
            ),
        )
        .with_state(shared.clone());
    (serve(app).await, shared)
}

async fn linked_app(searches: Vec<(&'static str, Search)>) -> (TestApp, Shared) {
    let (url, shared) = tracker(searches).await;
    let app = spawn_with(|c| {
        c.tracker.url = Some(url);
        c.tracker.sync_interval = Duration::from_millis(100);
    })
    .await;
    (app, shared)
}

async fn add_linked(app: &TestApp, user: &User, group: &str, name: &str, link: &str) -> String {
    let res = app
        .post(
            &format!("/groups/{group}/entries"),
            Some(user),
            Via::Fixi,
            &[("custom_name", name), ("trade_link", link)],
        )
        .await;
    res.text().await.unwrap()
}

/// The page once it says `wanted`: lookups and syncs run after the add.
async fn page_with(app: &TestApp, user: &User, group: &str, wanted: &str) -> String {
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
async fn entries_show_the_trackers_price_or_why_there_is_none() {
    let (app, tracker) = linked_app(vec![
        (
            "priced",
            search("1e78fd4b61b6b51320a9c4d1aa774b54", "active", priced(1200.0)),
        ),
        (
            "empty",
            search(
                "2e78fd4b61b6b51320a9c4d1aa774b54",
                "active",
                unpriced("no_listings"),
            ),
        ),
        (
            "gone",
            search(
                "3e78fd4b61b6b51320a9c4d1aa774b54",
                "active",
                unpriced("expired"),
            ),
        ),
        (
            "asleep",
            search("4e78fd4b61b6b51320a9c4d1aa774b54", "dormant", priced(5.0)),
        ),
        (
            "ended",
            search("5e78fd4b61b6b51320a9c4d1aa774b54", "ended", priced(5.0)),
        ),
        (
            "new",
            search("6e78fd4b61b6b51320a9c4d1aa774b54", "pending", Value::Null),
        ),
    ])
    .await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    for (name, id) in [
        ("Ring", "priced"),
        ("Empty", "empty"),
        ("Gone", "gone"),
        ("Asleep", "asleep"),
        ("Ended", "ended"),
        ("Pending", "new"),
    ] {
        add_linked(&app, &alice, &group, name, &link(id)).await;
    }
    add_linked(
        &app,
        &alice,
        &group,
        "Ninja",
        "https://poe.ninja/poe2/economy",
    )
    .await;

    // Registrations and reads come one after another: wait for the last of them.
    let mut page = String::new();
    for wanted in [
        "paused",
        "1200.00 exalted",
        "search ended",
        "no instant buyout",
    ] {
        page = page_with(&app, &alice, &group, wanted).await;
    }
    assert!(
        page.contains("median of the 5 cheapest instant buyout listings of the 17 on the trade link in Standard"),
        "{page}"
    );
    for note in [
        "no instant buyout listings",
        "search expired or unreadable: no price",
        "price paused",
        "search ended on the tracker: no price",
        "price pending",
        "not a trade site search, so not priced",
    ] {
        assert!(page.contains(note), "{note}: {page}");
    }
    assert!(
        !page.contains("5.00 exalted"),
        "a sleeping search shows no number"
    );
    assert_eq!(
        tracker.lock().unwrap().registered,
        6,
        "the ninja link isn't registered"
    );
}

fn with_item(mut latest: Value, item: Value) -> Value {
    latest["cheapest_item"] = item;
    latest
}

#[tokio::test]
async fn a_link_entry_shows_the_cheapest_listings_image_and_unique_name() {
    let belt = json!({"name": "Headhunter", "type_line": "Heavy Belt", "base_type": "Heavy Belt",
        "rarity": "unique", "icon": "https://web.poecdn.com/gen/image/HH.png", "properties": []});
    // A rarity this version doesn't know, a name that is not a unique's, and
    // an image from any other host.
    let odd = json!({"name": "Random Name", "type_line": "Ring", "base_type": "Ring",
        "rarity": "newrarity", "icon": "https://evil.test/x.png", "properties": []});
    let (app, _) = linked_app(vec![
        (
            "belt",
            search(
                "1e78fd4b61b6b51320a9c4d1aa774b54",
                "active",
                with_item(priced(1200.0), belt),
            ),
        ),
        (
            "odd",
            search(
                "2e78fd4b61b6b51320a9c4d1aa774b54",
                "active",
                with_item(priced(50.0), odd),
            ),
        ),
    ])
    .await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    add_linked(&app, &alice, &group, "Belt", &link("belt")).await;
    add_linked(&app, &alice, &group, "Ring", &link("odd")).await;
    page_with(&app, &alice, &group, "50.00 exalted").await;
    let page = page_with(
        &app,
        &alice,
        &group,
        r#"src="https://web.poecdn.com/gen/image/HH.png""#,
    )
    .await;
    assert!(page.contains("Headhunter</span>"), "{page}");
    assert!(!page.contains("Random Name"), "{page}");
    assert!(!page.contains("evil.test"), "{page}");
}

#[tokio::test]
async fn a_tracker_that_cannot_be_reached_leaves_links_unpriced() {
    // Nothing listens at the tracker's address.
    let app = spawn_with(|c| c.tracker.url = Some("http://127.0.0.1:9".into())).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    add_linked(&app, &alice, &group, "Ring", &link("x")).await;
    let page = page_with(&app, &alice, &group, "tracker unavailable").await;
    assert!(page.contains("tracker unavailable: no price"), "{page}");
}

#[tokio::test]
async fn without_a_tracker_trade_links_are_not_priced_and_nothing_is_registered() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let board = add_linked(&app, &alice, &group, "Ring", &link("x")).await;
    assert!(
        !board.contains("price pending") && !board.contains("exalted,"),
        "{board}"
    );
    let rows: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM tracked_searches")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(rows.0, 0);
}

#[tokio::test]
async fn the_ids_of_registered_links_are_kept_and_never_a_price() {
    let id = "1e78fd4b61b6b51320a9c4d1aa774b54";
    let (app, _) = linked_app(vec![("priced", search(id, "active", priced(1200.0)))]).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    add_linked(&app, &alice, &group, "Ring", &link("priced")).await;
    page_with(&app, &alice, &group, "1200.00 exalted").await;
    let stored: (String,) = sqlx::query_as("SELECT tracker_id FROM tracked_searches")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(stored.0, id);
}
