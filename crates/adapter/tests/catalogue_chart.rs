//! The price history of a catalogue entry, a lineage support gem here: read
//! from a stand-in `PoE2` Scout and from nothing else (ADR 0020).

mod support;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode as Status;
use axum::response::IntoResponse;
use axum::routing::get;
use poe_queue_adapter::outbound::persistence::item_repo::SqliteItemRepository;
use poe_queue_application::port::outbound::item_repo::ItemRepository;
use poe_queue_domain::time::{now, to_db_string};
use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{TestApp, User, Via, serve, spawn_with};

const CATALOGUE_ID: i64 = 4597;

#[derive(Default)]
struct Scout {
    /// Prices in exalted, newest first, an hour apart.
    prices: Vec<f64>,
    down: bool,
    /// (league, item id, logCount) of each read.
    reads: Vec<(String, String, String)>,
}

type Shared = Arc<Mutex<Scout>>;

async fn history(
    State(s): State<Shared>,
    Path((league, id)): Path<(String, String)>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> axum::response::Response {
    let mut s = s.lock().unwrap();
    s.reads
        .push((league, id, q.get("logCount").cloned().unwrap_or_default()));
    if s.down {
        return Status::SERVICE_UNAVAILABLE.into_response();
    }
    let points: Vec<Value> = s
        .prices
        .iter()
        .enumerate()
        .map(|(hours, price)| {
            let at = now() - poe_queue_domain::time::Duration::hours(i64::try_from(hours).unwrap());
            json!({"Price": price, "Time": to_db_string(at), "Quantity": 5})
        })
        .collect();
    axum::Json(json!({"PriceHistory": points, "HasMore": false})).into_response()
}

struct Setup {
    app: TestApp,
    scout: Shared,
    alice: User,
    group: String,
    lineage: String,
    unnumbered: String,
}

/// A lineage support at 300 exalted among others at 600 and 150 (a divine is 300).
async fn setup() -> Setup {
    let scout: Shared = Arc::new(Mutex::new(Scout::default()));
    let url = serve(
        Router::new()
            .route("/poe2/Leagues/{league}/Items/{id}/History", get(history))
            .with_state(scout.clone()),
    )
    .await;
    let app = spawn_with(|c| c.pricing.poe2scout_url = url).await;
    app.seed_item("divine", "Divine Orb", &[("Standard", 300.0)])
        .await;
    let lineage = app
        .seed_item(
            "einhars-beastrite",
            "Einhar's Beastrite",
            &[("Standard", 150.0)],
        )
        .await;
    let unnumbered = app
        .seed_item("uruks-smelting", "Uruk's Smelting", &[("Standard", 100.0)])
        .await;
    sqlx::query("UPDATE poe_items SET category = 'lineagesupportgems' WHERE api_id != 'divine'")
        .execute(&app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE poe_items SET catalogue_id = ? WHERE api_id = 'einhars-beastrite'")
        .bind(CATALOGUE_ID)
        .execute(&app.db)
        .await
        .unwrap();
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    for item in [&lineage, &unnumbered] {
        let res = app
            .post(
                &format!("/groups/{group}/entries"),
                Some(&alice),
                Via::Fixi,
                &[("poe_item_id", item.as_str()), ("destination", "queue")],
            )
            .await;
        assert_eq!(res.status(), StatusCode::OK);
    }
    Setup {
        app,
        scout,
        alice,
        group,
        lineage,
        unnumbered,
    }
}

async fn entry_of(s: &Setup, item: &str) -> String {
    sqlx::query_scalar("SELECT id FROM queue_items WHERE poe_item_id = ?")
        .bind(item)
        .fetch_one(&s.app.db)
        .await
        .unwrap()
}

fn chart(s: &Setup, entry: &str) -> String {
    format!("/groups/{}/entries/{entry}/chart", s.group)
}

fn reads(s: &Setup) -> Vec<(String, String, String)> {
    s.scout.lock().unwrap().reads.clone()
}

#[tokio::test]
async fn a_lineage_support_card_links_to_a_chart_drawn_from_scouts_history() {
    let s = setup().await;
    // 100 a week and a bit ago... 150 now, hourly.
    s.scout.lock().unwrap().prices = (0..200u32).map(|h| 150.0 - f64::from(h) * 0.25).collect();
    let entry = entry_of(&s, &s.lineage).await;
    let board = s
        .app
        .page(&format!("/groups/{}", s.group), Some(&s.alice))
        .await;
    assert!(board.contains("Price history"), "{board}");
    assert!(reads(&s).is_empty(), "the board asks nothing of Scout");

    let html = s.app.page(&chart(&s, &entry), Some(&s.alice)).await;
    assert!(html.contains("<svg"), "{html}");
    assert!(html.contains("now 150"), "{html}");
    assert!(html.contains("24h"), "{html}");
    let first = reads(&s);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(first[0].0, "Standard");
    assert_eq!(
        first[0].1,
        CATALOGUE_ID.to_string(),
        "the catalogue id, not the api id"
    );

    // The same read is reused for the next card, and the page reads its own range.
    s.app.page(&chart(&s, &entry), Some(&s.alice)).await;
    assert_eq!(reads(&s).len(), 1);
    let page = s
        .app
        .page(
            &format!("/groups/{}/entries/{entry}/history", s.group),
            Some(&s.alice),
        )
        .await;
    assert!(page.contains("Price history of Einhar"), "{page}");
    assert!(page.contains("<svg"), "{page}");
    assert!(!page.contains("Listed"), "no listings to count: {page}");
    assert_eq!(reads(&s).len(), 2);
}

#[tokio::test]
async fn a_price_of_a_divine_is_drawn_in_divine_at_todays_rate() {
    let s = setup().await;
    s.scout.lock().unwrap().prices = vec![600.0, 450.0, 300.0];
    let entry = entry_of(&s, &s.lineage).await;
    let html = s.app.page(&chart(&s, &entry), Some(&s.alice)).await;
    assert!(html.contains("1 to 2 div, now 2"), "{html}");
    assert!(
        html.contains("at today&#39;s rate") || html.contains("at today's rate"),
        "{html}"
    );
    assert!(
        html.contains("in divine at today"),
        "the text alternative says so: {html}"
    );
}

#[tokio::test]
async fn a_scout_failure_is_a_note_and_not_an_error_page() {
    let s = setup().await;
    s.scout.lock().unwrap().down = true;
    let entry = entry_of(&s, &s.lineage).await;
    for path in [
        chart(&s, &entry),
        format!("/groups/{}/entries/{entry}/history", s.group),
    ] {
        let html = s.app.page(&path, Some(&s.alice)).await;
        assert!(html.contains("answer: no price history for now"), "{html}");
        assert!(!html.contains("<svg viewBox"), "{html}");
    }
    // One read for each range; asking again within the failure's life asks nothing.
    assert_eq!(reads(&s).len(), 2);
    s.app.page(&chart(&s, &entry), Some(&s.alice)).await;
    assert_eq!(
        reads(&s).len(),
        2,
        "the failure is not asked about again at once"
    );
}

#[tokio::test]
async fn an_item_without_a_catalogue_id_has_no_chart_yet_and_asks_nothing() {
    let s = setup().await;
    let entry = entry_of(&s, &s.unnumbered).await;
    let html = s.app.page(&chart(&s, &entry), Some(&s.alice)).await;
    assert!(
        html.contains("No price history for this item yet"),
        "{html}"
    );
    assert_eq!(reads(&s).len(), 0);
}

#[tokio::test]
async fn the_catalogue_lacks_ids_only_while_no_item_has_one() {
    let s = setup().await;
    let items = SqliteItemRepository::new(s.app.db.clone());
    assert!(!items.lacks_catalogue_ids().await.unwrap());
    sqlx::query("UPDATE poe_items SET catalogue_id = NULL")
        .execute(&s.app.db)
        .await
        .unwrap();
    assert!(items.lacks_catalogue_ids().await.unwrap());
    sqlx::query("UPDATE poe_items SET catalogue_id = 7 WHERE api_id = 'divine'")
        .execute(&s.app.db)
        .await
        .unwrap();
    assert!(!items.lacks_catalogue_ids().await.unwrap());
}

#[tokio::test]
async fn catalogue_charts_follow_the_group_page_access_rules_and_ignore_item_ids() {
    let s = setup().await;
    s.scout.lock().unwrap().prices = vec![150.0, 149.0];
    let entry = entry_of(&s, &s.lineage).await;
    let bob = s.app.register("Bob", "bob@example.test").await;
    let other = s.app.create_group(&bob, "Elsewhere").await;
    assert_eq!(
        s.app.get(&chart(&s, &entry), Some(&bob)).await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        s.app.get(&chart(&s, &entry), None).await.status(),
        StatusCode::NOT_FOUND
    );
    let wrong_group = format!("/groups/{other}/entries/{entry}/chart");
    assert_eq!(
        s.app.get(&wrong_group, Some(&bob)).await.status(),
        StatusCode::NOT_FOUND
    );
    // A raw item id is no route at all.
    let by_item = format!("/groups/{}/entries/{}/chart", s.group, s.lineage);
    assert_eq!(
        s.app.get(&by_item, Some(&s.alice)).await.status(),
        StatusCode::NOT_FOUND
    );
    assert!(
        reads(&s).is_empty(),
        "nothing was asked of Scout for any of them"
    );
}
