//! Every entry has an image, and keeps it (ADR 0013).

mod support;

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use poe_queue_adapter::outbound::persistence::item_repo::SqliteItemRepository;
use poe_queue_adapter::outbound::persistence::queue_repo::SqliteQueueRepository;
use poe_queue_application::port::inbound::entry_icon::KeepEntryIcons;
use poe_queue_application::port::outbound::item_repo::ItemRepository;
use poe_queue_application::port::outbound::queue_repo::QueueRepository;
use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::league::League;
use reqwest::StatusCode;
use reqwest::header::CACHE_CONTROL;
use serde_json::{Value, json};
use support::{TestApp, User, Via, between, content_type, spawn, spawn_with};

const CDN: &str = "https://web.poecdn.com/gen/image";

/// Asserts which picture `name`'s entry shows: an image's file name on the
/// CDN, or `#category`.
#[track_caller]
fn assert_picture(board: &str, name: &str, want: &str) {
    let title = format!(r#"">{name}</strong>"#);
    let at = board
        .find(&title)
        .unwrap_or_else(|| panic!("no entry {name:?}"));
    let entry = &board[..at];
    let icon = &entry[entry.rfind(r#"class="item-icon""#).expect("an icon")..];
    if want.starts_with('#') {
        assert!(icon.contains(r#"aria-hidden="true""#), "{icon}");
        let href = between(icon, r#"<use href=""#, "\"");
        assert!(href.starts_with("/static/item-icons.svg?v="), "{href}");
        assert!(href.ends_with(want), "{name}: {href}, not {want}");
    } else {
        assert_eq!(between(icon, "src=\"", "\""), format!("{CDN}/{want}.png"));
    }
}

async fn seed_catalogue(app: &TestApp, items: &[(&str, Option<&str>, &str, &str)]) {
    let items: Vec<PoeItem> = items
        .iter()
        .map(|(name, base, category, icon)| {
            PoeItem::new(
                name.to_string(),
                name.to_string(),
                base.map(str::to_string),
                category.to_string(),
                icon.to_string(),
                false,
            )
        })
        .collect();
    SqliteItemRepository::new(app.db.clone())
        .upsert_catalogue(&League::standard(), &items)
        .await
        .unwrap();
}

async fn seed_gem(app: &TestApp, name: &str) {
    sqlx::query(
        "INSERT INTO gem_prices
             (league, gem, name, known, price_exalted, listings, search_url, icon_url, fetched_at)
         VALUES ('Standard', ?, ?, 1, 5, 1, '', ?, ?)",
    )
    .bind(name.to_lowercase())
    .bind(name)
    .bind(format!("{CDN}/{name}.png"))
    .bind(poe_queue_domain::time::to_db_string(
        poe_queue_domain::time::now(),
    ))
    .execute(&app.db)
    .await
    .unwrap();
}

/// The only entry's edit URL.
async fn edit_url(app: &TestApp, group: &str) -> String {
    let id: String = sqlx::query_scalar("SELECT id FROM queue_items WHERE group_id = ?")
        .bind(group)
        .fetch_one(&app.db)
        .await
        .unwrap();
    format!("/groups/{group}/entries/{id}/edit")
}

async fn edit(app: &TestApp, user: &User, url: &str, name: &str, link: &str) -> String {
    let form = [("custom_name", name), ("trade_link", link)];
    let res = app.post(url, Some(user), Via::Fixi, &form).await;
    assert_eq!(res.status(), StatusCode::OK);
    res.text().await.unwrap()
}

async fn member(app: &TestApp) -> (User, String) {
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    (alice, group)
}

/// A trade link whose search id holds `query`, as the site's do.
fn trade_link(query: &Value) -> String {
    let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
    gz.write_all(query.to_string().as_bytes()).unwrap();
    let id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(gz.finish().unwrap());
    format!("https://www.pathofexile.com/trade2/search/poe2/Standard/{id}")
}

/// What the stand-in trade site answers searches with.
#[derive(Clone, Copy)]
enum Market {
    Selling,
    SoldOut,
    Rejecting,
}

async fn trade_site(market: Arc<Mutex<Market>>) -> String {
    let search = move || {
        let market = *market.lock().unwrap();
        async move {
            match market {
                Market::Selling => (
                    StatusCode::OK,
                    Json(json!({ "id": "s", "total": 1, "result": ["a"] })),
                ),
                Market::SoldOut => (
                    StatusCode::OK,
                    Json(json!({ "id": "s", "total": 0, "result": [] })),
                ),
                Market::Rejecting => (StatusCode::BAD_REQUEST, Json(json!({}))),
            }
        }
    };
    let fetch = || async {
        Json(json!({ "result": [{
            "listing": { "price": { "amount": 5, "currency": "exalted" } },
            "item": { "icon": format!("{CDN}/Listed.png"), "rarity": "Rare" },
        }]}))
    };
    let router = Router::new()
        .route("/api/trade2/search/poe2/{league}", post(search))
        .route("/api/trade2/fetch/{ids}", get(fetch));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

/// Wait for the background search to store `outcome`, then make it stale.
async fn searched(app: &TestApp, outcome: &str) {
    for _ in 0..100 {
        let done = sqlx::query(
            "UPDATE trade_link_prices SET fetched_at = '2020-01-01T00:00:00Z'
             WHERE outcome = ? AND fetched_at > '2021'",
        )
        .bind(outcome)
        .execute(&app.db)
        .await
        .unwrap();
        if done.rows_affected() > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no {outcome} search within 10s");
}

/// The stored image, once the lookup that finds it has finished.
async fn stored_icon(app: &TestApp) -> Option<String> {
    for _ in 0..30 {
        let icon: Option<String> = sqlx::query_scalar("SELECT icon_url FROM queue_items")
            .fetch_one(&app.db)
            .await
            .unwrap();
        if icon.is_some() {
            return icon;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    None
}

#[tokio::test]
async fn an_image_survives_sold_out_and_expired_searches_and_losing_the_link() {
    let market = Arc::new(Mutex::new(Market::Selling));
    let trade_url = trade_site(market.clone()).await;
    let app = spawn_with(|c| c.trade.url = trade_url).await;
    let (alice, group) = member(&app).await;
    app.add_entry(&alice, &group, "Doom Loop", false).await;
    let url = edit_url(&app, &group).await;
    let link = trade_link(&json!({ "type": "Sapphire Ring" }));

    let board = edit(&app, &alice, &url, "Doom Loop", &link).await;
    assert_picture(&board, "Doom Loop", "#ring");
    // NoRates: no currency prices are seeded, but the listing has an image.
    searched(&app, "no_rates").await;
    assert_eq!(
        stored_icon(&app).await,
        Some(format!("{CDN}/Listed.png")),
        "the search stores its image on the entry"
    );

    for (now, outcome) in [
        (Market::SoldOut, "no_listings"),
        (Market::Rejecting, "expired"),
    ] {
        *market.lock().unwrap() = now;
        edit(&app, &alice, &url, "Doom Loop", &link).await;
        searched(&app, outcome).await;
        let board = app.page(&format!("/groups/{group}"), Some(&alice)).await;
        assert_picture(&board, "Doom Loop", "Listed");
        let cached: Option<String> = sqlx::query_scalar("SELECT icon_url FROM trade_link_prices")
            .fetch_one(&app.db)
            .await
            .unwrap();
        assert!(
            cached.is_some(),
            "the {outcome} search kept the cached image"
        );
    }

    let board = edit(&app, &alice, &url, "Doom Loop", "").await;
    assert_picture(&board, "Doom Loop", "Listed");
}

#[tokio::test]
async fn an_image_survives_a_league_change_and_a_new_name() {
    let app = spawn().await;
    for (i, league) in ["Standard", "Hardcore"].iter().enumerate() {
        sqlx::query(
            "INSERT INTO leagues (name, is_current, is_hardcore, position) VALUES (?, 0, ?, ?)",
        )
        .bind(league)
        .bind(i64::try_from(i).unwrap())
        .bind(i64::try_from(i).unwrap())
        .execute(&app.db)
        .await
        .unwrap();
    }
    seed_gem(&app, "Spark").await;
    let (alice, group) = member(&app).await;
    let board = app.add_entry(&alice, &group, "Spark 21/20", false).await;
    assert_picture(&board, "Spark 21/20", "Spark");

    let res = app
        .post(
            &format!("/groups/{group}/league"),
            Some(&alice),
            Via::Page,
            &[("league", "Hardcore")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert!(page.contains(">Hardcore<"));
    assert_picture(&page, "Spark 21/20", "Spark");

    let url = edit_url(&app, &group).await;
    let board = edit(&app, &alice, &url, "My favourite", "").await;
    assert_picture(&board, "My favourite", "Spark");
}

#[tokio::test]
async fn custom_names_borrow_a_catalogue_image() {
    let app = spawn().await;
    let (hh, magebl) = (format!("{CDN}/HH.png"), format!("{CDN}/MB.png"));
    seed_catalogue(
        &app,
        &[
            ("Headhunter", Some("Heavy Belt"), "accessory", &hh),
            ("Mageblood", Some("Utility Belt"), "accessory", &magebl),
        ],
    )
    .await;
    let (alice, group) = member(&app).await;
    let board = app
        .add_entry(&alice, &group, "headhunter, good roll", false)
        .await;
    assert_picture(&board, "headhunter, good roll", "HH");

    let url = edit_url(&app, &group).await;
    let board = edit(&app, &alice, &url, "Mageblood", "").await;
    assert_picture(&board, "Mageblood", "MB");
    let board = edit(&app, &alice, &url, "Something else", "").await;
    assert_picture(&board, "Something else", "MB");
}

#[tokio::test]
async fn a_guess_from_the_name_never_replaces_a_found_image() {
    let app = spawn().await;
    seed_gem(&app, "Spark").await;
    let (alice, group) = member(&app).await;
    app.add_entry(&alice, &group, "Spark 21/20", false).await;
    seed_catalogue(&app, &[("Spark", None, "x", &format!("{CDN}/Other.png"))]).await;

    app.icons.refresh_stored().await.unwrap();
    let url = edit_url(&app, &group).await;
    let board = edit(&app, &alice, &url, "Spark 21/20", "").await;
    assert_picture(&board, "Spark 21/20", "Spark");
}

#[tokio::test]
async fn the_catalogue_keeps_icons_and_only_accepts_the_image_server() {
    let app = spawn().await;
    let (alice, group) = member(&app).await;
    app.add_entry(&alice, &group, "Mageblood", false).await;
    let board = app.add_entry(&alice, &group, "Mirror", false).await;
    assert_picture(&board, "Mageblood", "#unknown");

    // The catalogue learns of the items later: the next refresh fills in.
    let good = format!("{CDN}/MB.png");
    let base = Some("Utility Belt");
    seed_catalogue(
        &app,
        &[
            ("Mageblood", base, "accessory", &good),
            ("Mirror", None, "currency", "https://evil.test/x.png"),
        ],
    )
    .await;
    assert_eq!(app.icons.refresh_stored().await.unwrap(), 1);
    assert_eq!(app.icons.refresh_stored().await.unwrap(), 0, "settled");
    // Then loses the icon again.
    seed_catalogue(&app, &[("Mageblood", base, "accessory", "")]).await;
    let kept: String =
        sqlx::query_scalar("SELECT icon_url FROM poe_items WHERE name = 'Mageblood'")
            .fetch_one(&app.db)
            .await
            .unwrap();
    assert_eq!(kept, good);

    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert_picture(&page, "Mageblood", "MB");
    assert_picture(&page, "Mirror", "#unknown");
    let search = app.page("/items?q=mirror", None).await;
    assert!(!search.contains("evil.test"));
    assert!(search.contains("#currency"), "{search}");
}

#[tokio::test]
async fn entries_without_an_image_show_their_category_or_a_placeholder() {
    let app = spawn().await;
    let (alice, group) = member(&app).await;
    for (name, want) in [
        ("Boots 35 ms", "#boots"),
        ("Arc 21/20", "#gem"),
        ("Doom Loop", "#unknown"),
    ] {
        let board = app.add_entry(&alice, &group, name, false).await;
        assert_picture(&board, name, want);
    }
    let link = trade_link(&json!({ "filters": { "type_filters": { "filters": {
        "category": { "option": "weapon.bow" }
    }}}}));
    let form = [("custom_name", "Sky ring"), ("trade_link", link.as_str())];
    let res = app
        .post(
            &format!("/groups/{group}/entries"),
            Some(&alice),
            Via::Fixi,
            &form,
        )
        .await;
    let board = res.text().await.unwrap();
    assert_picture(&board, "Sky ring", "#weapon");

    let sprite = between(&board, r#"<use href=""#, "#");
    let res = app.get(sprite, None).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        res.headers()[CACHE_CONTROL]
            .to_str()
            .unwrap()
            .contains("immutable")
    );
    assert_eq!(content_type(&res), "image/svg+xml");
    assert!(res.text().await.unwrap().contains(r#"<symbol id="weapon""#));
}

#[tokio::test]
async fn a_bought_entry_is_pictured_only_while_it_has_no_image() {
    let app = spawn().await;
    let (alice, group) = member(&app).await;
    for name in [
        "Doom Loop",
        "Doom Ring",
        "Doom Belt",
        "Doom Gem",
        "Doom Orb",
    ] {
        app.add_entry(&alice, &group, name, false).await;
    }
    sqlx::query("UPDATE queue_items SET status = 'purchased', position = NULL WHERE custom_name != 'Doom Belt'")
        .execute(&app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE queue_items SET icon_url = '' WHERE custom_name = 'Doom Gem'")
        .execute(&app.db)
        .await
        .unwrap();
    sqlx::query("UPDATE queue_items SET icon_url = ? WHERE custom_name = 'Doom Ring'")
        .bind(format!("{CDN}/Old.png"))
        .execute(&app.db)
        .await
        .unwrap();

    // An entry with a catalogue item takes that item's image: never pictured here.
    seed_catalogue(
        &app,
        &[("Doom Orb", None, "currency", &format!("{CDN}/Doom.png"))],
    )
    .await;
    sqlx::query(
        "UPDATE queue_items SET poe_item_id = (SELECT id FROM poe_items WHERE name = 'Doom Orb')
         WHERE custom_name = 'Doom Orb'",
    )
    .execute(&app.db)
    .await
    .unwrap();

    let found = SqliteQueueRepository::new(app.db.clone())
        .custom_entries_needing_picture_containing("doom")
        .await
        .unwrap();
    let mut names: Vec<_> = found.iter().filter_map(|(_, e)| e.custom_name()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["Doom Belt", "Doom Gem", "Doom Loop"],
        "the open entry, and bought ones with no image (or an empty one); not the one that has one"
    );

    // The write holds the same rule: a bought entry that has an image keeps it.
    let repo = SqliteQueueRepository::new(app.db.clone());
    let new = poe_queue_domain::item::icon::ItemIcon::parse(&format!("{CDN}/New.png")).unwrap();
    let all: Vec<_> = repo.all_entries().await.unwrap();
    let ids: Vec<_> = all
        .iter()
        .map(|(_, e)| (e.id().clone(), new.clone()))
        .collect();
    repo.remember_found_icons(&ids).await.unwrap();
    let mut icons: Vec<(String, Option<String>)> = all_icons(&app).await;
    icons.sort();
    let want = |name: &str, icon: &str| (name.to_string(), Some(format!("{CDN}/{icon}.png")));
    assert_eq!(
        icons,
        [
            want("Doom Belt", "New"),
            want("Doom Gem", "New"),
            want("Doom Loop", "New"),
            want("Doom Orb", "New"),
            want("Doom Ring", "Old"),
        ]
    );
}

async fn all_icons(app: &TestApp) -> Vec<(String, Option<String>)> {
    sqlx::query_as("SELECT custom_name, icon_url FROM queue_items")
        .fetch_all(&app.db)
        .await
        .unwrap()
}
