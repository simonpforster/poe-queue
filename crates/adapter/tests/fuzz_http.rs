//! Black-box fuzzing of the HTTP surface: hostile form fields, paths, headers
//! and WebSocket frames. `FUZZ_ITERS=500` runs the random tests for longer,
//! `FUZZ_SEED` varies their input.

mod support;

use std::collections::BTreeSet;

use futures_util::SinkExt;
use reqwest::header::{HeaderMap, HeaderValue};
use reqwest::StatusCode;
use support::{location, next_html, session_cookie, spawn, spawn_with, TestApp, User, Via};
use tokio_tungstenite::tungstenite::Message;

/// A small deterministic generator (SplitMix64), so failures replay.
struct Rng(u64);

impl Rng {
    fn new(stream: u64) -> Self {
        let seed = std::env::var("FUZZ_SEED")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1u64);
        Self(seed.wrapping_mul(0x9E37_79B9).wrapping_add(stream))
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    fn text(&mut self) -> String {
        const PIECES: &[&str] = &[
            "<zq>",
            "\"zq=\"",
            "'zq='",
            "&lt;zq&gt;",
            "</script><zq>",
            "{{ zq }}",
            "\0",
            "\r\n",
            "\u{202e}",
            "\u{200b}",
            "İ",
            "神",
            "👩‍👩‍👧",
            "%00",
            "%",
            "_",
            "\\",
            "'; DROP TABLE users;--",
            "Spark 21/20",
            "Ring",
            " ",
            "-1",
            "99999999999999999999",
            "NaN",
            "javascript:alert(1)",
            "../",
            "a",
        ];
        match self.below(12) {
            0 => String::new(),
            1 => self
                .pick(&["a", "神", "\0", "<zq>"])
                .repeat(1 + self.below(3000)),
            _ => (0..1 + self.below(4)).map(|_| self.pick(PIECES)).collect(),
        }
    }

    fn link(&mut self) -> String {
        let scheme = self.pick(&[
            "https://",
            "http://",
            "HTTPS://",
            "javascript:",
            "data:text/html,",
            "//",
            "java\tscript:",
            "\u{1}javascript:",
        ]);
        let host = self.pick(&[
            "www.pathofexile.com/trade2/search/poe2/Standard/",
            "evil.test/\"zq=\"",
            "x/<zq>",
            "alert(1)//https://",
            "www.pathofexile.com/trade2/search/poe2/%3Czq%3E/",
        ]);
        format!(
            "{scheme}{host}{}",
            self.pick(&["abc", "H4sIAAAA", "'zq='", "神"])
        )
    }
}

fn iterations() -> usize {
    std::env::var("FUZZ_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(40)
}

/// No server error, no unescaped input, and only http(s) or local URLs.
async fn assert_clean(res: reqwest::Response, what: &str) -> String {
    let status = res.status();
    let html = res
        .headers()
        .get("content-type")
        .is_some_and(|v| v.to_str().unwrap().starts_with("text/html"));
    let body = res.text().await.unwrap();
    assert!(!status.is_server_error(), "{status} for {what}: {body}");
    if html {
        check_html(&body, what);
    }
    body
}

fn check_html(body: &str, what: &str) {
    for raw in ["<zq", "\"zq=", "'zq="] {
        assert!(!body.contains(raw), "{raw} unescaped for {what}");
    }
    for attr in ["href=\"", "src=\"", "action=\""] {
        for (i, _) in body.match_indices(attr) {
            let url = &body[i + attr.len()..];
            let url = url[..url.find('"').unwrap()].to_ascii_lowercase();
            assert!(
                ["/", "#", "http://", "https://"]
                    .iter()
                    .any(|p| url.starts_with(p)),
                "{attr}{url} for {what}"
            );
        }
    }
}

async fn entry_ids(app: &TestApp, group: &str) -> Vec<String> {
    sqlx::query_scalar("SELECT id FROM queue_items WHERE group_id = ?")
        .bind(group)
        .fetch_all(&app.db)
        .await
        .unwrap()
}

async fn seed_item(app: &TestApp, api_id: &str, name: &str, price: f64) {
    let id = uuid::Uuid::new_v4().to_string();
    let now = chrono::Utc::now().to_rfc3339();
    sqlx::query("INSERT INTO poe_items (id, api_id, name, category, icon_url, is_currency, cached_at) VALUES (?, ?, ?, 'currency', '', 1, ?)")
        .bind(&id).bind(api_id).bind(name).bind(&now)
        .execute(&app.db).await.unwrap();
    sqlx::query("INSERT INTO item_prices (poe_item_id, league, price_exalted, updated_at) VALUES (?, 'Standard', ?, ?)")
        .bind(&id).bind(price).bind(&now)
        .execute(&app.db).await.unwrap();
}

/// Queue positions are 0..n, and nothing else has one.
async fn assert_positions(app: &TestApp, group: &str) {
    let rows: Vec<(String, Option<i64>)> = sqlx::query_as(
        "SELECT status, position FROM queue_items WHERE group_id = ? ORDER BY position",
    )
    .bind(group)
    .fetch_all(&app.db)
    .await
    .unwrap();
    let queued: Vec<_> = rows
        .iter()
        .filter(|r| r.0 == "queued")
        .map(|r| r.1)
        .collect();
    let want: Vec<_> = (0..queued.len() as i64).map(Some).collect();
    assert_eq!(queued, want);
    assert!(rows.iter().all(|r| r.0 == "queued" || r.1.is_none()));
}

#[tokio::test]
async fn random_forms_never_break_a_page() {
    let app = spawn().await;
    let mut rng = Rng::new(1);
    let alice = app.register("<zq>\"zq=\"'zq='", "alice@example.test").await;
    let group = app.create_group(&alice, "<zq>\"zq=\"'zq='").await;
    seed_item(&app, "x", "<zq> \"zq=\" orb", 3.0).await;
    let mut ws = app.connect_ws(&group, Some(&alice), None).await.unwrap();
    for i in 0..iterations() {
        let ids = entry_ids(&app, &group).await;
        let entry = if ids.is_empty() || rng.below(10) == 0 {
            uuid::Uuid::new_v4().to_string()
        } else {
            ids[rng.below(ids.len())].clone()
        };
        let (a, b) = (rng.text(), rng.text());
        let (link, status) = (
            rng.link(),
            rng.pick(&["queued", "staged", "purchased", "", "x"]),
        );
        let to = rng.pick(&[
            "0",
            "1",
            "5",
            "-1",
            "",
            "18446744073709551615",
            "18446744073709551616",
            "x",
        ]);
        let base = format!("/groups/{group}");
        let (path, form): (String, Vec<(&str, &str)>) = match rng.below(9) {
            0..=2 => (
                format!("{base}/entries"),
                vec![
                    (
                        "custom_name",
                        if rng.below(3) == 0 { &a } else { "<zq> 21/20" },
                    ),
                    ("notes", &b),
                    ("trade_link", if rng.below(3) == 0 { &link } else { "" }),
                    ("destination", rng.pick(&["queue", "staging", "?"])),
                    (
                        "poe_item_id",
                        rng.pick(&["", "", "", "x", "00000000-0000-0000-0000-000000000000"]),
                    ),
                ],
            ),
            3 => (
                format!("{base}/entries/{entry}/edit"),
                vec![("custom_name", &a), ("trade_link", &link)],
            ),
            4 => (
                format!("{base}/entries/{entry}/move"),
                vec![("to", to), ("status", status)],
            ),
            5 => (
                format!(
                    "{base}/entries/{entry}/{}",
                    rng.pick(&["promote", "demote", "purchase", "remove", "%00"])
                ),
                vec![],
            ),
            6 => ("/groups/join".into(), vec![("invite_code", &a)]),
            7 => ("/groups".into(), vec![("name", &a), ("league", &b)]),
            _ => (
                format!("{base}/{}", rng.pick(&["visibility", "league"])),
                vec![("visibility", &a), ("league", &b)],
            ),
        };
        let via = if rng.below(2) == 0 {
            Via::Fixi
        } else {
            Via::Page
        };
        let what = format!(
            "#{i} POST {path} {:?}",
            form.iter()
                .map(|(k, v)| (k, v.chars().take(60).collect::<String>()))
                .collect::<Vec<_>>()
        );
        assert_clean(app.post(&path, Some(&alice), via, &form).await, &what).await;
        if i % 10 == 0 {
            for p in ["", "/activity", "/purchased"] {
                assert_clean(app.get(&format!("{base}{p}"), Some(&alice)).await, &what).await;
            }
            assert_clean(app.get("/dashboard", Some(&alice)).await, &what).await;
        }
    }
    check_html(&next_html(&mut ws).await, "live update");
    assert_positions(&app, &group).await;
}

#[tokio::test]
async fn odd_paths_queries_and_bodies_are_client_errors() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let mut rng = Rng::new(2);
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    for i in 0..iterations() * 2 {
        let t: String = rng
            .text()
            .bytes()
            .take(4000)
            .map(|b| format!("%{b:02X}"))
            .collect();
        let path = match rng.below(9) {
            0 => format!("/groups/{t}"),
            1 => format!("/invite/{t}"),
            2 => format!("/items?q={t}&league={t}"),
            3 => format!("/items?gem={t}"),
            4 => format!("/items/gem-craft?gem={t}&league={t}"),
            5 => format!("/groups/{group}?q={t}"),
            6 => format!("/login?next={t}"),
            7 => format!("/groups/{group}/entries/{t}/edit"),
            _ => format!("/static/{t}"),
        };
        assert_clean(
            app.get(&path, Some(&alice)).await,
            &format!("#{i} GET {path}"),
        )
        .await;

        let body: Vec<u8> = (0..rng.below(200)).map(|_| rng.next() as u8).collect();
        let to = rng.pick(&["/login", "/register", "/groups", "/groups/join", "/logout"]);
        let kind = rng.pick(&[
            "application/x-www-form-urlencoded",
            "application/json",
            "multipart/form-data",
        ]);
        let res = http
            .post(format!("{}{to}", app.base))
            .header("content-type", kind)
            .body(body)
            .send()
            .await
            .unwrap();
        assert_clean(res, &format!("#{i} POST {to} junk")).await;
    }
}

/// Everything that only members, or only the owner, may do.
#[tokio::test]
async fn outsiders_change_nothing_in_any_group() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let bob = app.register("Bob", "bob@example.test").await;
    let eve = app.register("Eve", "eve@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let code = app.invite_code(&alice, &group).await;
    app.join(&bob, &code).await;
    app.add_entry(&alice, &group, "Secret belt", false).await;
    let entry = entry_ids(&app, &group).await.remove(0);
    let own = app.create_group(&eve, "Eve's").await;
    let owner_id: String = sqlx::query_scalar(
        "SELECT user_id FROM group_members WHERE group_id = ? AND role = 'owner'",
    )
    .bind(&group)
    .fetch_one(&app.db)
    .await
    .unwrap();
    let state = || async {
        let groups: Vec<(String, String, String, String)> =
            sqlx::query_as("SELECT id, visibility, invite_code, league FROM groups ORDER BY id")
                .fetch_all(&app.db)
                .await
                .unwrap();
        let members: Vec<(String, String, String)> =
            sqlx::query_as("SELECT group_id, user_id, role FROM group_members ORDER BY 1, 2")
                .fetch_all(&app.db)
                .await
                .unwrap();
        let items: Vec<(String, String, Option<String>, String)> =
            sqlx::query_as("SELECT id, group_id, custom_name, status FROM queue_items ORDER BY id")
                .fetch_all(&app.db)
                .await
                .unwrap();
        (groups, members, items)
    };
    let owner_only = ["visibility", "league", "invite/regenerate", "delete"]
        .map(String::from)
        .into_iter()
        .chain([format!("members/{owner_id}/kick")]);
    let member = ["entries".to_string()].into_iter().chain(
        ["promote", "demote", "purchase", "remove", "move", "edit"]
            .map(|a| format!("entries/{entry}/{a}")),
    );
    let form = [
        ("visibility", "public"),
        ("league", "Hardcore"),
        ("custom_name", "pwned"),
        ("status", "staged"),
    ];

    for public in [false, true] {
        if public {
            app.post(
                &format!("/groups/{group}/visibility"),
                Some(&alice),
                Via::Page,
                &[("visibility", "public")],
            )
            .await;
        }
        let before = state().await;
        for action in owner_only.clone().chain(member.clone()) {
            for who in [None, Some(&eve)] {
                let res = app
                    .post(&format!("/groups/{group}/{action}"), who, Via::Fixi, &form)
                    .await;
                assert!(res.status().is_client_error(), "{action}: {}", res.status());
                assert!(public || !res.text().await.unwrap().contains("Secret belt"));
            }
        }
        for action in owner_only.clone() {
            let res = app
                .post(
                    &format!("/groups/{group}/{action}"),
                    Some(&bob),
                    Via::Fixi,
                    &form,
                )
                .await;
            assert!(
                res.status().is_client_error(),
                "member {action}: {}",
                res.status()
            );
        }
        // Another group's entry, addressed through a group Eve owns.
        for a in ["promote", "demote", "purchase", "remove", "move", "edit"] {
            let res = app
                .post(
                    &format!("/groups/{own}/entries/{entry}/{a}"),
                    Some(&eve),
                    Via::Fixi,
                    &form,
                )
                .await;
            assert!(
                res.status().is_client_error(),
                "cross-group {a}: {}",
                res.status()
            );
        }
        assert_eq!(
            app.get(&format!("/groups/{own}/entries/{entry}/edit"), Some(&eve))
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(state().await, before);
        if !public {
            for p in [
                "",
                "/activity",
                "/purchased",
                "/ws",
                &format!("/entries/{entry}/edit"),
            ] {
                for who in [None, Some(&eve)] {
                    let res = app.get(&format!("/groups/{group}{p}"), who).await;
                    assert!(
                        !res.status().is_success()
                            && !res.text().await.unwrap().contains("Secret belt"),
                        "{p}"
                    );
                }
            }
            assert!(app.connect_ws(&group, Some(&eve), None).await.is_err());
        }
    }
}

#[tokio::test]
async fn cross_site_posts_are_refused_however_they_are_spelled() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    for (k, v) in [
        ("origin", "null"),
        ("origin", ""),
        ("origin", "https://evil.test"),
        ("origin", "http://127.0.0.1"),
        ("origin", "http://127.0.0.1:1@evil.test"),
        ("sec-fetch-site", "cross-site"),
        ("sec-fetch-site", "same-site"),
        ("sec-fetch-site", ""),
        ("sec-fetch-site", "Same-Origin, x"),
    ] {
        let mut h = HeaderMap::new();
        h.insert(k, HeaderValue::from_str(v).unwrap());
        let res = app
            .post_with("/groups", Some(&alice), Via::Page, &[("name", "x")], h)
            .await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{k}: {v}");
    }
    for cookie in [
        "id=",
        "id=x",
        "id=AAAAAAAAAAAAAAAAAAAAAA",
        "id=\"; id=x",
        "id=../../etc",
    ] {
        let res = app
            .get(
                "/dashboard",
                Some(&User {
                    cookie: cookie.into(),
                }),
            )
            .await;
        assert_eq!(location(&res), "/login", "{cookie}");
    }
}

#[tokio::test]
async fn junk_socket_frames_are_ignored() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let mut ws = app.connect_ws(&group, Some(&alice), None).await.unwrap();
    next_html(&mut ws).await;
    let mut rng = Rng::new(3);
    for _ in 0..iterations() {
        let bytes: Vec<u8> = (0..rng.below(2000)).map(|_| rng.next() as u8).collect();
        let msg = match rng.below(3) {
            0 => Message::Text(rng.text().into()),
            1 => Message::Ping(bytes.into_iter().take(125).collect::<Vec<_>>().into()),
            _ => Message::Binary(bytes.into()),
        };
        ws.send(msg).await.unwrap();
    }
    app.add_entry(&alice, &group, "Still live", false).await;
    assert!(next_html(&mut ws).await.contains("Still live"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_queue_changes_keep_positions_contiguous() {
    let app = std::sync::Arc::new(spawn().await);
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    for i in 0..8 {
        app.add_entry(&alice, &group, &format!("e{i}"), false).await;
    }
    let ids = entry_ids(&app, &group).await;
    let tasks: Vec<_> = (0..iterations())
        .map(|i| {
            let (app, alice, group, id) = (
                app.clone(),
                alice.clone(),
                group.clone(),
                ids[i % ids.len()].clone(),
            );
            tokio::spawn(async move {
                let mut rng = Rng::new(100 + i as u64);
                let (to, status) = (
                    rng.pick(&["0", "3", "7", "99"]),
                    rng.pick(&["queued", "staged", "purchased"]),
                );
                let res = app
                    .post(
                        &format!("/groups/{group}/entries/{id}/move"),
                        Some(&alice),
                        Via::Fixi,
                        &[("to", to), ("status", status)],
                    )
                    .await;
                assert!(!res.status().is_server_error(), "{}", res.status());
            })
        })
        .collect();
    for t in tasks {
        t.await.unwrap();
    }
    assert_eq!(entry_ids(&app, &group).await.len(), 8);
    assert_positions(&app, &group).await;
}

// --- Findings: each fails until its fix lands. ---

#[tokio::test]
#[ignore = "finding F14: SQLite refuses LIKE patterns over 50,000 bytes, giving a 500"]
async fn long_searches_are_not_server_errors() {
    let app = spawn().await;
    seed_item(&app, "divine", "Divine Orb", 300.0).await; // LIKE only runs against rows
    let res = app
        .get(&format!("/items?q={}", "a".repeat(50_001)), None)
        .await;
    assert!(!res.status().is_server_error(), "{}", res.status());
}

#[tokio::test]
#[ignore = "finding F15: a NUL ends the LIKE pattern early, so it matches everything"]
async fn a_nul_in_a_search_does_not_match_everything() {
    let app = spawn().await;
    seed_item(&app, "divine", "Divine Orb", 300.0).await;
    let page = app.page("/items?q=%00zzz", None).await;
    assert!(!page.contains("Divine Orb"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "finding F1: concurrent joins overwrite each other's member list"]
async fn concurrent_joins_all_count() {
    let app = std::sync::Arc::new(spawn_with(|c| c.trusted_proxy_hops = 1).await);
    let owner = register_from(&app, 0).await;
    let group = app.create_group(&owner, "Raid").await;
    let code = app.invite_code(&owner, &group).await;
    let mut users = vec![];
    for i in 1..=8 {
        users.push(register_from(&app, i).await);
    }
    let joins: Vec<_> = users
        .into_iter()
        .map(|u| {
            let (app, code) = (app.clone(), code.clone());
            tokio::spawn(async move {
                app.post(
                    "/groups/join",
                    Some(&u),
                    Via::Page,
                    &[("invite_code", &code)],
                )
                .await
                .status()
            })
        })
        .collect();
    let mut joined = 1;
    for j in joins {
        joined += i64::from(j.await.unwrap() == StatusCode::SEE_OTHER);
    }
    let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM group_members WHERE group_id = ?")
        .bind(&group)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(stored, joined, "members told they joined");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "finding F1: a concurrent save brings back a kicked member"]
async fn a_kicked_member_stays_out() {
    let app = std::sync::Arc::new(spawn().await);
    let owner = app.register("Owner", "owner@example.test").await;
    let bob = app.register("Bob", "bob@example.test").await;
    let mut back = 0;
    for round in 0..20 {
        let group = app.create_group(&owner, "Raid").await;
        let code = app.invite_code(&owner, &group).await;
        app.join(&bob, &code).await;
        let bob_id: String = sqlx::query_scalar(
            "SELECT user_id FROM group_members WHERE group_id = ? AND role = 'member'",
        )
        .bind(&group)
        .fetch_one(&app.db)
        .await
        .unwrap();
        let kick = format!("/groups/{group}/members/{bob_id}/kick");
        let regen = format!("/groups/{group}/invite/regenerate");
        let (k, r) = tokio::join!(
            app.post(&kick, Some(&owner), Via::Page, &[]),
            app.post(&regen, Some(&owner), Via::Page, &[]),
        );
        assert!(
            k.status() == StatusCode::SEE_OTHER && r.status() == StatusCode::SEE_OTHER,
            "round {round}"
        );
        back += i32::from(
            app.get(&format!("/groups/{group}"), Some(&bob))
                .await
                .status()
                == StatusCode::OK,
        );
    }
    assert_eq!(
        back, 0,
        "rounds of 20 in which the kicked member still had access"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "finding F1: a concurrent save recreates a deleted group"]
async fn a_deleted_group_stays_deleted() {
    let app = std::sync::Arc::new(spawn().await);
    let owner = app.register("Owner", "owner@example.test").await;
    let mut back = 0;
    for _ in 0..20 {
        let group = app.create_group(&owner, "Raid").await;
        let (delete, regen) = (
            format!("/groups/{group}/delete"),
            format!("/groups/{group}/invite/regenerate"),
        );
        let (d, _) = tokio::join!(
            app.post(&delete, Some(&owner), Via::Page, &[]),
            app.post(&regen, Some(&owner), Via::Page, &[]),
        );
        assert_eq!(location(&d), "/dashboard");
        back += i32::from(
            app.get(&format!("/groups/{group}"), Some(&owner))
                .await
                .status()
                == StatusCode::OK,
        );
    }
    assert_eq!(back, 0, "rounds of 20 in which the deleted group came back");
}

/// Registers from an address of its own, past the per-address limit.
async fn register_from(app: &TestApp, i: usize) -> User {
    let mut h = HeaderMap::new();
    h.insert("x-forwarded-for", format!("10.0.0.{i}").parse().unwrap());
    let email = format!("user{i}@example.test");
    let form = [
        ("display_name", "User"),
        ("email", &email),
        ("password", support::PASSWORD),
    ];
    let res = app.post_with("/register", None, Via::Page, &form, h).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    User {
        cookie: session_cookie(&res),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "finding F4: the loser of a race for an email gets a 500"]
async fn racing_registrations_are_not_server_errors() {
    let app = std::sync::Arc::new(spawn().await);
    let form = [
        ("display_name", "A"),
        ("email", "a@example.test"),
        ("password", support::PASSWORD),
    ];
    let post = || app.post("/register", None, Via::Page, &form);
    let (a, b, c, d) = tokio::join!(post(), post(), post(), post());
    for r in [a, b, c, d] {
        assert!(!r.status().is_server_error(), "{}", r.status());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "finding F2: parallel logins are all checked before any is counted"]
async fn parallel_logins_respect_the_limit() {
    let app = std::sync::Arc::new(spawn().await);
    app.register("Alice", "alice@example.test").await;
    let tries: Vec<_> = (0..40)
        .map(|_| {
            let app = app.clone();
            tokio::spawn(async move {
                let form = [
                    ("email", "alice@example.test"),
                    ("password", "wrong-password"),
                ];
                app.post("/login", None, Via::Page, &form).await.status()
            })
        })
        .collect();
    let mut hashed = 0;
    for t in tries {
        hashed += i32::from(t.await.unwrap() != StatusCode::TOO_MANY_REQUESTS);
    }
    assert!(
        hashed <= 10,
        "{hashed} of 40 guesses were checked; the limit is 10"
    );
}

#[tokio::test]
#[ignore = "finding F3: unknown emails skip hashing, so timing reveals accounts"]
async fn login_time_does_not_reveal_accounts() {
    let app = spawn().await;
    app.register("Alice", "alice@example.test").await;
    let mut took = vec![];
    for email in ["alice@example.test", "nobody@example.test"] {
        let start = std::time::Instant::now();
        for _ in 0..3 {
            app.post(
                "/login",
                None,
                Via::Page,
                &[("email", email), ("password", "wrong-password")],
            )
            .await;
        }
        took.push(start.elapsed());
    }
    assert!(
        took[0] < took[1] * 3,
        "known {:?}, unknown {:?}",
        took[0],
        took[1]
    );
}

#[tokio::test]
#[ignore = "finding F5: only the first X-Forwarded-For header is read, which the client controls"]
async fn a_forged_forwarded_header_does_not_dodge_the_limit() {
    let app = spawn_with(|c| c.trusted_proxy_hops = 1).await;
    let mut statuses = BTreeSet::new();
    for i in 0..12 {
        let mut h = HeaderMap::new();
        h.append("x-forwarded-for", format!("6.6.6.{i}").parse().unwrap());
        h.append("x-forwarded-for", "203.0.113.7".parse().unwrap()); // added by the proxy
        let form = [("display_name", ""), ("email", "x"), ("password", "x")];
        statuses.insert(
            app.post_with("/register", None, Via::Page, &form, h)
                .await
                .status(),
        );
    }
    assert!(
        statuses.contains(&StatusCode::TOO_MANY_REQUESTS),
        "{statuses:?}"
    );
}

#[tokio::test]
#[ignore = "finding F7: display names are limited to 32 bytes, not characters"]
async fn display_names_may_have_32_characters_of_any_script() {
    let app = spawn().await;
    let form = [
        ("display_name", "神".repeat(11)),
        ("email", "a@example.test".into()),
        ("password", support::PASSWORD.into()),
    ];
    let form: Vec<(&str, &str)> = form.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let res = app.post("/register", None, Via::Page, &form).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
#[ignore = "finding F6: emails have no length limit and hardly any validation"]
async fn absurd_emails_are_refused() {
    let app = spawn().await;
    for email in [
        format!("{}@x", "a".repeat(1_000_000)),
        "@@@".into(),
        "a b\n@\0".into(),
    ] {
        let form = [
            ("display_name", "A"),
            ("email", email.as_str()),
            ("password", support::PASSWORD),
        ];
        let res = app.post("/register", None, Via::Page, &form).await;
        assert_ne!(res.status(), StatusCode::SEE_OTHER, "{} bytes", email.len());
    }
}

#[tokio::test]
#[ignore = "finding F20: names of only invisible characters are accepted"]
async fn invisible_group_names_are_refused() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let res = app
        .post(
            "/groups",
            Some(&alice),
            Via::Page,
            &[("name", "\u{200b}\u{202e}")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
#[ignore = "finding F19: sockets accept 12 MB messages, though clients never send any"]
async fn huge_socket_messages_close_the_socket() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    app.post(
        &format!("/groups/{group}/visibility"),
        Some(&alice),
        Via::Page,
        &[("visibility", "public")],
    )
    .await;
    let mut ws = app.connect_ws(&group, None, None).await.unwrap();
    next_html(&mut ws).await;
    let huge = vec![0u8; 12 << 20];
    let sent = ws.send(Message::Binary(huge.into())).await;
    app.add_entry(&alice, &group, "x", false).await;
    let still = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        futures_util::StreamExt::next(&mut ws),
    )
    .await;
    assert!(
        sent.is_err() || !matches!(still, Ok(Some(Ok(Message::Text(_))))),
        "anonymous 12 MB frame accepted"
    );
}

#[tokio::test]
#[ignore = "finding F17: tiny prices show as 0 and huge ones as inf"]
async fn extreme_prices_are_shown_sensibly() {
    let app = spawn().await;
    seed_item(&app, "tiny", "Tiny Shard", 0.004).await;
    let page = app.page("/items?q=Tiny", None).await;
    assert!(
        !page.contains("price\" title=\"0.00 exalted\""),
        "0.004 shown as 0"
    );
    seed_item(&app, "divine", "Divine Orb", 5e-324).await;
    let page = app.page("/items?q=Tiny", None).await;
    assert!(!page.contains(">inf "), "{page}");
}

#[tokio::test]
#[ignore = "finding F18: purchased entries can still be edited; they should be refused"]
async fn purchased_entries_cannot_be_edited() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let board = app.add_entry(&alice, &group, "Belt", false).await;
    app.purchase_first(&alice, &board).await;
    let entry = entry_ids(&app, &group).await.remove(0);
    let url = format!("/groups/{group}/entries/{entry}/edit");
    let form = [("custom_name", "Renamed")];
    for via in [Via::Page, Via::Fixi] {
        let res = app.post(&url, Some(&alice), via, &form).await;
        assert_eq!(res.status(), StatusCode::CONFLICT);
    }
    let res = app.get(&url, Some(&alice)).await;
    assert_eq!(res.status(), StatusCode::CONFLICT);
    let name: String = sqlx::query_scalar("SELECT custom_name FROM queue_items WHERE id = ?")
        .bind(&entry)
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(name, "Belt");
}
