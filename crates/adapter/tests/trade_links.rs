//! Queue entries priced from their trade link (ADR 0012). Searches are
//! seeded in SQLite; the trade site address in tests has nothing listening,
//! so the board must render from the cache alone.

mod support;

use reqwest::StatusCode;
use support::{TestApp, Via, spawn};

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
    seed_listed(app, id, outcome, price, listings, None, None).await;
}

/// A fresh search that also kept the listed item's image and unique name.
async fn seed_listed(
    app: &TestApp,
    id: &str,
    outcome: &str,
    price: Option<f64>,
    listings: i64,
    icon_url: Option<&str>,
    unique_name: Option<&str>,
) {
    sqlx::query(
        "INSERT INTO trade_link_prices
             (league, search_id, outcome, price_exalted, listings, icon_url, unique_name,
              fetched_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(LEAGUE)
    .bind(id)
    .bind(outcome)
    .bind(price)
    .bind(listings)
    .bind(icon_url)
    .bind(unique_name)
    .bind(poe_queue_domain::time::to_db_string(
        poe_queue_domain::time::now(),
    ))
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

const BELT_ICON: &str = "https://web.poecdn.com/gen/image/HeavyBelt.png";

#[tokio::test]
async fn entries_show_the_listed_items_image_and_unique_name() {
    let app = spawn().await;
    seed_listed(
        &app,
        "belt",
        "priced",
        Some(1200.0),
        3,
        Some(BELT_ICON),
        Some("Headhunter"),
    )
    .await;
    // A row that somehow holds an image from elsewhere is refused on the
    // way out too.
    seed_listed(
        &app,
        "rogue",
        "priced",
        Some(10.0),
        1,
        Some("https://evil.test/x.png"),
        None,
    )
    .await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;

    let board = add_linked(&app, &alice, &group, "Chase belt", &link("belt")).await;
    assert!(
        board.contains(&format!(
            r#"<img class="item-icon" src="{BELT_ICON}" alt="" width="64" height="64" loading="lazy">"#
        )),
        "{board}"
    );
    assert!(
        board.contains(r#"<span class="dim small">Headhunter</span>"#),
        "the unique's name next to a vague custom name"
    );

    let board = add_linked(&app, &alice, &group, "Headhunter", &link("belt")).await;
    // The unique's name shows next to the first entry's vague name only; the
    // second entry is already named Headhunter.
    assert_eq!(
        board.matches(r#"class="dim small">Headhunter<"#).count(),
        1,
        "not repeated when the custom name says it: {board}"
    );
    assert_eq!(board.matches(">Headhunter</strong>").count(), 1);

    let board = add_linked(&app, &alice, &group, "Rogue", &link("rogue")).await;
    assert!(!board.contains("evil.test"), "{board}");
}

#[tokio::test]
async fn purchased_entries_keep_their_trade_link_image_and_price() {
    let app = spawn().await;
    seed_listed(
        &app,
        "belt",
        "priced",
        Some(1200.0),
        3,
        Some(BELT_ICON),
        Some("Headhunter"),
    )
    .await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;

    let board = add_linked(&app, &alice, &group, "Chase belt", &link("belt")).await;
    let board = app.purchase_first(&alice, &board).await;
    let page = app
        .page(&format!("/groups/{group}/purchased"), Some(&alice))
        .await;
    for (place, html) in [("board", board.as_str()), ("purchased page", page.as_str())] {
        let purchased = &html[html
            .find(r#"<li class="entry tile purchased""#)
            .expect(place)..];
        assert!(
            purchased.contains(&format!(r#"src="{BELT_ICON}""#)),
            "{place}: {purchased}"
        );
        assert!(purchased.contains("Headhunter"), "{place}: {purchased}");
        assert!(
            purchased.contains("1200 <img"),
            "{place} keeps the price: {purchased}"
        );
    }
}
