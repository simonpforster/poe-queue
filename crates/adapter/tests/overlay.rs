//! The stream overlay page and its live socket (ADR 0021).

mod support;

use reqwest::StatusCode;
use support::{Pushed, TestApp, User, Via, between, next_html, next_push, spawn};
use tokio_tungstenite::tungstenite::Error as WsError;

struct Setup {
    app: TestApp,
    alice: User,
    group: String,
    token: String,
}

impl Setup {
    fn path(&self) -> String {
        format!("/overlay/{}", self.token)
    }

    fn group_path(&self, tail: &str) -> String {
        format!("/groups/{}{tail}", self.group)
    }

    async fn owner_post(&self, tail: &str, form: &[(&str, &str)]) -> reqwest::Response {
        let url = self.group_path(tail);
        self.app
            .post(&url, Some(&self.alice), Via::Page, form)
            .await
    }

    async fn add_item(&self, item_id: &str) {
        let form = [("poe_item_id", item_id), ("destination", "queue")];
        let res = self
            .app
            .post(
                &self.group_path("/entries"),
                Some(&self.alice),
                Via::Fixi,
                &form,
            )
            .await;
        assert_eq!(res.status(), StatusCode::OK);
    }

    async fn queue_ids(&self) -> Vec<String> {
        sqlx::query_scalar("SELECT id FROM queue_items WHERE status = 'queued' ORDER BY position")
            .fetch_all(&self.app.db)
            .await
            .unwrap()
    }
}

async fn setup() -> Setup {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raiders").await;
    let url = format!("/groups/{group}/overlay/enable");
    let page = app
        .post(&url, Some(&alice), Via::Page, &[])
        .await
        .text()
        .await
        .unwrap();
    let link = between(&page, r#"id="overlay-link" readonly value=""#, "\"");
    let token = link.rsplit('/').next().unwrap().to_string();
    Setup {
        app,
        alice,
        group,
        token,
    }
}

/// One item per tile: its badge text, or `-` for a tile with no badge.
fn tiles(html: &str) -> Vec<&str> {
    html.split("<li")
        .skip(1)
        .map(|li| {
            li.split_once(r#"class="ov-price">"#)
                .map_or("-", |(_, rest)| rest.split('<').next().unwrap())
        })
        .collect()
}

#[tokio::test]
async fn the_token_alone_shows_the_queue_in_order_up_to_the_depth() {
    let s = setup().await;
    for name in ["First", "Second", "Third", "Fourth"] {
        s.app.add_entry(&s.alice, &s.group, name, false).await;
    }
    s.app
        .add_entry(&s.alice, &s.group, "Staged one", true)
        .await;
    let board = s.app.add_entry(&s.alice, &s.group, "Bought", false).await;
    let _ = board;
    let ids = s.queue_ids().await;
    let res = s
        .app
        .post(
            &s.group_path(&format!("/entries/{}/purchase", ids[4])),
            Some(&s.alice),
            Via::Fixi,
            &[],
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);

    // No session: the group is private, the link is enough.
    let res = s.app.get(&s.path(), None).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["cache-control"], "no-store");
    assert_eq!(res.headers()["referrer-policy"], "no-referrer");
    assert!(
        res.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    let html = res.text().await.unwrap();
    assert_eq!(tiles(&html).len(), 3, "default depth is 3");
    assert!(!html.contains("First"), "the overlay shows no names");
    assert!(html.contains("background:transparent"));
    assert!(!html.contains("Alice"), "no names of who added what");
    assert!(!html.contains("Staged one") && !html.contains("Bought"));
    assert!(!html.contains("<nav") && !html.contains("app.css"));

    s.owner_post(
        "/overlay/settings",
        &[("depth", "2"), ("layout", "vertical")],
    )
    .await;
    let html = s.app.page(&s.path(), None).await;
    assert_eq!(tiles(&html).len(), 2);
    assert!(html.contains("ov-vertical"));
}

#[tokio::test]
async fn prices_show_in_divine_and_only_when_asked_for() {
    let s = setup().await;
    s.app
        .seed_item("divine", "Divine Orb", &[("Standard", 300.0)])
        .await;
    let chaos = s
        .app
        .seed_item("chaos", "Chaos Orb", &[("Standard", 600.0)])
        .await;
    s.app
        .post(
            &s.group_path("/entries"),
            Some(&s.alice),
            Via::Fixi,
            &[("poe_item_id", chaos.as_str()), ("destination", "queue")],
        )
        .await;
    s.app.add_entry(&s.alice, &s.group, "Custom", false).await;

    let html = s.app.page(&s.path(), None).await;
    assert_eq!(
        html.matches(r#"class="ov-price""#).count(),
        1,
        "none for an unpriced entry"
    );
    assert!(
        html.contains(r#"class="ov-price">2<img"#),
        "600 exalted at 300 is 2 divine: {html}"
    );

    s.owner_post(
        "/overlay/settings",
        &[("depth", "3"), ("layout", "horizontal")],
    )
    .await;
    let html = s.app.page(&s.path(), None).await;
    assert!(
        !html.contains(r#"class="ov-price""#),
        "an unticked box hides prices"
    );
}

#[tokio::test]
async fn an_empty_queue_shows_nothing() {
    let s = setup().await;
    let html = s.app.page(&s.path(), None).await;
    assert!(tiles(&html).is_empty() && !html.contains("<ol"));
}

#[tokio::test]
async fn a_bad_unknown_disabled_or_regenerated_token_is_the_same_404() {
    let s = setup().await;
    let unknown = "ab".repeat(32);
    let paths = [
        "/overlay/short".to_string(),
        format!("/overlay/{}", s.token.to_uppercase()),
        format!("/overlay/{unknown}"),
    ];
    let mut seen = Vec::new();
    for path in &paths {
        let res = s.app.get(path, None).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(res.headers()["cache-control"], "no-store");
        seen.push(res.text().await.unwrap());
    }

    let old = s.token.clone();
    let res = s.owner_post("/overlay/regenerate", &[]).await;
    assert_eq!(res.status(), StatusCode::OK);
    let res = s.app.get(&format!("/overlay/{old}"), None).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    seen.push(res.text().await.unwrap());

    s.owner_post("/overlay/disable", &[]).await;
    let page = s.app.page(&s.group_path("/overlay"), Some(&s.alice)).await;
    assert!(page.contains("Create overlay link"));
    let res = s.app.get(&format!("/overlay/{unknown}"), None).await;
    seen.push(res.text().await.unwrap());

    assert!(seen.iter().all(|b| *b == seen[0]), "every 404 is identical");
}

#[tokio::test]
async fn the_socket_pushes_changes_and_closes_when_the_link_is_replaced() {
    let s = setup().await;
    s.app
        .seed_item("divine", "Divine Orb", &[("Standard", 300.0)])
        .await;
    let chaos = s
        .app
        .seed_item("chaos", "Chaos Orb", &[("Standard", 600.0)])
        .await;
    let mirror = s
        .app
        .seed_item("mirror", "Mirror", &[("Standard", 3000.0)])
        .await;
    s.add_item(&chaos).await;
    s.add_item(&mirror).await;
    let live = format!("{}/live", s.path());

    let mut ws = s.app.connect_ws_at(&live, None, None).await.unwrap();
    let first = next_html(&mut ws).await;
    assert_eq!(tiles(&first), ["2", "10"]);

    s.app.add_entry(&s.alice, &s.group, "Third", false).await;
    assert_eq!(tiles(&next_html(&mut ws).await), ["2", "10", "-"]);

    let ids = s.queue_ids().await;
    let res = s
        .app
        .post(
            &s.group_path(&format!("/entries/{}/move", ids[2])),
            Some(&s.alice),
            Via::Fixi,
            &[("to", "0")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(tiles(&next_html(&mut ws).await), ["-", "2", "10"]);

    s.owner_post(
        "/overlay/settings",
        &[("depth", "1"), ("layout", "vertical")],
    )
    .await;
    let pushed = next_html(&mut ws).await;
    assert_eq!(tiles(&pushed), ["-"]);
    assert!(pushed.contains("ov-vertical"));

    let res = s.owner_post("/overlay/regenerate", &[]).await;
    assert_eq!(res.status(), StatusCode::OK);
    match next_push(&mut ws).await {
        Pushed::Closed(code) => assert_eq!(code, 4004),
        Pushed::Html(h) => panic!("the old link still got data: {h}"),
    }

    let refused = s.app.connect_ws_at(&live, None, None).await;
    assert!(matches!(refused, Err(WsError::Http(r)) if r.status() == 404));
}

#[tokio::test]
async fn a_socket_with_a_bad_token_is_refused_before_the_upgrade() {
    let s = setup().await;
    for path in [
        "/overlay/nope/live",
        &format!("/overlay/{}/live", "0".repeat(64)),
    ] {
        let refused = s.app.connect_ws_at(path, None, None).await;
        assert!(
            matches!(refused, Err(WsError::Http(r)) if r.status() == 404),
            "{path}"
        );
    }
}

#[tokio::test]
async fn the_owners_settings_card_previews_the_overlay_from_the_session() {
    let s = setup().await;
    s.app
        .add_entry(&s.alice, &s.group, "Mirror Shard", false)
        .await;
    let page = s.app.page(&s.group_path("/overlay"), Some(&s.alice)).await;
    assert!(page.contains("Preview") && page.contains("ov-backdrop"));
    let preview = &page[page.find("ov-backdrop").unwrap()..];
    assert!(preview.contains("<li class=\"ov-item\""));
    assert!(!preview.contains("Mirror Shard"));
    assert!(!page.contains(&s.token));
    let res = s.app.get(&s.group_path("/overlay"), None).await;
    assert_ne!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn stray_overlay_paths_get_the_same_404_with_the_same_headers() {
    let s = setup().await;
    let mut seen = Vec::new();
    for path in [
        "/overlay".to_string(),
        "/overlay/".to_string(),
        format!("/overlay/{}/extra", s.token),
        "/overlay/%FF".to_string(),
        format!("/overlay/{}/live/", s.token),
    ] {
        let res = s.app.get(&path, None).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(
            res.headers()
                .get("cache-control")
                .map(|v| v.to_str().unwrap()),
            Some("no-store"),
            "{path}"
        );
        assert_eq!(res.headers()["referrer-policy"], "no-referrer", "{path}");
        seen.push(res.text().await.unwrap());
    }
    assert!(seen.iter().all(|b| *b == seen[0]));
    let res = s.app.get(&format!("{}/", s.path()), None).await;
    assert_eq!(res.status(), StatusCode::OK, "a trailing slash is fine");
}

#[tokio::test]
async fn a_ninth_socket_for_one_overlay_is_refused() {
    let s = setup().await;
    let live = format!("{}/live", s.path());
    let mut open = Vec::new();
    for _ in 0..8 {
        open.push(s.app.connect_ws_at(&live, None, None).await.unwrap());
    }
    let refused = s.app.connect_ws_at(&live, None, None).await;
    assert!(matches!(refused, Err(WsError::Http(r)) if r.status() == 404));
    drop(open.pop());
    // The freed slot is taken back once the server notices the close.
    for _ in 0..50 {
        if s.app.connect_ws_at(&live, None, None).await.is_ok() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("a closed socket never freed its slot");
}

#[tokio::test]
async fn a_failed_render_closes_the_socket_instead_of_keeping_old_content() {
    let s = setup().await;
    s.app.add_entry(&s.alice, &s.group, "First", false).await;
    let live = format!("{}/live", s.path());
    let mut ws = s.app.connect_ws_at(&live, None, None).await.unwrap();
    next_html(&mut ws).await;

    // The overlay's price read now fails; the add itself still publishes its event.
    sqlx::query("ALTER TABLE item_prices RENAME TO item_prices_away")
        .execute(&s.app.db)
        .await
        .unwrap();
    let form = [("custom_name", "Second"), ("destination", "queue")];
    let url = s.group_path("/entries");
    s.app.post(&url, Some(&s.alice), Via::Fixi, &form).await;
    match next_push(&mut ws).await {
        Pushed::Closed(code) => assert_eq!(code, 1011),
        Pushed::Html(h) => panic!("stale data after a failed lookup: {h}"),
    }
}
