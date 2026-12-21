//! End-to-end tests over HTTP: routes, sessions, access rules, security
//! middleware and error pages against a real server and SQLite database.

mod support;

use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
use reqwest::StatusCode;
use support::{between, content_type, location, session_cookie, spawn, Via, PASSWORD};

#[tokio::test]
async fn register_login_logout() {
    let app = spawn().await;

    let res = app.get("/dashboard", None).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), "/login");

    let alice = app.register("Alice", "alice@example.test").await;
    assert!(app
        .page("/dashboard", Some(&alice))
        .await
        .contains("Your Groups"));

    let res = app.post("/logout", Some(&alice), Via::Page, &[]).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let res = app.get("/dashboard", Some(&alice)).await;
    assert_eq!(location(&res), "/login", "session ends at logout");

    let res = app
        .post(
            "/login",
            None,
            Via::Page,
            &[
                ("email", "alice@example.test"),
                ("password", "wrong-password"),
            ],
        )
        .await;
    assert!(res.text().await.unwrap().contains("invalid credentials"));

    let res = app
        .post(
            "/login",
            None,
            Via::Page,
            &[("email", "ALICE@example.test"), ("password", PASSWORD)],
        )
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), "/dashboard");
    let alice = support::User {
        cookie: session_cookie(&res),
    };
    assert!(app.page("/dashboard", Some(&alice)).await.contains("Alice"));

    // The same address in another case is the same account.
    let res = app
        .post(
            "/register",
            None,
            Via::Page,
            &[
                ("display_name", "Alice 2"),
                ("email", " Alice@Example.test "),
                ("password", PASSWORD),
            ],
        )
        .await;
    assert!(res
        .text()
        .await
        .unwrap()
        .contains("email already registered"));
}

#[tokio::test]
async fn queue_lifecycle_through_forms_and_fixi() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let entries = format!("/groups/{group}/entries");

    // Without JS: a redirect back to the right section of the page.
    let res = app
        .post(
            &entries,
            Some(&alice),
            Via::Page,
            &[("custom_name", "Doom Visor"), ("destination", "queue")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), format!("/groups/{group}#queue"));

    // With fixi: the board fragment, not a page.
    let board = app.add_entry(&alice, &group, "Mirror Shard", true).await;
    assert!(!board.contains("<html"));
    assert!(board.contains("Queue (1)") && board.contains("Staging (1)"));

    // Promote the staged entry, then buy the first queued one.
    let promote = between(&board, r#"action=""#, r#"/promote""#);
    let promote = &promote[promote.rfind("/groups/").unwrap()..];
    let board = app
        .post(&format!("{promote}/promote"), Some(&alice), Via::Fixi, &[])
        .await
        .text()
        .await
        .unwrap();
    assert!(board.contains("Queue (2)") && board.contains("Staging (0)"));

    let purchase = between(&board, r#"<form method="post" action=""#, r#"/purchase""#);
    let purchase = &purchase[purchase.rfind("/groups/").unwrap()..];
    let board = app
        .post(
            &format!("{purchase}/purchase"),
            Some(&alice),
            Via::Fixi,
            &[],
        )
        .await
        .text()
        .await
        .unwrap();
    assert!(board.contains("Queue (1)") && board.contains("Purchased (1)"));

    // A rejected change comes back as the board with the error, not an error page.
    let res = app
        .post(
            &entries,
            Some(&alice),
            Via::Fixi,
            &[("destination", "queue")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let board = res.text().await.unwrap();
    assert!(board.contains(r#"role="alert""#) && board.contains("Queue (1)"));

    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert!(page.contains("marked an item purchased"));
    assert!(page.contains("promoted an item to the queue"));
}

#[tokio::test]
async fn private_groups_are_hidden_and_public_ones_read_only() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let bob = app.register("Bob", "bob@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let path = format!("/groups/{group}");

    for user in [Some(&bob), None] {
        let res = app.get(&path, user).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert!(res.text().await.unwrap().contains("Page not found"));
    }

    app.post(
        &format!("{path}/visibility"),
        Some(&alice),
        Via::Page,
        &[("visibility", "public")],
    )
    .await;
    let page = app.page(&path, None).await;
    assert!(page.contains("read-only"));
    assert!(!page.contains("Invite code"), "invite code stays private");

    let res = app
        .post(
            &format!("{path}/entries"),
            Some(&bob),
            Via::Page,
            &[("custom_name", "X")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);

    let code = app.invite_code(&alice, &group).await;
    app.join(&bob, &code).await;
    assert!(app
        .add_entry(&bob, &group, "Bob pick", false)
        .await
        .contains("Bob pick"));
}

#[tokio::test]
async fn cross_site_posts_are_refused() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;

    let mut cross_site = HeaderMap::new();
    cross_site.insert("sec-fetch-site", HeaderValue::from_static("cross-site"));
    let mut old_browser = HeaderMap::new();
    old_browser.insert("origin", HeaderValue::from_static("https://evil.example"));
    for headers in [cross_site, old_browser] {
        let res = app
            .post_with(
                "/groups",
                Some(&alice),
                Via::Page,
                &[("name", "Forged")],
                headers,
            )
            .await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }
    assert!(!app
        .page("/dashboard", Some(&alice))
        .await
        .contains("Forged"));

    let mut same_origin = HeaderMap::new();
    same_origin.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
    let res = app
        .post_with(
            "/groups",
            Some(&alice),
            Via::Page,
            &[("name", "Real")],
            same_origin,
        )
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn repeated_failed_logins_are_rate_limited() {
    let app = spawn().await;
    app.register("Alice", "alice@example.test").await;
    let wrong = [
        ("email", "alice@example.test"),
        ("password", "wrong-password"),
    ];

    for _ in 0..10 {
        let res = app.post("/login", None, Via::Page, &wrong).await;
        assert_eq!(res.status(), StatusCode::OK);
    }
    let right = [("email", "alice@example.test"), ("password", PASSWORD)];
    let res = app.post("/login", None, Via::Page, &right).await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(res.headers().contains_key(RETRY_AFTER));
    assert!(res.text().await.unwrap().contains("Too many attempts"));
}

#[tokio::test]
async fn auth_pages_hide_internal_errors() {
    let app = spawn().await;
    app.register("Alice", "alice@example.test").await;
    // Break storage the way a missing migration would.
    sqlx::query("DROP TABLE users")
        .execute(&app.db)
        .await
        .unwrap();

    let attempts: [(&str, &[(&str, &str)]); 2] = [
        (
            "/register",
            &[
                ("display_name", "Bob"),
                ("email", "bob@example.test"),
                ("password", PASSWORD),
            ],
        ),
        (
            "/login",
            &[("email", "alice@example.test"), ("password", PASSWORD)],
        ),
    ];
    for (path, form) in attempts {
        let res = app.post(path, None, Via::Page, form).await;
        assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR, "{path}");
        let body = res.text().await.unwrap();
        assert!(body.contains("Something went wrong"), "{path}: {body}");
        for leak in ["no such table", "database", "internal error"] {
            assert!(!body.contains(leak), "{path} leaks {leak:?}");
        }
    }
}

#[tokio::test]
async fn errors_are_pages_for_browsers_and_text_for_fixi() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;

    let res = app.get("/no/such/page", None).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(content_type(&res).starts_with("text/html"));
    assert!(res.text().await.unwrap().contains("Page not found"));

    let missing = "/groups/00000000-0000-0000-0000-000000000000/entries";
    let res = app
        .post(missing, Some(&alice), Via::Fixi, &[("custom_name", "X")])
        .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(content_type(&res).starts_with("text/plain"));
    assert_eq!(res.text().await.unwrap(), "group not found");
}

/// ADR 0004: the group page fits the first TCP round trip (14 KB compressed)
/// with a realistic queue.
#[tokio::test]
async fn group_page_fits_the_14kb_budget() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    for i in 0..30 {
        let name = format!("Rare helmet number {i}");
        let link = format!("https://www.pathofexile.com/trade2/search/poe2/Standard/abc{i}");
        let notes = format!("Needs life and resistances, budget {i} div");
        let res = app
            .post(
                &format!("/groups/{group}/entries"),
                Some(&alice),
                Via::Fixi,
                &[
                    ("custom_name", name.as_str()),
                    ("trade_link", link.as_str()),
                    ("notes", notes.as_str()),
                    ("destination", if i % 5 == 0 { "staging" } else { "queue" }),
                ],
            )
            .await;
        assert_eq!(res.status(), StatusCode::OK);
    }

    let mut gzip = HeaderMap::new();
    gzip.insert("accept-encoding", HeaderValue::from_static("gzip"));
    let res = app
        .get_with(&format!("/groups/{group}"), Some(&alice), gzip)
        .await;
    assert_eq!(res.headers()["content-encoding"], "gzip");
    let size = res.bytes().await.unwrap().len();
    assert!(size < 14 * 1024, "group page is {size} bytes gzipped");
}

#[tokio::test]
async fn invite_links_bring_new_users_into_the_group() {
    let app = spawn().await;
    let owner = app.register("Owner", "owner@example.test").await;
    let group = app.create_group(&owner, "Raiders").await;
    let code = app.invite_code(&owner, &group).await;
    let invite = format!("/invite/{code}");
    let group_page = format!("/groups/{group}");
    assert!(app.page(&group_page, Some(&owner)).await.contains(&invite));

    // Anonymous: see the group, then log in or register and come back.
    let page = app.page(&invite, None).await;
    assert!(page.contains("Raiders"));
    assert!(page.contains(&format!("/register?next={invite}")));
    assert!(page.contains(&format!("/login?next={invite}")));
    let page = app.page(&format!("/register?next={invite}"), None).await;
    assert!(page.contains(&format!(r#"name="next" value="{invite}""#)));

    let res = app
        .post(
            "/register",
            None,
            Via::Page,
            &[
                ("display_name", "Newbie"),
                ("email", "new@example.test"),
                ("password", PASSWORD),
                ("next", &invite),
            ],
        )
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), invite, "register returns to the invite");
    let newbie = support::User {
        cookie: session_cookie(&res),
    };

    // Signed in: asked to join, joining lands on the group.
    let page = app.page(&invite, Some(&newbie)).await;
    assert!(page.contains("Join group"));
    let res = app.post(&invite, Some(&newbie), Via::Page, &[]).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), group_page);
    assert!(app
        .page(&group_page, Some(&newbie))
        .await
        .contains("Newbie"));

    // Members following the link again go straight to the group.
    let res = app.get(&invite, Some(&newbie)).await;
    assert_eq!(location(&res), group_page);
    let res = app.post(&invite, Some(&newbie), Via::Page, &[]).await;
    assert_eq!(location(&res), group_page);

    // Logging in also returns to the invite.
    let res = app
        .post(
            "/login",
            None,
            Via::Page,
            &[
                ("email", "owner@example.test"),
                ("password", PASSWORD),
                ("next", &invite),
            ],
        )
        .await;
    assert_eq!(location(&res), invite);

    // Only invite paths are followed after login.
    let res = app
        .post(
            "/login",
            None,
            Via::Page,
            &[
                ("email", "owner@example.test"),
                ("password", PASSWORD),
                ("next", "https://evil.example/invite/x"),
            ],
        )
        .await;
    assert_eq!(location(&res), "/dashboard");

    // Unknown or replaced codes.
    let res = app.get("/invite/nope1234", None).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert!(res.text().await.unwrap().contains("Invite not found"));
    let res = app
        .post("/invite/nope1234", Some(&newbie), Via::Page, &[])
        .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // Joining needs an account.
    let res = app.post(&invite, None, Via::Page, &[]).await;
    assert_eq!(location(&res), "/login");
}
