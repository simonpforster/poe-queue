//! Queue entries priced from their trade link (ADR 0012). Searches are
//! seeded in SQLite; the trade site address in tests has nothing listening,
//! so the board must render from the cache alone.

mod support;

use reqwest::StatusCode;
use support::{spawn, TestApp, Via};

const LEAGUE: &str = "Standard";
/// A readable search id (a gzipped, base64url-encoded query). Searching it
/// fails here, as nothing listens at the trade site address.
const UNSEARCHED: &str =
    "H4sIAAAAAAAAA6tWKi5JLCktVrKqVsovKMnMz1OyUsrPy8nMS1Wq1VEqqSxIBQq4ZJYBBRT8i5KUagEn-4_fMgAAAA";

fn link(id: &str) -> String {
    format!("https://www.pathofexile.com/trade2/search/poe2/{LEAGUE}/{id}")
}

/// A fresh search of a link, as the trade-link pricing stores it.
async fn seed_search(app: &TestApp, id: &str, outcome: &str, price: Option<f64>, listings: i64) {
    sqlx::query(
        "INSERT INTO trade_link_prices
             (league, search_id, outcome, price_exalted, listings, fetched_at)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(LEAGUE)
    .bind(id)
    .bind(outcome)
    .bind(price)
    .bind(listings)
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(&app.db)
    .await
    .unwrap();
}

async fn add_linked(
    app: &TestApp,
    user: &support::User,
    group: &str,
    name: &str,
    link: &str,
) -> String {
    let res = app
        .post(
            &format!("/groups/{group}/entries"),
            Some(user),
            Via::Fixi,
            &[("custom_name", name), ("trade_link", link)],
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK, "add {name}");
    res.text().await.unwrap()
}

#[tokio::test]
async fn entries_show_their_trade_link_price_or_why_there_is_none() {
    let app = spawn().await;
    // 1200 exalted, with no divine rate known: shown in exalted.
    seed_search(&app, "priced", "priced", Some(1200.0), 17).await;
    seed_search(&app, "empty", "no_listings", None, 0).await;
    seed_search(&app, "gone", "expired", None, 0).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;

    add_linked(&app, &alice, &group, "Ring", &link("priced")).await;
    add_linked(&app, &alice, &group, "Empty", &link("empty")).await;
    add_linked(&app, &alice, &group, "Gone", &link("gone")).await;
    add_linked(
        &app,
        &alice,
        &group,
        "Ninja",
        "https://poe.ninja/poe2/economy",
    )
    .await;
    let board = add_linked(&app, &alice, &group, "Pending", &link(UNSEARCHED)).await;

    assert!(
        board.contains("median of the 5 cheapest instant buyout listings of the 17 on the trade link in Standard"),
        "{board}"
    );
    assert!(board.contains("no instant buyout listings"));
    assert!(board.contains("search expired or unreadable: no price"));
    assert!(board.contains("not a trade site search, so not priced"));
    assert!(
        board.contains("price pending"),
        "a failed search isn't stored, so it stays pending"
    );
    assert!(board.contains("Total"));
    assert!(board.contains("+ 4 unpriced"), "{board}");

    // The full page renders the same, without JavaScript.
    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert_eq!(
        page.matches("trade-note").count(),
        4,
        "all but the priced one"
    );
}
