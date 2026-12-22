//! End-to-end tests over HTTP: routes, sessions, access rules, security
//! middleware and error pages against a real server and SQLite database.

mod support;

use reqwest::StatusCode;
use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
use support::{PASSWORD, Via, between, content_type, location, session_cookie, spawn, spawn_with};

#[tokio::test]
async fn register_login_logout() {
    let app = spawn().await;

    let res = app.get("/dashboard", None).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), "/login");

    let alice = app.register("Alice", "alice@example.test").await;
    assert!(
        app.page("/dashboard", Some(&alice))
            .await
            .contains("Your Groups")
    );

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
    assert!(
        res.text()
            .await
            .unwrap()
            .contains("email already registered")
    );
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

    // The activity log loads after first paint: a fragment for fixi, a page
    // without JS, and only a placeholder on the group page.
    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert!(!page.contains("marked an item purchased"));
    assert!(page.contains(&format!(r#"fx-action="/groups/{group}/activity""#)));
    let activity = format!("/groups/{group}/activity");
    let fragment = app
        .get_with(&activity, Some(&alice), fixi_headers())
        .await
        .text()
        .await
        .unwrap();
    assert!(fragment.starts_with(r#"<div class="card" id="activity">"#));
    assert!(fragment.contains("marked an item purchased"));
    assert!(fragment.contains("promoted an item to the queue"));
    let page = app.page(&activity, Some(&alice)).await;
    assert!(page.contains("<html") && page.contains("marked an item purchased"));
}

/// The drag-and-drop move URL of the entry named `name` in a board.
fn move_url<'a>(board: &'a str, name: &str) -> &'a str {
    let at = board
        .find(&format!(">{name}<"))
        .expect("entry on the board");
    let start = board[..at].rfind(r#"data-move-url=""#).unwrap() + r#"data-move-url=""#.len();
    let end = start + board[start..].find('"').unwrap();
    &board[start..end]
}

/// Entry names in one list of a board, in order.
fn list_names(board: &str, list: &str) -> Vec<String> {
    let start = board
        .find(&format!(r#"id="{list}""#))
        .expect("list on the board");
    let rest = &board[start..];
    let end = rest.find("</ol>").or_else(|| rest.find("</ul>")).unwrap();
    rest[..end]
        .split(r#"class="entry-name" id=""#)
        .skip(1)
        .map(|s| {
            let s = &s[s.find("\">").unwrap() + 2..];
            s[..s.find('<').unwrap()].to_string()
        })
        .collect()
}

/// Drag-and-drop between lists: one endpoint, one audited change per move,
/// limited to the moves the buttons make.
#[tokio::test]
async fn entries_move_between_lists() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    app.add_entry(&alice, &group, "Alpha", false).await;
    app.add_entry(&alice, &group, "Beta", false).await;
    let board = app.add_entry(&alice, &group, "Spare", true).await;
    // Every list is a drop target for members, even an empty one.
    assert!(board.contains(r#"id="purchased-list" data-list="purchased" data-sortable"#));

    // Staging → queue at position 1 (index 0).
    let res = app
        .post(
            move_url(&board, "Spare"),
            Some(&alice),
            Via::Fixi,
            &[("to", "0"), ("status", "queued")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let board = res.text().await.unwrap();
    assert_eq!(list_names(&board, "queue-list"), ["Spare", "Alpha", "Beta"]);
    assert_eq!(
        list_names(&board, "staging-list"),
        [] as [std::string::String; 0]
    );

    // Queue → purchased without JS: a redirect to that section.
    let res = app
        .post(
            move_url(&board, "Alpha"),
            Some(&alice),
            Via::Page,
            &[("to", "0"), ("status", "purchased")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(location(&res), format!("/groups/{group}#purchased"));

    // Purchased → staging undoes the purchase.
    let board = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert_eq!(list_names(&board, "purchased-list"), ["Alpha"]);
    let res = app
        .post(
            move_url(&board, "Alpha"),
            Some(&alice),
            Via::Fixi,
            &[("to", "3"), ("status", "staged")],
        )
        .await;
    let board = res.text().await.unwrap();
    assert_eq!(list_names(&board, "staging-list"), ["Alpha"]);
    assert_eq!(list_names(&board, "queue-list"), ["Spare", "Beta"]);

    // Moves the buttons can't make are refused and change nothing.
    for status in ["purchased", "bogus"] {
        let res = app
            .post(
                move_url(&board, "Alpha"),
                Some(&alice),
                Via::Fixi,
                &[("status", status)],
            )
            .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{status}");
    }
    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert_eq!(list_names(&page, "staging-list"), ["Alpha"]);

    // Audited as the buttons are.
    let activity = app
        .get_with(
            &format!("/groups/{group}/activity"),
            Some(&alice),
            fixi_headers(),
        )
        .await
        .text()
        .await
        .unwrap();
    for action in [
        "promoted an item to the queue",
        "marked an item purchased",
        "moved an item back to staging",
    ] {
        assert!(activity.contains(action), "{action}");
    }
}

fn fixi_headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("fx-request", HeaderValue::from_static("true"));
    h
}

#[tokio::test]
async fn group_page_shows_recent_purchases_and_links_the_rest() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    for i in 1..=7 {
        let board = app
            .add_entry(&alice, &group, &format!("Item {i}"), false)
            .await;
        let purchase = between(&board, r#"formaction=""#, r#"/purchase""#).to_string();
        let res = app
            .post(
                &format!("{purchase}/purchase"),
                Some(&alice),
                Via::Fixi,
                &[],
            )
            .await;
        assert_eq!(res.status(), StatusCode::OK);
    }

    let page = app.page(&format!("/groups/{group}"), Some(&alice)).await;
    assert!(page.contains("Purchased (7)"));
    assert!(page.contains("Item 7") && page.contains("Item 3"));
    assert!(!page.contains("Item 2<") && !page.contains("Item 1<"));
    assert!(page.contains("Show all 7 purchased items"));

    let all = app
        .page(&format!("/groups/{group}/purchased"), Some(&alice))
        .await;
    for i in 1..=7 {
        assert!(all.contains(&format!("Item {i}<")), "item {i}");
    }

    // Same access rules as the group page.
    let bob = app.register("Bob", "bob@example.test").await;
    for path in ["purchased", "activity"] {
        let res = app
            .get(&format!("/groups/{group}/{path}"), Some(&bob))
            .await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
    }
}

#[tokio::test]
async fn edit_forms_load_on_demand() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let board = app.add_entry(&alice, &group, "Doom Visor", false).await;
    let entry = between(&board, r#"data-edit=""#, r#"""#).to_string();
    assert!(entry.ends_with("/edit"));
    assert!(!board.contains(r#"name="notes""#), "no inline edit form");

    let fragment = app
        .get_with(&entry, Some(&alice), fixi_headers())
        .await
        .text()
        .await
        .unwrap();
    assert!(fragment.starts_with("<form") && fragment.contains(r#"value="Doom Visor""#));
    let page = app.page(&entry, Some(&alice)).await;
    assert!(page.contains("<html") && page.contains("Edit Doom Visor"));

    let bob = app.register("Bob", "bob@example.test").await;
    let res = app.get(&entry, Some(&bob)).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let entry_id = entry.trim_end_matches("/edit").rsplit('/').next().unwrap();
    let missing = entry.replace(entry_id, "00000000-0000-0000-0000-000000000000");
    let res = app.get(&missing, Some(&alice)).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn purchased_entries_cannot_be_edited() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let board = app.add_entry(&alice, &group, "Doom Visor", false).await;
    let edit = between(&board, r#"data-edit=""#, r#"""#).to_string();
    app.purchase_first(&alice, &board).await;

    let res = app.get(&edit, Some(&alice)).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let res = app
        .post(
            &edit,
            Some(&alice),
            Via::Fixi,
            &[("custom_name", "Renamed")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let board = res.text().await.unwrap();
    assert!(board.contains("undo the purchase first"));
    assert!(board.contains("Doom Visor") && !board.contains("Renamed"));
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

    let board = app.add_entry(&alice, &group, "Alpha", false).await;
    let handle = r#"<span class="tile-icon drag-handle" aria-hidden="true"><svg class="item-icon""#;
    assert!(board.contains(handle), "members drag an entry by its icon");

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
    assert!(page.contains(r#"class="item-icon""#));
    assert!(page.contains(r#"class="tile-icon""#));
    assert!(!page.contains("tile-icon drag-handle") && !page.contains("data-move-url"));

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
    assert!(
        app.add_entry(&bob, &group, "Bob pick", false)
            .await
            .contains("Bob pick")
    );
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
    assert!(
        !app.page("/dashboard", Some(&alice))
            .await
            .contains("Forged")
    );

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
async fn registration_checks_the_email_and_counts_name_characters() {
    let app = spawn().await;
    let name = "神".repeat(32);
    let long = format!("{}@x", "a".repeat(1_000_000));
    let register = |email: &str| {
        let form = [
            ("display_name", name.clone()),
            ("email", email.to_string()),
            ("password", PASSWORD.to_string()),
        ];
        let app = &app;
        async move {
            let form = form.each_ref().map(|(k, v)| (*k, v.as_str()));
            app.post("/register", None, Via::Page, &form).await
        }
    };
    for email in [long.as_str(), "@@@", "a b\n@\0"] {
        let res = register(email).await;
        assert_eq!(res.status(), StatusCode::OK, "{} bytes", email.len());
        assert!(res.text().await.unwrap().contains("invalid email address"));
    }
    let res = register("a@example.test").await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
}

#[tokio::test(flavor = "multi_thread")]
async fn racing_registrations_create_one_account() {
    let app = spawn().await;
    let form = [
        ("display_name", "A"),
        ("email", "a@example.test"),
        ("password", PASSWORD),
    ];
    let post = || app.post("/register", None, Via::Page, &form);
    let (a, b, c, d) = tokio::join!(post(), post(), post(), post());
    let mut registered = 0;
    for res in [a, b, c, d] {
        if res.status() == StatusCode::SEE_OTHER {
            registered += 1;
            continue;
        }
        assert_eq!(res.status(), StatusCode::OK);
        let page = res.text().await.unwrap();
        assert!(page.contains("email already registered"));
    }
    assert_eq!(registered, 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn parallel_logins_share_one_allowance() {
    let app = std::sync::Arc::new(spawn().await);
    app.register("Alice", "alice@example.test").await;
    let tries: Vec<_> = (0..40)
        .map(|_| {
            let app = app.clone();
            tokio::spawn(async move {
                let wrong = [
                    ("email", "alice@example.test"),
                    ("password", "wrong-password"),
                ];
                app.post("/login", None, Via::Page, &wrong).await.status()
            })
        })
        .collect();
    let mut checked = 0;
    for t in tries {
        checked += usize::from(t.await.unwrap() != StatusCode::TOO_MANY_REQUESTS);
    }
    assert_eq!(checked, 10);
}

#[tokio::test]
async fn the_configured_register_limit_is_the_one_enforced() {
    let app = spawn_with(|c| c.limits.register_per_hour = 3).await;
    let form = [("display_name", ""), ("email", "x"), ("password", "x")];
    for _ in 0..3 {
        let res = app.post("/register", None, Via::Page, &form).await;
        assert_ne!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    }
    let res = app.post("/register", None, Via::Page, &form).await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn a_forged_forwarded_header_does_not_dodge_the_limit() {
    let app = spawn_with(|c| c.server.trusted_proxy_hops = 1).await;
    let form = [("display_name", ""), ("email", "x"), ("password", "x")];
    let mut last = StatusCode::OK;
    for i in 0..11 {
        let mut h = HeaderMap::new();
        h.append("x-forwarded-for", format!("6.6.6.{i}").parse().unwrap());
        // The line the proxy added.
        h.append("x-forwarded-for", "203.0.113.7".parse().unwrap());
        let res = app.post_with("/register", None, Via::Page, &form, h).await;
        last = res.status();
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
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
async fn names_without_visible_characters_are_refused() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let invisible = "\u{200b}\u{202e}";
    let res = app
        .post("/groups", Some(&alice), Via::Page, &[("name", invisible)])
        .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let group = app.create_group(&alice, "Raiders").await;
    let res = app
        .post(
            &format!("/groups/{group}/entries"),
            Some(&alice),
            Via::Page,
            &[("custom_name", invisible), ("destination", "queue")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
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
    // A lived-in group: 60 entries across the queue, staging and purchased,
    // with trade links and notes. Purchases past the most recent few and the
    // activity log are off the page.
    for i in 0..60 {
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
                    ("destination", if i % 3 == 0 { "staging" } else { "queue" }),
                ],
            )
            .await;
        assert_eq!(res.status(), StatusCode::OK);
        if i >= 40 && i % 3 != 0 {
            let board = res.text().await.unwrap();
            let end = board.rfind(r#"/purchase""#).unwrap();
            let start = board[..end].rfind('"').unwrap() + 1;
            let res = app
                .post(
                    &format!("{}/purchase", &board[start..end]),
                    Some(&alice),
                    Via::Fixi,
                    &[],
                )
                .await;
            assert_eq!(res.status(), StatusCode::OK);
        }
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
    assert!(
        app.page(&group_page, Some(&newbie))
            .await
            .contains("Newbie")
    );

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

#[tokio::test]
async fn invite_links_use_the_public_url_when_set() {
    let app =
        support::spawn_with(|c| c.server.public_url = Some("https://queue.example.com".into()))
            .await;
    let owner = app.register("Owner", "owner@example.test").await;
    let group = app.create_group(&owner, "Raiders").await;
    let code = app.invite_code(&owner, &group).await;
    let page = app.page(&format!("/groups/{group}"), Some(&owner)).await;
    assert!(page.contains(&format!(
        r#"value="https://queue.example.com/invite/{code}""#
    )));

    // Unset, the page carries the path and the browser adds its own address.
    let app = spawn().await;
    let owner = app.register("Owner", "owner@example.test").await;
    let group = app.create_group(&owner, "Raiders").await;
    let code = app.invite_code(&owner, &group).await;
    let page = app.page(&format!("/groups/{group}"), Some(&owner)).await;
    assert!(page.contains(&format!(r#"value="/invite/{code}""#)));
}

#[tokio::test]
async fn health_check_answers_without_a_session() {
    let app = spawn().await;
    let res = app.get("/healthz", None).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(res.headers().get("set-cookie").is_none());
    assert_eq!(res.text().await.unwrap(), "ok");
}
