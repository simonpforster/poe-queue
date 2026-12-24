//! The stream overlay's settings form and its one-time link (ADR 0021).

mod support;

use poe_queue_domain::group::overlay::OverlayTokenHash;
use reqwest::StatusCode;
use support::{TestApp, User, Via, between, location, spawn};

/// The link in the answer to a create or regenerate request, as its token.
fn token_in(page: &str) -> String {
    let link = between(page, r#"id="overlay-link" readonly value=""#, "\"");
    link.rsplit('/').next().unwrap().to_string()
}

/// Whether a token is the one stored for a group.
async fn is_live(app: &TestApp, token: &str) -> bool {
    let hash = OverlayTokenHash::of(token);
    sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM groups WHERE overlay_token_hash = ?")
        .bind(hash.as_str())
        .fetch_one(&app.db)
        .await
        .unwrap()
        == 1
}

async fn setup() -> (TestApp, User, User, String) {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let bob = app.register("Bob", "bob@example.test").await;
    let group = app.create_group(&alice, "Raiders").await;
    let code = app.invite_code(&alice, &group).await;
    app.join(&bob, &code).await;
    (app, alice, bob, group)
}

#[tokio::test]
async fn only_the_owner_sees_and_uses_the_overlay_settings() {
    let (app, alice, bob, group) = setup().await;
    let path = format!("/groups/{group}");
    let settings = format!("{path}/overlay/settings");

    assert!(
        app.page(&path, Some(&alice))
            .await
            .contains("Stream overlay")
    );
    assert!(!app.page(&path, Some(&bob)).await.contains("Stream overlay"));
    assert_eq!(app.get(&path, None).await.status(), StatusCode::NOT_FOUND);
    let overlay = format!("{path}/overlay");
    let res = app.get(&overlay, Some(&bob)).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_ne!(app.get(&overlay, None).await.status(), StatusCode::OK);

    let form = [("depth", "5"), ("layout", "vertical")];
    for action in ["enable", "regenerate", "disable", "settings"] {
        let url = format!("{path}/overlay/{action}");
        let res = app.post(&url, Some(&bob), Via::Page, &form).await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "member: {action}");
        let res = app.post(&url, None, Via::Page, &form).await;
        assert!(
            res.status() == StatusCode::SEE_OTHER || res.status() == StatusCode::UNAUTHORIZED,
            "anonymous {action}: {}",
            res.status()
        );
    }

    let res = app.post(&settings, Some(&alice), Via::Page, &form).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let page = app.page(&format!("{path}/overlay"), Some(&alice)).await;
    assert!(page.contains(r#"name="depth" min="1" max="10" value="5""#));
    assert!(page.contains(r#"<option value="vertical" selected>"#));
    assert!(
        !page.contains(" checked>"),
        "an unticked box turns prices off"
    );

    for bad in ["0", "11", "abc", ""] {
        let res = app
            .post(
                &settings,
                Some(&alice),
                Via::Page,
                &[("depth", bad), ("layout", "horizontal")],
            )
            .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "depth {bad:?}");
    }
    let res = app
        .post(
            &settings,
            Some(&alice),
            Via::Page,
            &[("depth", "3"), ("layout", "diagonal")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_link_is_shown_once_and_only_its_hash_is_stored() {
    let (app, alice, _bob, group) = setup().await;
    let path = format!("/groups/{group}");
    let overlay = |action: &str| format!("{path}/overlay/{action}");

    let res = app
        .post(&overlay("enable"), Some(&alice), Via::Page, &[])
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["cache-control"], "no-store");
    let page = res.text().await.unwrap();
    let first = token_in(&page);
    assert!(first.len() >= 43);
    assert!(page.contains("/overlay/") && page.contains("shown only this once"));

    let again = app.page(&format!("{path}/overlay"), Some(&alice)).await;
    assert!(!again.contains(&first), "the link can't be shown again");
    assert!(again.contains("Regenerate link"));

    let stored: (Option<String>,) = sqlx::query_as("SELECT overlay_token_hash FROM groups")
        .fetch_one(&app.db)
        .await
        .unwrap();
    let hash = stored.0.unwrap();
    assert_ne!(hash, first);
    assert_eq!(hash.len(), 64);

    let res = app
        .post(&overlay("enable"), Some(&alice), Via::Page, &[])
        .await;
    assert_eq!(
        res.status(),
        StatusCode::CONFLICT,
        "enabling twice keeps the link in use"
    );

    let res = app
        .post(&overlay("regenerate"), Some(&alice), Via::Page, &[])
        .await;
    let second = token_in(&res.text().await.unwrap());
    assert_ne!(first, second);
    assert!(!is_live(&app, &first).await);
    assert!(is_live(&app, &second).await);

    let res = app
        .post(&overlay("disable"), Some(&alice), Via::Page, &[])
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), format!("{path}/overlay"));
    assert!(!is_live(&app, &second).await);
    let page = app.page(&format!("{path}/overlay"), Some(&alice)).await;
    assert!(page.contains("Create overlay link"));
    let activity = app.page(&format!("{path}/activity"), Some(&alice)).await;
    assert!(activity.contains("turned off the stream overlay"));
}

#[tokio::test]
async fn out_of_range_stored_settings_do_not_stop_the_group_loading() {
    let (app, alice, _bob, group) = setup().await;
    sqlx::query("UPDATE groups SET overlay_depth = 99, overlay_layout = 'diagonal'")
        .execute(&app.db)
        .await
        .unwrap();
    let page = app
        .page(&format!("/groups/{group}/overlay"), Some(&alice))
        .await;
    assert!(page.contains(r#"name="depth" min="1" max="10" value="10""#));
    assert!(page.contains(r#"<option value="horizontal" selected>"#));
}
