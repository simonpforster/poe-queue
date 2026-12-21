//! Markup every page has to keep: scripts a strict CSP can allow, labelled
//! fields and announced errors.

mod support;

use reqwest::StatusCode;
use support::{spawn, Via};

/// The page's `<script>` tags that carry code, not a `src`.
fn inline_scripts(html: &str) -> Vec<&str> {
    html.split("<script")
        .skip(1)
        .map(|s| &s[..s.find("</script>").expect("a closed script")])
        .filter(|s| !s[..s.find('>').unwrap()].contains(" src="))
        .map(|s| &s[s.find('>').unwrap() + 1..])
        .collect()
}

/// Names of `on…="` event-handler attributes anywhere in the page.
fn event_handlers(html: &str) -> Vec<&str> {
    html.split_whitespace()
        .filter(|w| w.starts_with("on"))
        .filter_map(|w| w.split_once("=\"").map(|(name, _)| name))
        .collect()
}

#[tokio::test]
async fn pages_share_one_inline_script_and_have_no_inline_handlers() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    app.add_entry(&alice, &group, "Rare helmet", false).await;
    let code = app.invite_code(&alice, &group).await;

    let login = app.page("/login", None).await;
    let shared = inline_scripts(&login);
    assert_eq!(shared.len(), 1);
    for path in [
        "/register".to_string(),
        "/items".to_string(),
        "/dashboard".to_string(),
        format!("/groups/{group}"),
        format!("/groups/{group}/activity"),
        format!("/groups/{group}/purchased"),
        format!("/invite/{code}"),
    ] {
        // Members are redirected away from the invite page; visitors see it.
        let user = (path != "/register" && !path.starts_with("/invite/")).then_some(&alice);
        let html = app.page(&path, user).await;
        assert_eq!(inline_scripts(&html), shared, "{path}");
        assert_eq!(event_handlers(&html), Vec::<&str>::new(), "{path}");
    }
}

#[tokio::test]
async fn failed_logins_and_registrations_announce_the_error() {
    let app = spawn().await;
    app.register("Alice", "alice@example.test").await;
    let email = ("email", "alice@example.test");
    let password = ("password", "wrong-password");
    for (path, form) in [
        ("/login", vec![email, password]),
        ("/register", vec![email, password, ("display_name", "Al")]),
    ] {
        let res = app.post(path, None, Via::Page, &form).await;
        assert_ne!(res.status(), StatusCode::SEE_OTHER, "{path}");
        let html = res.text().await.unwrap();
        assert!(
            html.contains(r#"<p class="error" role="alert">"#),
            "{path}: {html}"
        );
    }
}
