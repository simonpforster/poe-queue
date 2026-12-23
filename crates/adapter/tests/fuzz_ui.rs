//! The server-side parts of the new UI: the add-item search (`?q=`) on the
//! group page and `/items`, hostile catalogue rows, and the folding default.
//! `FUZZ_ITERS=500` runs the random tests for longer, `FUZZ_SEED` varies them.

mod support;

use reqwest::StatusCode;
use support::fuzz::{Rng, check_html, find_word, iterations};
use support::{TestApp, User, Via, spawn};

impl Rng {
    fn query(&mut self) -> String {
        const PIECES: &[&str] = &[
            "<zq>",
            "\"zq=\"",
            "'zq='",
            "%",
            "%%",
            "_",
            "\\",
            "\\%",
            "\0",
            "%00",
            "\u{202e}",
            "İ",
            "神",
            "👩‍👩‍👧",
            "ring",
            "Ring",
            "zq",
            "  ",
            "a",
            "'; DROP TABLE poe_items;--",
            "{{ zq }}",
            "&lt;",
            "&",
            "+",
            "\u{301}",
            "ß",
        ];
        match self.below(10) {
            0 => String::new(),
            1 => "z".repeat(1 + self.below(6000)),
            _ => (0..=self.below(4)).map(|_| self.pick(PIECES)).collect(),
        }
    }
}

fn encode(s: &str) -> String {
    use std::fmt::Write as _;
    s.bytes().fold(String::new(), |mut out, b| {
        let _ = write!(out, "%{b:02X}");
        out
    })
}

async fn seed_hostile_item(
    app: &TestApp,
    n: usize,
    name: &str,
    base: Option<&str>,
    category: &str,
    icon: &str,
    price: f64,
) {
    let id = uuid::Uuid::new_v4().to_string();
    let now = poe_queue_domain::time::to_db_string(poe_queue_domain::time::now());
    sqlx::query(
        "INSERT INTO poe_items (id, api_id, name, base_type, category, icon_url, is_currency, cached_at)
         VALUES (?, ?, ?, ?, ?, ?, 0, ?)",
    )
    .bind(&id)
    .bind(format!("fz-{n}"))
    .bind(name)
    .bind(base)
    .bind(category)
    .bind(icon)
    .bind(&now)
    .execute(&app.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO item_prices (poe_item_id, league, price_exalted, updated_at) VALUES (?, 'Standard', ?, ?)",
    )
    .bind(&id)
    .bind(price)
    .bind(&now)
    .execute(&app.db)
    .await
    .unwrap();
}

/// Catalogue rows with hostile text and prices of every shape.
async fn hostile_catalogue(app: &TestApp, damaged: bool) {
    let mut prices = vec![
        0.0,
        -1.0,
        1e-300,
        0.004,
        0.5,
        99.99,
        100.0,
        12_345.678,
        1e15,
        1e300,
        -1e300,
        f64::MIN,
        f64::MAX,
        f64::MIN_POSITIVE,
    ];
    if damaged {
        prices.extend([f64::INFINITY, f64::NEG_INFINITY]);
    }
    let names = [
        "<zq> Ring",
        "\"zq=\" Ring",
        "'zq=' Ring",
        "Ring &lt;zq&gt;",
        "神 Ring",
        "Ring {{ zq }}",
    ];
    let icons = [
        "javascript:alert(1)",
        "\"zq=\"",
        "https://web.poecdn.com/x.png",
        "",
        "data:text/html,<zq>",
        "//evil.test/x",
    ];
    let categories = [
        "currency",
        "<zq>",
        "weapon",
        "",
        "accessory.ring",
        "\"zq=\"",
    ];
    for (n, price) in prices.iter().enumerate() {
        seed_hostile_item(
            app,
            n,
            names[n % names.len()],
            Some(names[(n + 1) % names.len()]),
            categories[n % categories.len()],
            icons[n % icons.len()],
            *price,
        )
        .await;
    }
}

async fn setup(damaged: bool) -> (TestApp, User, User, String, String) {
    let app = spawn().await;
    hostile_catalogue(&app, damaged).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let bob = app.register("Bob", "bob@example.test").await;
    let private = app.create_group(&alice, "Private").await;
    let public = app.create_group(&alice, "Public").await;
    let res = app
        .post(
            &format!("/groups/{public}/visibility"),
            Some(&alice),
            Via::Page,
            &[("visibility", "public")],
        )
        .await;
    assert!(res.status().is_redirection() || res.status().is_success());
    (app, alice, bob, private, public)
}

#[tokio::test]
async fn hostile_searches_and_rows_never_break_the_page_or_escape() {
    let (app, alice, bob, private, public) = setup(false).await;
    let mut rng = Rng::new(1);
    for i in 0..iterations() {
        let q = rng.query();
        let enc = encode(&q);
        for (group, viewer, name) in [
            (&private, Some(&alice), "member"),
            (&private, Some(&bob), "stranger"),
            (&private, None, "anonymous"),
            (&public, Some(&alice), "member"),
            (&public, Some(&bob), "visitor"),
            (&public, None, "anonymous"),
        ] {
            for via in [Via::Page, Via::Fixi] {
                let path = format!("/groups/{group}?q={enc}");
                let res = if via == Via::Fixi {
                    let mut h = reqwest::header::HeaderMap::new();
                    h.insert("fx-request", "true".parse().unwrap());
                    app.get_with(&path, viewer, h).await
                } else {
                    app.get(&path, viewer).await
                };
                let status = res.status();
                let body = res.text().await.unwrap();
                let what = format!("#{i} {name} {path:.80}");
                assert!(
                    !status.is_server_error(),
                    "{status} for {what}: {body:.300}"
                );
                if group == &private && name != "member" {
                    assert_eq!(status, StatusCode::NOT_FOUND, "{what}");
                    continue;
                }
                check_html(&body, &what);
                if name != "member" {
                    // Search results carry add buttons: members only.
                    assert!(!body.contains("/entries\""), "add form for {what}");
                    assert!(
                        !body.contains("add-result"),
                        "results for non-member {what}"
                    );
                }
            }
        }
        let res = app.get(&format!("/items?q={enc}"), Some(&alice)).await;
        let status = res.status();
        let body = res.text().await.unwrap();
        assert!(
            !status.is_server_error(),
            "{status} for /items?q={enc:.80}: {body:.300}"
        );
        check_html(&body, &format!("/items #{i}"));
    }
}

#[tokio::test]
async fn hostile_catalogue_rows_render_inert_in_search_results() {
    let (app, alice, _bob, private, _public) = setup(false).await;
    for q in ["Ring", "zq", "ring", "神"] {
        for path in [format!("/items?q={q}"), format!("/groups/{private}?q={q}")] {
            let body = app.page(&path, Some(&alice)).await;
            check_html(&body, &path);
            // A price tooltip stays short however absurd the stored price.
            for (i, _) in body.match_indices("title=\"") {
                let tip = &body[i + 7..];
                let tip = &tip[..tip.find('"').unwrap()];
                assert!(
                    tip.len() < 60 || !tip.contains("exalted"),
                    "{tip} in {path}"
                );
            }
            for bad in ["NaN", "inf"] {
                let at = find_word(&body, bad);
                let near = at.map(|i| &body[i.saturating_sub(120)..(i + 60).min(body.len())]);
                assert!(at.is_none(), "{bad} in {path}: {near:?}");
            }
        }
    }
}

#[tokio::test]
async fn infinite_catalogue_prices_are_not_shown_as_text() {
    let (app, alice, ..) = setup(true).await;
    let body = app.page("/items?q=Ring", Some(&alice)).await;
    assert!(find_word(&body, "inf").is_none(), "{body}");
}

#[tokio::test]
async fn folding_defaults_to_closed_only_past_five_purchases() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    for bought in 0..=8usize {
        let board = app
            .add_entry(&alice, &group, &format!("Item {bought}"), false)
            .await;
        app.purchase_first(&alice, &board).await;
        let count = bought + 1;
        for path in [
            format!("/groups/{group}"),
            format!("/groups/{group}?q={}", encode("Item")),
        ] {
            let page = app.page(&path, Some(&alice)).await;
            let closed = page.contains("data-purchased=\"closed\"");
            assert_eq!(closed, count > 5, "{count} purchased, {path}");
            let html_tag = &page[page.find("<html").unwrap()..];
            let html_tag = &html_tag[..html_tag.find('>').unwrap()];
            assert_eq!(
                html_tag.contains("data-purchased=\"closed\""),
                closed,
                "{html_tag}"
            );
            assert!(
                html_tag.matches("data-purchased").count() <= 1,
                "{html_tag}"
            );
        }
    }
}
