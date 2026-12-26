//! Group leagues: choosing one, changing it, prices following it, and
//! upgrading a database from before leagues.

mod support;

use poe_queue_adapter::build_app;
use reqwest::StatusCode;
use support::{TestApp, Via, between, config, spawn};

/// What the price source would report: a running challenge league pair plus
/// the permanent leagues.
async fn seed_leagues(app: &TestApp) {
    for (i, (name, current, hc)) in [
        ("Dawn", true, false),
        ("HC Dawn", true, true),
        ("Standard", false, false),
        ("Hardcore", false, true),
        ("Dusk", false, false),
    ]
    .iter()
    .enumerate()
    {
        sqlx::query(
            "INSERT INTO leagues (name, is_current, is_hardcore, position) VALUES (?, ?, ?, ?)",
        )
        .bind(name)
        .bind(current)
        .bind(hc)
        .bind(i64::try_from(i).unwrap())
        .execute(&app.db)
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn groups_default_to_the_current_softcore_league_and_owners_change_it() {
    let app = spawn().await;
    seed_leagues(&app).await;
    let alice = app.register("Alice", "alice@example.test").await;

    let dashboard = app.page("/dashboard", Some(&alice)).await;
    let select = between(&dashboard, r#"<select name="league""#, "</select>");
    assert!(
        select.contains(r#"<option value="Dawn" selected>"#),
        "{select}"
    );
    for offered in ["HC Dawn", "Standard", "Hardcore"] {
        assert!(
            select.contains(&format!(r#"value="{offered}""#)),
            "{offered}"
        );
    }
    assert!(!select.contains("Dusk"), "ended leagues aren't offered");

    let group = app.create_group(&alice, "Raid").await;
    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert!(page.contains(r#"title="Prices are from this league">Dawn<"#));

    // Picked at creation.
    let res = app
        .post(
            "/groups",
            Some(&alice),
            Via::Page,
            &[("name", "HC"), ("league", "HC Dawn")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let res = app
        .post(
            "/groups",
            Some(&alice),
            Via::Page,
            &[("name", "Old"), ("league", "Dusk")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(res.text().await.unwrap().contains("that league isn"));

    // Changed by the owner, not by members.
    let bob = app.register("Bob", "bob@example.test").await;
    let code = app.invite_code(&alice, &group).await;
    app.join(&bob, &code).await;
    let path = format!("/groups/{group}/league");
    let res = app
        .post(&path, Some(&bob), Via::Page, &[("league", "Standard")])
        .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let res = app
        .post(&path, Some(&alice), Via::Page, &[("league", "Dusk")])
        .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let res = app
        .post(&path, Some(&alice), Via::Page, &[("league", "Standard")])
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);

    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert!(page.contains(r#"title="Prices are from this league">Standard<"#));
    let activity = app
        .page(&format!("/groups/{group}/activity"), Some(&alice))
        .await;
    assert!(activity.contains("changed the league"));
    assert!(activity.contains("Dawn \u{2192} Standard"));
}

/// The first price shown: the text before the first currency icon.
fn price(html: &str) -> &str {
    let icon = html.find(r#" <img class="cur""#).expect("a price");
    let start = html[..icon].rfind('>').unwrap() + 1;
    &html[start..icon]
}

#[tokio::test]
async fn prices_follow_the_groups_league() {
    let app = spawn().await;
    seed_leagues(&app).await;
    app.seed_item(
        "divine",
        "Divine Orb",
        &[("Dawn", 400.0), ("Standard", 100.0)],
    )
    .await;
    let chaos = app
        .seed_item("chaos", "Chaos Orb", &[("Dawn", 20.0), ("Standard", 5.0)])
        .await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;

    let res = app
        .post(
            &format!("/groups/{group}/entries"),
            Some(&alice),
            Via::Fixi,
            &[("poe_item_id", chaos.as_str()), ("destination", "queue")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert_eq!(price(&page), "20");

    let res = app
        .post(
            &format!("/groups/{group}/league"),
            Some(&alice),
            Via::Page,
            &[("league", "Standard")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert_eq!(price(&page), "5");

    // Add-item search and price check price in the chosen league too.
    let search = app
        .page(&format!("/groups/{group}?q=chaos"), Some(&alice))
        .await;
    assert_eq!(price(between(&search, r#"id="add-results""#, "</ul>")), "5");
    let check = app.page("/items?q=chaos&league=Standard", None).await;
    assert!(check.contains(r#"<option value="Standard" selected>"#));
    let check = app.page("/items?q=chaos", None).await;
    assert!(
        check.contains(r#"<option value="Dawn" selected>"#),
        "default league"
    );
}

#[tokio::test]
async fn groups_from_before_leagues_get_the_default_league_once_known() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let chaos = app.seed_item("chaos", "Chaos Orb", &[("", 7.0)]).await;
    // As migration 007 leaves an existing database.
    sqlx::query("UPDATE groups SET league = ''")
        .execute(&app.db)
        .await
        .unwrap();

    let leagues = |db: sqlx::SqlitePool| {
        let chaos = chaos.clone();
        async move {
            let group: String = sqlx::query_scalar("SELECT league FROM groups")
                .fetch_one(&db)
                .await
                .unwrap();
            let price: (String, f64) = sqlx::query_as(
                "SELECT league, price_exalted FROM item_prices WHERE poe_item_id = ?",
            )
            .bind(&chaos)
            .fetch_one(&db)
            .await
            .unwrap();
            (group, price)
        }
    };

    // The price source is unreachable and there's no POE_LEAGUE: the default
    // isn't known, so nothing is guessed. The group shows as Standard.
    build_app(&config(), app.db.clone()).await.unwrap();
    assert_eq!(
        leagues(app.db.clone()).await,
        (String::new(), (String::new(), 7.0))
    );
    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert!(page.contains(r#"title="Prices are from this league">Standard<"#));

    // Once it's known, groups and prices get it.
    let mut known = config();
    known.pricing.league = Some(poe_queue_domain::league::League::new("Dawn").unwrap());
    build_app(&known, app.db.clone()).await.unwrap();
    assert_eq!(
        leagues(app.db.clone()).await,
        ("Dawn".into(), ("Dawn".into(), 7.0))
    );
    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert!(page.contains(r#"title="Prices are from this league">Dawn<"#));
}

#[tokio::test]
async fn price_check_in_another_league_fetches_its_prices_once() {
    use std::sync::{Arc, Mutex};

    use axum::Router;
    use axum::extract::{Path, State};
    use axum::routing::get;

    async fn items(
        State(reads): State<Arc<Mutex<Vec<String>>>>,
        Path(league): Path<String>,
    ) -> String {
        reads.lock().unwrap().push(league);
        r#"[{"ItemId":1,"CategoryApiId":"currency","Text":"Chaos Orb","ApiId":"chaos","CurrentPrice":7,"IconUrl":null}]"#.into()
    }
    let reads: Arc<Mutex<Vec<String>>> = Arc::default();
    let url = support::serve(
        Router::new()
            .route("/poe2/Leagues/{league}/Items", get(items))
            .with_state(reads.clone()),
    )
    .await;
    let app = support::spawn_with(|c| c.pricing.poe2scout_url = url).await;
    seed_leagues(&app).await;

    // Not a group's league and not the default, so the schedule never prices it.
    let check = app.page("/items?q=chaos&league=HC%20Dawn", None).await;
    assert_eq!(price(&check).trim(), "7");
    app.page("/items?q=chaos&league=HC%20Dawn", None).await;
    assert_eq!(
        *reads.lock().unwrap(),
        ["HC Dawn"],
        "fetched once, then fresh"
    );

    // The default league has no prices either, so it is filled the same way.
    app.page("/items?q=chaos", None).await;
    assert_eq!(*reads.lock().unwrap(), ["HC Dawn", "Dawn"]);
}
