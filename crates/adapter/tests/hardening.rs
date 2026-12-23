//! Session storage, response headers, static file caching and indexes.

mod support;

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use reqwest::StatusCode;
use reqwest::header::{CACHE_CONTROL, HeaderMap};
use sha2::{Digest, Sha256};
use support::{PASSWORD, TestApp, Via, between, content_type, spawn};
use tokio::sync::watch;
use tower_sessions_sqlx_store::SqliteStore;

use poe_queue_adapter::inbound::http::assets;
use poe_queue_adapter::inbound::jobs::spawn_session_cleanup;

async fn session_count(app: &TestApp) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM tower_sessions")
        .fetch_one(&app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn expired_sessions_are_deleted_until_shutdown() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    app.register("Bob", "bob@example.test").await;
    // The other session's expiry stays as the store wrote it, so this also
    // checks that SQLite can read the store's date format.
    sqlx::query(
        "UPDATE tower_sessions SET expiry_date = '2020-01-01T00:00:00Z'
         WHERE id = (SELECT id FROM tower_sessions WHERE id <> ?)",
    )
    .bind(alice.cookie.strip_prefix("id=").unwrap())
    .execute(&app.db)
    .await
    .unwrap();
    assert_eq!(session_count(&app).await, 2);

    let (stop, stopped) = watch::channel(false);
    let job = spawn_session_cleanup(
        SqliteStore::new(app.db.clone()),
        Duration::from_millis(20),
        stopped,
    );
    tokio::time::timeout(Duration::from_secs(5), async {
        while session_count(&app).await != 1 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("expired session still there");
    app.page("/dashboard", Some(&alice)).await;

    stop.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(5), job)
        .await
        .expect("cleanup still running after shutdown")
        .unwrap();
}

fn assert_security_headers(headers: &HeaderMap, what: &str) {
    let get = |name: &str| {
        headers
            .get(name)
            .unwrap_or_else(|| panic!("{what}: no {name}"))
            .to_str()
            .unwrap()
    };
    assert_eq!(get("x-content-type-options"), "nosniff", "{what}");
    assert_eq!(get("x-frame-options"), "DENY", "{what}");
    assert!(get("permissions-policy").contains("camera=()"), "{what}");
    assert_eq!(
        get("referrer-policy"),
        "strict-origin-when-cross-origin",
        "{what}"
    );
    let csp = get("content-security-policy");
    for directive in [
        "default-src 'self'",
        "img-src 'self' https://web.poecdn.com",
        "connect-src 'self'",
        "object-src 'none'",
        "frame-ancestors 'none'",
    ] {
        assert!(csp.split("; ").any(|d| d == directive), "{what}: {csp}");
    }
}

#[tokio::test]
async fn every_response_has_security_headers() {
    let app = spawn().await;
    for (path, status) in [
        ("/login", StatusCode::OK),
        ("/dashboard", StatusCode::SEE_OTHER),
        ("/nowhere", StatusCode::NOT_FOUND),
        ("/static/app.js", StatusCode::OK),
        ("/static/app.css", StatusCode::OK),
    ] {
        let res = app.get(path, None).await;
        assert_eq!(res.status(), status, "{path}");
        assert_security_headers(res.headers(), path);
    }
}

#[tokio::test]
async fn hsts_is_sent_only_when_cookies_are_secure() {
    let plain = spawn().await;
    let res = plain.get("/login", None).await;
    assert!(!res.headers().contains_key("strict-transport-security"));

    let secure = support::spawn_with(|c| c.session.cookie_secure = true).await;
    let res = secure.get("/login", None).await;
    assert_eq!(
        res.headers()["strict-transport-security"],
        "max-age=31536000; includeSubDomains"
    );
}

#[tokio::test]
async fn policy_allows_the_inline_scripts() {
    let app = spawn().await;
    let res = app.get("/login", None).await;
    let csp = res.headers()["content-security-policy"]
        .to_str()
        .unwrap()
        .to_string();
    let allowed = between(&csp, "script-src ", ";");
    let page = res.text().await.unwrap();
    for script in page.split("<script").skip(1) {
        let body = between(script, ">", "</script>");
        let hash = format!("'sha256-{}'", STANDARD.encode(Sha256::digest(body)));
        assert!(
            allowed.contains("'unsafe-inline'") || allowed.contains(&hash),
            "script-src {allowed} doesn't allow {hash}"
        );
    }
}

#[tokio::test]
async fn versioned_static_files_are_cached_for_good() {
    let app = spawn().await;
    for name in [
        "app.js",
        "app.css",
        "ws.js",
        "fixi.js",
        "dragula.min.js",
        "item-icons.svg",
    ] {
        let url = assets::url(name);
        let res = app.get(url, None).await;
        assert_eq!(res.status(), StatusCode::OK, "{url}");
        assert_eq!(
            res.headers()[CACHE_CONTROL],
            "public, max-age=31536000, immutable",
            "{url}"
        );
        let extension = std::path::Path::new(&name)
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let expected = match extension.as_str() {
            "svg" => "image/svg+xml",
            "css" => "text/css",
            _ => "text/javascript",
        };
        assert!(content_type(&res).starts_with(expected), "{url}");
    }
    for url in ["/static/app.js", "/static/app.js?v=old"] {
        let res = app.get(url, None).await;
        assert_eq!(res.status(), StatusCode::OK, "{url}");
        assert_eq!(res.headers()[CACHE_CONTROL], "no-cache", "{url}");
    }
    let res = app.get("/static/missing.js", None).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn login_fails_when_the_session_cannot_be_stored() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    // Deleting the old session is the write whose error used to be ignored.
    sqlx::query(
        "CREATE TRIGGER broken BEFORE DELETE ON tower_sessions
         BEGIN SELECT RAISE(ABORT, 'broken'); END",
    )
    .execute(&app.db)
    .await
    .unwrap();
    let res = app
        .post(
            "/login",
            Some(&alice),
            Via::Page,
            &[("email", "alice@example.test"), ("password", PASSWORD)],
        )
        .await;
    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert!(
        res.text()
            .await
            .unwrap()
            .contains("Please try logging in again")
    );
}

#[tokio::test]
async fn lookups_use_one_index_each() {
    let app = spawn().await;
    let plan = |sql: &'static str| {
        let db = app.db.clone();
        async move {
            let row: (i64, i64, i64, String) = sqlx::query_as(sql).fetch_one(&db).await.unwrap();
            row.3
        }
    };
    let email =
        plan("EXPLAIN QUERY PLAN SELECT id FROM users WHERE email = 'a' COLLATE NOCASE").await;
    assert!(email.contains("idx_users_email_nocase"), "{email}");
    for sql in [
        "EXPLAIN QUERY PLAN SELECT name FROM groups WHERE invite_code = 'a'",
        "EXPLAIN QUERY PLAN SELECT name FROM poe_items WHERE api_id = 'a'",
    ] {
        let plan = plan(sql).await;
        assert!(plan.contains("sqlite_autoindex"), "{plan}");
    }
}
