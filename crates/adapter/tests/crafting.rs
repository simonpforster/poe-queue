//! Craft versus buy for 21/20 gems: the price check panel and the note on
//! queue entries. Trade searches are seeded in SQLite; the trade site address
//! in tests has nothing listening, which stands in for an outage.

mod support;

use reqwest::StatusCode;
use reqwest::header::{HeaderMap, HeaderValue};
use support::{TestApp, between, next_html, spawn};

/// Without a league list, Standard is the only league on offer.
const LEAGUE: &str = "Standard";

async fn seed_price(app: &TestApp, api_id: &str, name: &str, exalted: f64) {
    let id = uuid::Uuid::new_v4().to_string();
    let now = poe_queue_domain::time::to_db_string(poe_queue_domain::time::now());
    sqlx::query(
        "INSERT INTO poe_items (id, api_id, name, category, icon_url, is_currency, cached_at)
         VALUES (?, ?, ?, 'currency', '', 1, ?)",
    )
    .bind(&id)
    .bind(api_id)
    .bind(name)
    .bind(&now)
    .execute(&app.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO item_prices (poe_item_id, league, price_exalted, updated_at) VALUES (?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(LEAGUE)
    .bind(exalted)
    .bind(&now)
    .execute(&app.db)
    .await
    .unwrap();
}

/// Craft inputs: one attempt costs 0.75 + 4 × 3.25 + 154.5 + 4.75 = 173 ex,
/// so the average craft is 8 × 173 + 970 = 2354 ex, about 7.8 divine.
async fn seed_catalogue(app: &TestApp) {
    for (api_id, name, ex) in [
        ("divine", "Divine Orb", 300.0),
        ("gcp", "Gemcutter's Prism", 3.25),
        ("perfect-jewellers-orb", "Perfect Jeweller's Orb", 154.5),
        ("vaal", "Vaal Orb", 4.75),
        ("uncut-skill-gem-18", "Uncut Skill Gem (Level 18)", 0.75),
        ("uncut-skill-gem-20", "Uncut Skill Gem (Level 20)", 970.0),
    ] {
        seed_price(app, api_id, name, ex).await;
    }
}

/// A fresh trade search for a skill gem with a typical price.
async fn seed_trade(app: &TestApp, name: &str, exalted: f64, listings: i64) {
    sqlx::query(
        "INSERT INTO gem_prices
             (league, gem, name, known, kind, price_exalted, listings, search_url, icon_url,
              fetched_at)
         VALUES (?, ?, ?, 1, 'skill', ?, ?, ?, ?, ?)",
    )
    .bind(LEAGUE)
    .bind(name.to_lowercase())
    .bind(name)
    .bind(exalted)
    .bind(listings)
    .bind(format!("https://trade.test/{name}"))
    .bind(format!("https://web.poecdn.com/gen/image/{name}.png"))
    .bind(poe_queue_domain::time::to_db_string(
        poe_queue_domain::time::now(),
    ))
    .execute(&app.db)
    .await
    .unwrap();
}

fn fixi() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("fx-request", HeaderValue::from_static("true"));
    h
}

#[tokio::test]
async fn price_check_compares_crafting_with_buying() {
    let app = spawn().await;
    seed_catalogue(&app).await;
    seed_trade(&app, "Spark", 3600.0, 12).await;

    // Any case, with or without the 21/20 suffix.
    let page = app.page("/items?gem=spark+21%2F20", None).await;
    assert!(
        page.contains(r#"<details class="card" id="craft" open>"#),
        "panel open"
    );
    assert!(page.contains("Spark 21/20"), "the trade site's spelling");
    assert!(page.contains("<strong>Craft it</strong>"));
    // 3600 - 2354 = 1246 ex ≈ 4.15 divine saved; expected 2354 ≈ 7.85 divine.
    assert!(page.contains("4.15 <img"), "saving in divines");
    assert!(page.contains("7.85 <img"), "expected craft cost");
    assert!(page.contains("12 listed"));
    assert!(page.contains(r#"href="https://trade.test/Spark""#));
    assert!(
        page.contains(r#"<img class="item-icon" src="https://web.poecdn.com/gen/image/Spark.png" alt="" width="64" height="64" loading="lazy">"#),
        "the gem's image from its cached search"
    );
    assert!(page.contains("32 &times; Gemcutter&#39;s Prism"));
    assert!(page.contains("18 attempts"), "the unlucky case");

    // The panel's own form, through fixi, returns only the fragment.
    let res = app
        .get_with("/items/gem-craft?gem=Spark&league=Standard", None, fixi())
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let fragment = res.text().await.unwrap();
    assert!(fragment.contains("<strong>Craft it</strong>"));
    assert!(!fragment.contains("<html"));

    // Without JS it lands on the price check page with the panel open.
    let res = app
        .get("/items/gem-craft?gem=Spark&league=Standard", None)
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(
        res.headers()["location"],
        "/items?gem=Spark&league=Standard"
    );

    // The open panel keeps the page inside the first round trip (ADR 0004).
    let mut gzip = HeaderMap::new();
    gzip.insert("accept-encoding", HeaderValue::from_static("gzip"));
    let res = app.get_with("/items?gem=Spark", None, gzip).await;
    let size = res.bytes().await.unwrap().len();
    assert!(size < 14 * 1024, "price check page is {size} bytes gzipped");

    let closed = app.page("/items", None).await;
    assert!(
        closed.contains(r#"<details class="card" id="craft">"#),
        "closed without a gem"
    );
}

#[tokio::test]
async fn price_check_explains_a_missing_trade_price() {
    let app = spawn().await;
    seed_catalogue(&app).await;

    // Nothing cached and the trade site unreachable: the craft side still shows.
    let page = app.page("/items?gem=Arc", None).await;
    assert!(page.contains("The trade site didn&#39;t answer"));
    assert!(page.contains("7.85 <img"), "expected craft cost");
    assert!(!page.contains("Craft it") && !page.contains("Buy it"));

    let page = app.page("/items?gem=%3Cscript%3E", None).await;
    assert!(page.contains("Gem names use letters"));
}

#[tokio::test]
async fn queue_entries_for_21_20_gems_show_craft_versus_buy() {
    let app = spawn().await;
    seed_catalogue(&app).await;
    seed_trade(&app, "Spark", 1500.0, 4).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;

    let board = app.add_entry(&alice, &group, "Spark 21/20", false).await;
    app.add_entry(&alice, &group, "Doom Visor", false).await;
    // Buying at 1500 ex = 5 divine beats crafting at ~7.85 divine.
    assert!(board.contains("21/20: craft ~7.85"), "{board}");
    assert!(board.contains("&rarr; <strong>buy</strong>"));
    assert!(board.contains(r#"href="/items?gem=Spark&#38;league=Standard#craft""#));
    assert!(
        board.contains(r#"src="https://web.poecdn.com/gen/image/Spark.png""#),
        "the entry shows the gem's image"
    );

    // An entry without a cached search says so, and never waits on trade.
    let board = app.add_entry(&alice, &group, "Arc 21/20", true).await;
    assert!(board.contains("No trade price yet."));

    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert_eq!(page.matches("gem-craft\"").count(), 2, "Spark and Arc only");
}

#[tokio::test]
async fn purchased_gem_entries_keep_their_image_and_price() {
    let app = spawn().await;
    seed_catalogue(&app).await;
    seed_trade(&app, "Spark", 1500.0, 4).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let mut ws = app.connect_ws(&group, Some(&alice), None).await.unwrap();
    next_html(&mut ws).await;

    let board = app.add_entry(&alice, &group, "Spark 21/20", false).await;
    next_html(&mut ws).await;
    let queued = between(&board, r#"id="queue-list""#, "</ol>");
    let price = between(queued, r#"<span class="price""#, "</span>").to_string();
    assert!(price.contains("<img"), "priced while queued: {price}");

    let board = app.purchase_first(&alice, &board).await;
    let pushed = next_html(&mut ws).await;
    let full = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    let page = app
        .page(&format!("/groups/{group}/purchased"), Some(&alice))
        .await;
    for (place, html) in [
        ("board", board.as_str()),
        ("live update", pushed.as_str()),
        ("group page", full.as_str()),
        ("purchased page", page.as_str()),
    ] {
        let purchased = &html[html
            .find(r#"<li class="entry tile purchased""#)
            .expect(place)..];
        assert!(
            purchased.contains(r#"src="https://web.poecdn.com/gen/image/Spark.png""#),
            "{place} shows the gem's image: {purchased}"
        );
        assert!(
            purchased.contains(&price),
            "{place} keeps the price: {purchased}"
        );
        assert!(
            !purchased.contains("gem-craft"),
            "{place} drops the craft-or-buy advice once bought"
        );
    }
}
