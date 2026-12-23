//! Each priced trade search leaves a point behind (ADR 0016).

mod support;

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use poe_queue_adapter::outbound::persistence::price_history_repo::SqlitePriceHistoryRepository;
use poe_queue_application::port::outbound::price_history_repo::{
    PriceHistoryRepository, PricePoint, PriceSource, SeriesKey,
};
use poe_queue_application::port::outbound::trade::TradeListing;
use poe_queue_application::port::outbound::trade_link_price_repo::LinkSearchOutcome;
use poe_queue_domain::league::League;
use poe_queue_domain::time::{Duration as TimeDelta, from_unix_seconds, now};
use reqwest::StatusCode;
use serde_json::{Value, json};
use support::{TestApp, Via, spawn, spawn_with};

#[derive(Clone, Copy)]
enum Market {
    Selling,
    SoldOut,
    Rejecting,
}

/// Answers searches by `market`, counting them.
async fn trade_site(market: Arc<Mutex<Market>>, searches: Arc<AtomicUsize>) -> String {
    let search = move || {
        let market = *market.lock().unwrap();
        searches.fetch_add(1, Ordering::SeqCst);
        async move {
            match market {
                Market::Selling => (
                    axum::http::StatusCode::OK,
                    Json(json!({ "id": "s", "total": 42, "result": ["a", "b"] })),
                ),
                Market::SoldOut => (
                    axum::http::StatusCode::OK,
                    Json(json!({ "id": "s", "total": 0, "result": [] })),
                ),
                Market::Rejecting => (axum::http::StatusCode::BAD_REQUEST, Json(json!({}))),
            }
        }
    };
    let fetch = || async {
        Json(json!({ "result": [
            { "listing": { "price": { "amount": 7, "currency": "exalted" } }, "item": {} },
            { "listing": { "price": { "amount": 2, "currency": "chaos" } }, "item": {} },
        ]}))
    };
    let router = Router::new()
        .route("/api/trade2/search/poe2/{league}", post(search))
        .route("/api/trade2/fetch/{ids}", get(fetch));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

fn trade_link(query: &Value) -> String {
    let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
    gz.write_all(query.to_string().as_bytes()).unwrap();
    let id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(gz.finish().unwrap());
    format!("https://www.pathofexile.com/trade2/search/poe2/Standard/{id}")
}

async fn point_outcomes(app: &TestApp) -> Vec<String> {
    sqlx::query_scalar("SELECT outcome FROM price_points ORDER BY recorded_at")
        .fetch_all(&app.db)
        .await
        .unwrap()
}

/// How many 100ms polls to wait for a background job: it runs on the same
/// machine as everything else, so the budget is long.
const POLLS: usize = 300;

/// Wait until `count` points exist, then make the cached search stale and
/// move every point back a minute, so the next one is a different second.
async fn after_points(app: &TestApp, count: usize) {
    for _ in 0..POLLS {
        if point_outcomes(app).await.len() >= count {
            sqlx::query("UPDATE trade_link_prices SET fetched_at = '2020-01-01T00:00:00Z'")
                .execute(&app.db)
                .await
                .unwrap();
            sqlx::query("UPDATE price_points SET recorded_at = recorded_at - 60")
                .execute(&app.db)
                .await
                .unwrap();
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("fewer than {count} points within {}s", POLLS / 10);
}

#[tokio::test]
async fn searching_a_link_records_a_point_for_every_outcome_but_expires_once() {
    let market = Arc::new(Mutex::new(Market::Selling));
    let searches = Arc::new(AtomicUsize::new(0));
    let trade_url = trade_site(market.clone(), searches.clone()).await;
    let app = spawn_with(|c| c.trade.url = trade_url).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    app.add_entry(&alice, &group, "Doom Loop", false).await;
    let id: String = sqlx::query_scalar("SELECT id FROM queue_items")
        .fetch_one(&app.db)
        .await
        .unwrap();
    let edit = format!("/groups/{group}/entries/{id}/edit");
    let link = trade_link(&json!({ "type": "Sapphire Ring" }));
    let submit = || async {
        let form = [("custom_name", "Doom Loop"), ("trade_link", link.as_str())];
        let res = app.post(&edit, Some(&alice), Via::Fixi, &form).await;
        assert_eq!(res.status(), StatusCode::OK);
    };

    // No currency rates are seeded, so listings are found but can't be priced.
    submit().await;
    after_points(&app, 1).await;
    *market.lock().unwrap() = Market::SoldOut;
    submit().await;
    after_points(&app, 2).await;
    *market.lock().unwrap() = Market::Rejecting;
    submit().await;
    after_points(&app, 3).await;
    // Still rejected: the end was already marked. Wait for that search to
    // be stored, which is when a second point would follow.
    submit().await;
    for _ in 0..POLLS {
        let stored: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM trade_link_prices WHERE fetched_at > '2021'")
                .fetch_one(&app.db)
                .await
                .unwrap();
        if searches.load(Ordering::SeqCst) == 4 && stored == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(searches.load(Ordering::SeqCst), 4);
    assert_eq!(
        point_outcomes(&app).await,
        ["no_rates", "no_listings", "expired"]
    );

    let (total, asks): (i64, Option<String>) =
        sqlx::query_as("SELECT total, asks FROM price_points WHERE outcome = 'no_rates'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(total, 42, "the site's total, not the two listings fetched");
    assert_eq!(asks.as_deref(), Some("7 exalted;2 chaos"));
    let series: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM price_series")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(series, 1, "one search, one series");
}

fn point(subject: &str, secs_ago: i64, median: Option<f64>) -> PricePoint {
    PricePoint {
        series: SeriesKey {
            source: PriceSource::TradeLink,
            league: League::standard(),
            subject: subject.into(),
        },
        recorded_at: from_unix_seconds(now().unix_timestamp() - secs_ago).unwrap(),
        outcome: if median.is_some() {
            LinkSearchOutcome::Priced
        } else {
            LinkSearchOutcome::NoListings
        },
        median_exalted: median,
        cheapest_exalted: median.map(|m| m - 1.0),
        total: 17,
        divine_exalted: Some(300.0),
        asks: vec![
            TradeListing {
                amount: 2.5,
                currency: "divine".into(),
            },
            TradeListing {
                amount: 60.0,
                currency: "chaos".into(),
            },
        ],
    }
}

#[tokio::test]
async fn the_repository_keeps_points_per_series_in_time_order() {
    let app = spawn().await;
    let repo = SqlitePriceHistoryRepository::new(app.db.clone());
    let a_new = point("a", 10, Some(5.0));
    let a_old = point("a", 7_200, Some(4.0));
    let a_none = point("a", 3_600, None);
    for p in [&a_new, &a_old, &a_none, &point("b", 10, Some(9.0))] {
        repo.record(p).await.unwrap();
    }
    let day_ago = now() - TimeDelta::days(1);
    let got = repo.series(&a_new.series, day_ago).await.unwrap();
    assert_eq!(got, [a_old.clone(), a_none, a_new.clone()]);

    let since = now() - TimeDelta::hours(1) - TimeDelta::minutes(30);
    assert_eq!(repo.series(&a_new.series, since).await.unwrap().len(), 2);

    // A second point in the same second is dropped; the first stays.
    let mut again = a_new.clone();
    again.median_exalted = Some(99.0);
    repo.record(&again).await.unwrap();
    let got = repo.series(&a_new.series, day_ago).await.unwrap();
    assert_eq!(got.len(), 3);
    assert_eq!(got[2].median_exalted, Some(5.0));

    let unknown = SeriesKey {
        subject: "c".into(),
        ..a_new.series
    };
    assert_eq!(repo.series(&unknown, day_ago).await.unwrap().len(), 0);
}
