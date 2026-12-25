//! Craft versus buy for 21/20 gems: the price check panel and the note on
//! queue entries. Prices, images and the kind of a gem come from a stand-in
//! poe-trade-tracker (ADR 0018).

mod support;

use reqwest::StatusCode;
use reqwest::header::{HeaderMap, HeaderValue};
use std::time::{Duration, Instant};

use support::{
    StubGem, TestApp, User, between, gem_stack, next_html, spawn, spawn_gems,
    spawn_gems_without_poe2db,
};

/// Without a league list, Standard is the only league on offer.
const LEAGUE: &str = "Standard";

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
        app.seed_item(api_id, name, &[(LEAGUE, ex)]).await;
    }
}

/// A gem whose kind was learnt before: the tracker is not asked for it.
async fn seed_kind(app: &TestApp, name: &str) {
    sqlx::query("INSERT INTO gem_kinds (gem, kind) VALUES (?, 'skill')")
        .bind(name.to_lowercase())
        .execute(&app.db)
        .await
        .unwrap();
}

fn gem(name: &'static str, median: Option<f64>, total: u32) -> StubGem {
    StubGem {
        icon: (name == "Spark").then_some("https://web.poecdn.com/gen/image/Spark.png"),
        ..StubGem::skill(name, median, total)
    }
}

/// The page once it says `wanted`: prices arrive from the tracker's sync.
async fn page_with(app: &TestApp, path: &str, user: Option<&User>, wanted: &str) -> String {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let page = app.page(path, user).await;
        if page.contains(wanted) || Instant::now() > until {
            return page;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn fixi() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("fx-request", HeaderValue::from_static("true"));
    h
}

#[tokio::test]
async fn price_check_compares_crafting_with_buying() {
    let stack = gem_stack(vec![gem("Spark", Some(3600.0), 12)]).await;
    let app = spawn_gems(&stack).await;
    seed_catalogue(&app).await;

    // Any case, with or without the 21/20 suffix.
    let page = page_with(
        &app,
        "/items?gem=spark+21%2F20",
        None,
        "<strong>Craft it</strong>",
    )
    .await;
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
    assert!(
        page.contains(&format!(
            r#"href="{}/trade2/search/poe2/Standard?q=%7B"#,
            stack.trade_url
        )),
        "the search, written into the address"
    );
    assert_eq!(
        *stack.registered.lock().unwrap(),
        ["Spark"],
        "registered once"
    );
    assert_eq!(
        stack
            .repoe_requests
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the names are loaded once"
    );
    assert_eq!(
        stack
            .poe2db_requests
            .load(std::sync::atomic::Ordering::SeqCst),
        1,
        "poe2db's list is read once"
    );
    assert!(
        page.contains(r#"<img class="item-icon" src="https://web.poecdn.com/gen/image/Spark.png" alt="" width="64" height="64" loading="lazy">"#),
        "the gem's image from the cheapest listing"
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
async fn price_check_explains_a_missing_price() {
    // Without a price service the craft side still shows.
    let app = spawn().await;
    seed_catalogue(&app).await;
    seed_kind(&app, "Arc").await;
    let page = app.page("/items?gem=Arc", None).await;
    assert!(page.contains("No price service set up"), "{page}");
    assert!(page.contains("7.85 <img"), "expected craft cost: {page}");
    assert!(!page.contains("Craft it") && !page.contains("Buy it"));

    let page = app.page("/items?gem=%3Cscript%3E", None).await;
    assert!(page.contains("Gem names use letters"));

    // A name the trade site hasn't got is never registered.
    let stack = gem_stack(vec![gem("Spark", Some(10.0), 1)]).await;
    let app = spawn_gems(&stack).await;
    seed_catalogue(&app).await;
    let page = app.page("/items?gem=Not+A+Gem", None).await;
    assert!(page.contains("The trade site has no gem called"), "{page}");
    assert!(stack.registered.lock().unwrap().is_empty());

    // Without poe2db's list a gem's kind is never guessed: a buy price and
    // no craft cost.
    let stack = gem_stack(vec![gem("Arc", Some(40.0), 3)]).await;
    let app = spawn_gems_without_poe2db(&stack).await;
    seed_catalogue(&app).await;
    let page = page_with(&app, "/items?gem=Arc", None, "3 listed").await;
    assert!(page.contains("3 listed"), "{page}");
    assert!(
        page.contains("Craft cost unknown"),
        "no guessing the kind: {page}"
    );
    assert!(!page.contains("7.85 <img"), "{page}");
}

#[tokio::test]
async fn queue_entries_for_21_20_gems_show_craft_versus_buy() {
    let stack = gem_stack(vec![gem("Spark", Some(1500.0), 4)]).await;
    let app = spawn_gems(&stack).await;
    seed_catalogue(&app).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;

    app.add_entry(&alice, &group, "Spark 21/20", false).await;
    app.add_entry(&alice, &group, "Doom Visor", false).await;
    // Buying at 1500 ex = 5 divine beats crafting at ~7.85 divine, once the
    // tracker's price has been read.
    let path = format!("/groups/{group}");
    let board = page_with(&app, &path, Some(&alice), "&rarr; <strong>buy</strong>").await;
    assert!(board.contains("&rarr; <strong>buy</strong>"));
    assert!(board.contains(r#"href="/items?gem=Spark&#38;league=Standard#craft""#));
    // The image follows the price by a moment: the sync keeps the entry's.
    let board = page_with(
        &app,
        &path,
        Some(&alice),
        r#"src="https://web.poecdn.com/gen/image/Spark.png""#,
    )
    .await;
    assert!(
        board.contains(r#"src="https://web.poecdn.com/gen/image/Spark.png""#),
        "the entry shows the gem's image from the tracker: {board}"
    );

    // An entry the tracker has no price for says so, and never waits on it.
    let board = app.add_entry(&alice, &group, "Arc 21/20", true).await;
    assert!(
        board.contains("No price yet") || board.contains("no gem called"),
        "{board}"
    );

    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert_eq!(page.matches("gem-craft\"").count(), 2, "Spark and Arc only");
}

#[tokio::test]
async fn purchased_gem_entries_keep_their_image_and_price() {
    let stack = gem_stack(vec![gem("Spark", Some(1500.0), 4)]).await;
    let app = spawn_gems(&stack).await;
    seed_catalogue(&app).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let mut ws = app.connect_ws(&group, Some(&alice), None).await.unwrap();
    next_html(&mut ws).await;

    app.add_entry(&alice, &group, "Spark 21/20", false).await;
    next_html(&mut ws).await;
    let board = page_with(
        &app,
        &format!("/groups/{group}"),
        Some(&alice),
        "<strong>buy</strong>",
    )
    .await;
    // The image follows the price by a moment.
    let board = page_with(
        &app,
        &format!("/groups/{group}"),
        Some(&alice),
        r#"src="https://web.poecdn.com/gen/image/Spark.png""#,
    )
    .await
    .max(board);
    // The updates that came with the price are read, so the next one is the purchase's.
    while tokio::time::timeout(Duration::from_millis(500), next_html(&mut ws))
        .await
        .is_ok()
    {}
    let queued = between(&board, r#"id="queue-list""#, "</ol>");
    let price = between(queued, r#"<span class="price""#, "</span>").to_string();
    assert!(price.contains("<img"), "priced while queued: {price}");

    let board = app.purchase_first(&alice, &board).await;
    // Syncs push updates too: read on to the one the purchase made.
    let mut pushed = next_html(&mut ws).await;
    while !pushed.contains(r#"<li class="entry tile purchased""#) {
        pushed = next_html(&mut ws).await;
    }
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

#[tokio::test]
async fn poe2dbs_list_decides_which_uncut_gem_a_gem_is_cut_from() {
    let spirit = |name| StubGem {
        spirit: true,
        ..gem(name, Some(500.0), 5)
    };
    // Skeletal Brute reserves Spirit but is cut from an Uncut Skill Gem, so
    // it is not on poe2db's list.
    let stack = gem_stack(vec![
        spirit("Herald of Ice"),
        gem("Skeletal Brute", Some(500.0), 5),
    ])
    .await;
    let app = spawn_gems(&stack).await;
    seed_catalogue(&app).await;
    for ex in [("uncut-spirit-gem-18", "Uncut Spirit Gem (Level 18)", 9.75)] {
        app.seed_item(ex.0, ex.1, &[(LEAGUE, ex.2)]).await;
    }
    let herald = page_with(&app, "/items?gem=Herald+of+Ice", None, "Uncut Spirit Gem").await;
    assert!(herald.contains("Uncut Spirit Gem"), "{herald}");
    let brute = page_with(&app, "/items?gem=Skeletal+Brute", None, "Uncut Skill Gem").await;
    assert!(!brute.contains("Uncut Spirit Gem"), "{brute}");
    assert!(brute.contains("Uncut Skill Gem"), "{brute}");
}

#[tokio::test]
async fn a_gem_entry_is_charted_from_the_trackers_history_of_its_search() {
    let stack = gem_stack(vec![gem("Spark", Some(120.0), 12)]).await;
    let app = spawn_gems(&stack).await;
    seed_catalogue(&app).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    app.add_entry(&alice, &group, "Spark 21/20", false).await;
    let entry: String = sqlx::query_scalar("SELECT id FROM queue_items WHERE custom_name = ?")
        .bind("Spark 21/20")
        .fetch_one(&app.db)
        .await
        .unwrap();
    // The sync registers the gem's search after the entry is added.
    let board = page_with(
        &app,
        &format!("/groups/{group}"),
        Some(&alice),
        "Price history",
    )
    .await;
    assert!(board.contains("Price history"), "{board}");

    let path = format!("/groups/{group}/entries/{entry}/chart");
    let html = page_with(&app, &path, Some(&alice), "<svg").await;
    assert!(html.contains("<svg"), "{html}");
    assert!(html.contains("60 to 120 ex, now 120"), "{html}");
}
