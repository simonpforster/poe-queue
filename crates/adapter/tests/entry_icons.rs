//! Every entry has an image, and keeps it (ADR 0013).

mod support;

use poe_queue_adapter::outbound::persistence::item_repo::SqliteItemRepository;
use poe_queue_application::port::inbound::entry_icon::KeepEntryIcons;
use poe_queue_application::port::outbound::item_repo::ItemRepository;
use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::league::League;
use reqwest::StatusCode;
use reqwest::header::CACHE_CONTROL;
use serde_json::json;
use support::{
    StubGem, TestApp, User, Via, between, content_type, gem_stack, spawn, spawn_gems, spawn_with,
    trade_link,
};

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

/// A tracker whose cheapest Spark listing shows the image `Spark.png`.
async fn spark_stack() -> support::GemStack {
    gem_stack(vec![StubGem {
        icon: Some("https://web.poecdn.com/gen/image/Spark.png"),
        ..StubGem::skill("Spark", Some(10.0), 3)
    }])
    .await
}

/// The board once the tracker's sync has stored the image on the entry.
async fn board_with_image(app: &TestApp, group: &str, user: &User, file: &str) -> String {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let want = format!("{CDN}/{file}.png");
    loop {
        let stored: Vec<Option<String>> = sqlx::query_scalar("SELECT icon_url FROM queue_items")
            .fetch_all(&app.db)
            .await
            .unwrap();
        if stored.iter().any(|i| i.as_deref() == Some(want.as_str()))
            || std::time::Instant::now() > until
        {
            return app.page(&format!("/groups/{group}"), Some(user)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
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

#[tokio::test]
async fn an_image_survives_a_league_change_and_a_new_name() {
    let stack = spark_stack().await;
    let app = spawn_gems(&stack).await;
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
    let (alice, group) = member(&app).await;
    app.add_entry(&alice, &group, "Spark 21/20", false).await;
    let board = board_with_image(&app, &group, &alice, "Spark").await;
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
    let stack = spark_stack().await;
    let app = spawn_gems(&stack).await;
    let (alice, group) = member(&app).await;
    app.add_entry(&alice, &group, "Spark 21/20", false).await;
    board_with_image(&app, &group, &alice, "Spark").await;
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
    // Nothing listens at the tracker: a link still tells its category.
    let app = spawn_with(|c| c.tracker.url = Some("http://127.0.0.1:9".into())).await;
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
