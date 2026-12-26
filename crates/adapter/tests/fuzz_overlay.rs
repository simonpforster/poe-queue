//! The stream overlay and the owner-only settings around it (ADR 0021):
//! garbage and decorated tokens, who may touch the settings, whether the link
//! leaks into other pages, and hostile data in the tiles. `FUZZ_ITERS=500`
//! runs the random tests for longer, `FUZZ_SEED` varies them.

mod support;

use std::collections::HashMap;

use reqwest::StatusCode;
use support::fuzz::{Rng, check_html, iterations};
use support::{TestApp, User, Via, between, spawn};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// What `raw_get` read back.
struct Raw {
    status: u16,
    headers: HashMap<String, String>,
    body: String,
}

/// A request line sent as written: an HTTP client would tidy it first.
async fn raw_get(app: &TestApp, target: &str) -> Raw {
    let host = app.base.trim_start_matches("http://");
    let mut stream = TcpStream::connect(host).await.unwrap();
    let request = format!("GET {target} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        stream.read_to_end(&mut bytes),
    )
    .await
    .unwrap_or_else(|_| panic!("{target:?} was not answered"))
    .unwrap();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let mut lines = head.lines();
    let status = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or_else(|| panic!("no status for {target:?}: {head:?}"));
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    Raw {
        status,
        headers,
        body: body.to_string(),
    }
}

struct World {
    app: TestApp,
    alice: User,
    bob: User,
    eve: User,
    group: String,
    token: String,
}

async fn world() -> World {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let bob = app.register("Bob", "bob@example.test").await;
    let eve = app.register("Eve", "eve@example.test").await;
    let group = app.create_group(&alice, "Secret Squirrels").await;
    let code = app.invite_code(&alice, &group).await;
    app.join(&bob, &code).await;
    let page = app
        .post(
            &format!("/groups/{group}/overlay/enable"),
            Some(&alice),
            Via::Page,
            &[],
        )
        .await
        .text()
        .await
        .unwrap();
    let link = between(&page, r#"id="overlay-link" readonly value=""#, "\"");
    let token = link.rsplit('/').next().unwrap().to_string();
    World {
        app,
        alice,
        bob,
        eve,
        group,
        token,
    }
}

impl Rng {
    fn token_piece(&mut self) -> &'static str {
        self.pick(&[
            "a", "0", "f", "A", "F", "g", "z", "é", "%", "%00", "%2F", "%2f", "%2e%2e", "%61",
            "%FF", "..", "/", "\\", " ", "+", "?", "#", "\0", "<zq>", "\"", "神", "\u{202e}", ";",
            ":", "@", "*", "-", "_",
        ])
    }

    /// A string that is a token in everything but its shape, or nearly its shape.
    fn bad_token(&mut self, real: &str) -> String {
        match self.below(6) {
            0 => (0..self.below(80)).map(|_| self.token_piece()).collect(),
            1 => real[..self.below(64)].to_string(),
            2 => format!("{real}{}", self.token_piece()),
            3 => real.to_uppercase(),
            4 => {
                let at = self.below(64);
                format!("{}{}{}", &real[..at], self.token_piece(), &real[at + 1..])
            }
            _ => "ab".repeat(self.below(200)),
        }
    }
}

/// Every 404 under `/overlay` is the same, whatever the address is made of.
#[tokio::test]
async fn garbage_in_the_overlay_path_is_the_same_404() {
    let w = world().await;
    let reference = raw_get(&w.app, &format!("/overlay/{}", "ab".repeat(32))).await;
    assert_eq!(reference.status, 404);
    let mut rng = Rng::new(1);
    for i in 0..iterations() * 10 {
        let bad = rng.bad_token(&w.token);
        let tail = rng.pick(&["", "/", "/live", "/live/", "/x", "?a=1", "#f", "/live?x=%"]);
        let target = format!("/overlay/{bad}{tail}");
        // Not every string is a request line a server must take.
        if target.contains(|c: char| c.is_control() || c == ' ' || !c.is_ascii()) {
            continue;
        }
        let got = raw_get(&w.app, &target).await;
        assert!(got.status < 500, "#{i} {target:?}: {}", got.status);
        assert!(!got.body.contains(&w.token), "#{i} {target:?}");
        match got.status {
            404 => {
                assert_eq!(got.body, reference.body, "#{i} {target:?}");
                assert_eq!(got.headers["cache-control"], "no-store", "#{i} {target:?}");
                assert_eq!(
                    got.headers["referrer-policy"], "no-referrer",
                    "#{i} {target:?}"
                );
            }
            // Only an address that decodes to exactly the real token is a page.
            200 => assert_eq!(decoded_token(&target), w.token, "#{i} {target:?}"),
            other => assert_eq!(other, 400, "#{i} {target:?}"),
        }
    }
}

/// The path segment after `/overlay/`, percent-decoded.
fn decoded_token(target: &str) -> String {
    let segment = target["/overlay/".len()..]
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let bytes = segment.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let hex = |n: usize| bytes.get(n).and_then(|b| char::from(*b).to_digit(16));
        match (bytes[i], hex(i + 1), hex(i + 2)) {
            (b'%', Some(h), Some(l)) => {
                out.push(u8::try_from(h * 16 + l).unwrap());
                i += 3;
            }
            (b, ..) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Spellings of the real token's address that must not open the page, or that
/// open it only the one expected way.
#[tokio::test]
async fn decorated_real_tokens_open_only_the_exact_page() {
    let w = world().await;
    let t = &w.token;
    let upper = t.to_uppercase();
    let refused = [
        format!("//overlay/{t}"),
        format!("/overlay%2F{t}"),
        format!("/%6Fverlay/{t}"),
        format!("/Overlay/{t}"),
        format!("/overlay/{t}%00"),
        format!("/overlay/{t}/%2e%2e"),
        format!("/overlay/{upper}"),
        format!("/overlay/./{t}"),
        format!("/overlay//{t}"),
        format!("/overlay/x/../{t}"),
        format!("/overlays/{t}"),
        format!("/overlay;a=b/{t}"),
        format!("/overlay/{t}/live/x"),
        format!("/groups/{}/overlay/{t}", w.group),
    ];
    for target in &refused {
        let got = raw_get(&w.app, target).await;
        assert!(
            got.status == 404 || got.status == 400,
            "{target}: {} must not open the overlay",
            got.status
        );
        assert!(
            !got.body.contains("ov-item") && !got.body.contains("overlay.js"),
            "{target}"
        );
    }
    for target in [
        format!("/overlay/{t}"),
        format!("/overlay/{t}/"),
        format!("/overlay/{t}?x=1"),
        // The path is decoded before it is compared: still only the real token.
        format!("/overlay/{}%{:02x}{}", &t[..10], t.as_bytes()[10], &t[11..]),
    ] {
        let got = raw_get(&w.app, &target).await;
        assert_eq!(got.status, 200, "{target}");
        assert_eq!(got.headers["cache-control"], "no-store", "{target}");
        assert_eq!(got.headers["referrer-policy"], "no-referrer", "{target}");
    }
    // The socket route without an upgrade is no page, and no error.
    let got = raw_get(&w.app, &format!("/overlay/{t}/live")).await;
    assert!((400..500).contains(&got.status), "{}", got.status);
    assert_eq!(got.headers["cache-control"], "no-store");
}

/// Hammering the lookup with bogus well-formed tokens is only ever a 404.
#[tokio::test]
async fn many_well_formed_unknown_tokens_are_all_404() {
    let w = world().await;
    let mut rng = Rng::new(2);
    for _ in 0..iterations() * 5 {
        let token: String = (0..64)
            .map(|_| char::from(b"0123456789abcdef"[rng.below(16)]))
            .collect();
        if token == w.token {
            continue;
        }
        let res = w.app.get(&format!("/overlay/{token}"), None).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }
}

/// The settings route only moves the owner's group, and only to values the
/// domain accepts.
#[tokio::test]
async fn random_settings_forms_leave_the_overlay_valid() {
    let w = world().await;
    let mut rng = Rng::new(3);
    let url = format!("/groups/{}/overlay/settings", w.group);
    for i in 0..iterations() * 4 {
        let depth = rng.pick(&[
            "1",
            "10",
            "0",
            "11",
            "-1",
            "+5",
            "05",
            " 5 ",
            "5.0",
            "5e0",
            "256",
            "255",
            "99999999999999999999",
            "",
            "abc",
            "５",
            "\u{202e}5",
            "5\0",
            "<zq>",
        ]);
        let layout = rng.pick(&[
            "horizontal",
            "vertical",
            "Horizontal",
            "",
            " vertical",
            "diagonal",
            "vertical\0",
            "<zq>",
        ]);
        let mut form = vec![("depth", depth), ("layout", layout)];
        match rng.below(3) {
            0 => form.push(("show_prices", "on")),
            1 => form.push(("show_prices", "")),
            _ => {}
        }
        if rng.below(5) == 0 {
            form.push(("depth", "3"));
        }
        if rng.below(5) == 0 {
            form.push(("extra", "<zq>"));
        }
        let res = w.app.post(&url, Some(&w.alice), Via::Page, &form).await;
        let status = res.status();
        assert!(status.as_u16() < 500, "#{i} {form:?}: {status}");
        let body = res.text().await.unwrap_or_default();
        check_html(&body, &format!("#{i} {form:?}"));
        let (d, l): (i64, String) =
            sqlx::query_as("SELECT overlay_depth, overlay_layout FROM groups")
                .fetch_one(&w.app.db)
                .await
                .unwrap();
        assert!((1..=10).contains(&d), "#{i} {form:?}: depth {d}");
        assert!(l == "horizontal" || l == "vertical", "#{i} {form:?}: {l}");
        let page = w.app.get(&format!("/overlay/{}", w.token), None).await;
        assert_eq!(
            page.status(),
            StatusCode::OK,
            "#{i}: the overlay keeps working"
        );
        let shown = w
            .app
            .get(&format!("/groups/{}/overlay", w.group), Some(&w.alice))
            .await;
        assert_eq!(
            shown.status(),
            StatusCode::OK,
            "#{i} {form:?}: the card keeps rendering"
        );
    }
}

type Rows = (
    Vec<(String, Option<String>, i64, String, i64)>,
    Vec<(String, String)>,
);

async fn overlay_rows(app: &TestApp) -> Rows {
    let groups = sqlx::query_as(
        "SELECT id, overlay_token_hash, overlay_depth, overlay_layout, overlay_show_prices
         FROM groups ORDER BY id",
    )
    .fetch_all(&app.db)
    .await
    .unwrap();
    let members = sqlx::query_as("SELECT group_id || user_id, role FROM group_members ORDER BY 1")
        .fetch_all(&app.db)
        .await
        .unwrap();
    (groups, members)
}

/// The control: the owner's own request does move the rows the tests compare.
/// Returns the rows after it.
async fn owner_changes_the_settings(w: &World) -> Rows {
    let untouched = overlay_rows(&w.app).await;
    let res = w
        .app
        .post(
            &format!("/groups/{}/overlay/settings", w.group),
            Some(&w.alice),
            Via::Page,
            &[("depth", "7"), ("layout", "vertical")],
        )
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let after = overlay_rows(&w.app).await;
    assert_ne!(
        after, untouched,
        "the owner's change leaves no trace to compare"
    );
    after
}

/// Nobody but the owner turns the overlay on, off or over, changes how it
/// looks, or reads its settings: not a member, a stranger, nobody signed in.
#[tokio::test]
async fn only_the_owner_moves_the_overlay_whatever_the_form_or_route() {
    let w = world().await;
    let other = w.app.create_group(&w.eve, "Evil Plans").await;
    let before = owner_changes_the_settings(&w).await;
    let mut rng = Rng::new(4);
    let actors: [(&str, Option<&User>); 3] = [
        ("anon", None),
        ("member", Some(&w.bob)),
        ("stranger", Some(&w.eve)),
    ];
    for i in 0..iterations() * 3 {
        let (who, user) = actors[rng.below(actors.len())];
        let action = rng.pick(&["enable", "regenerate", "disable", "settings"]);
        // A group of the actor's own addressed with the other group's overlay
        // is the owner of that one: only Alice's group is the target here.
        let target = &w.group;
        let form = [
            ("depth", rng.pick(&["1", "10", "5", "0", "<zq>"])),
            ("layout", rng.pick(&["vertical", "horizontal", "x"])),
            ("show_prices", rng.pick(&["on", ""])),
        ];
        let via = if rng.below(2) == 0 {
            Via::Page
        } else {
            Via::Fixi
        };
        let res = w
            .app
            .post(
                &format!("/groups/{target}/overlay/{action}"),
                user,
                via,
                &form,
            )
            .await;
        let status = res.status();
        let location = res
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let body = res.text().await.unwrap_or_default();
        let ctx = format!("#{i} {who} {action}");
        assert!(
            status.is_client_error()
                || location.as_deref().is_some_and(|l| l.starts_with("/login")),
            "{ctx}: {status} {location:?}"
        );
        assert!(
            !body.contains(&w.token) && !body.contains("overlay-link"),
            "{ctx}"
        );
        assert!(
            !body.contains("Secret Squirrels") || who != "anon" && who != "stranger",
            "{ctx}: names a private group"
        );
        // And the settings card, which holds the link settings.
        let get = w.app.get(&format!("/groups/{target}/overlay"), user).await;
        assert!(!get.status().is_success(), "{ctx}: card opened for {who}");
        let body = get.text().await.unwrap_or_default();
        assert!(!body.contains(&w.token), "{ctx}");
        assert_eq!(
            overlay_rows(&w.app).await,
            before,
            "{ctx}: something changed"
        );
        let res = w
            .app
            .post(
                &format!("/groups/{other}/overlay/{action}"),
                Some(&w.bob),
                via,
                &form,
            )
            .await;
        assert!(
            res.status().is_client_error(),
            "{ctx}: bob on a group he isn't in: {}",
            res.status()
        );
    }
    // Eve may do it to her own group, and that moves nothing of Alice's.
    let res = w
        .app
        .post(
            &format!("/groups/{other}/overlay/enable"),
            Some(&w.eve),
            Via::Page,
            &[],
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let after = overlay_rows(&w.app).await;
    let alice_row = |rows: &Rows| rows.0.iter().find(|g| g.0 == w.group).cloned();
    assert_eq!(alice_row(&before), alice_row(&after));
}

/// The one-time link appears in the answer that made it and nowhere else.
#[tokio::test]
async fn the_link_is_in_no_other_page_header_or_push() {
    let w = world().await;
    let group = &w.group;
    let mut paths: Vec<String> = ["", "/overlay", "/activity", "/purchased"]
        .iter()
        .map(|p| format!("/groups/{group}{p}"))
        .collect();
    paths.push("/dashboard".into());
    for who in [Some(&w.alice), Some(&w.bob), Some(&w.eve), None] {
        for p in &paths {
            let res = w.app.get(p, who).await;
            for (k, v) in res.headers() {
                assert!(
                    !v.to_str().unwrap_or_default().contains(&w.token),
                    "{p}: header {k}"
                );
            }
            let body = res.text().await.unwrap_or_default();
            assert!(!body.contains(&w.token), "{p}");
        }
    }
    // The owner's live board socket, and a change that makes it push.
    let mut ws = w.app.connect_ws(group, Some(&w.alice), None).await.unwrap();
    let first = support::next_html(&mut ws).await;
    assert!(!first.contains(&w.token));
    w.app.add_entry(&w.bob, group, "Pushed", false).await;
    let pushed = support::next_html(&mut ws).await;
    assert!(!pushed.contains(&w.token));
    // A regenerated link is the only place the new one appears, and the old one is gone.
    let res = w
        .app
        .post(
            &format!("/groups/{group}/overlay/regenerate"),
            Some(&w.alice),
            Via::Page,
            &[],
        )
        .await;
    assert_eq!(res.headers()["cache-control"], "no-store");
    let page = res.text().await.unwrap();
    let new = between(&page, r#"id="overlay-link" readonly value=""#, "\"")
        .rsplit('/')
        .next()
        .unwrap()
        .to_string();
    assert_ne!(new, w.token);
    assert!(!page.contains(&w.token));
    let old = w.app.get(&format!("/overlay/{}", w.token), None).await;
    assert_eq!(old.status(), StatusCode::NOT_FOUND);
}

/// Hostile catalogue icons and names in the tiles: nothing raw, nothing a
/// browser would load from elsewhere than the game's image server.
#[tokio::test]
async fn hostile_catalogue_rows_render_inert_in_the_overlay() {
    let w = world().await;
    let icons = [
        "https://web.poecdn.com/gen/image/ok.png",
        "\"zq=\"x",
        "'zq='x",
        "<zq>",
        "javascript:alert(1)",
        "data:text/html,<zq>",
        "//evil.test/x.png",
        "https://evil.test/x.png",
        "http://evil.test/x.png",
        "https://web.poecdn.com/\"zq=\"x",
    ];
    let now = poe_queue_domain::time::to_db_string(poe_queue_domain::time::now());
    for (n, icon) in icons.iter().enumerate() {
        let id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO poe_items (id, api_id, name, category, icon_url, is_currency, cached_at)
             VALUES (?, ?, ?, 'ring', ?, 0, ?)",
        )
        .bind(&id)
        .bind(format!("ov-{n}"))
        .bind(format!("<zq> \"zq=\" 'zq=' {n}"))
        .bind(icon)
        .bind(&now)
        .execute(&w.app.db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO item_prices (poe_item_id, league, price_exalted, updated_at) VALUES (?, 'Standard', ?, ?)")
            .bind(&id)
            .bind(1e12)
            .bind(&now)
            .execute(&w.app.db)
            .await
            .unwrap();
        let res = w
            .app
            .post(
                &format!("/groups/{}/entries", w.group),
                Some(&w.alice),
                Via::Fixi,
                &[("poe_item_id", &id), ("destination", "queue")],
            )
            .await;
        assert_eq!(res.status(), StatusCode::OK);
    }
    // The most the overlay shows.
    sqlx::query("UPDATE groups SET overlay_depth = 10")
        .execute(&w.app.db)
        .await
        .unwrap();
    let page = w.app.page(&format!("/overlay/{}", w.token), None).await;
    check_html(&page, "overlay page");
    assert_eq!(
        page.matches("<li ").count(),
        icons.len(),
        "every entry is a tile"
    );
    assert!(page.contains("https://web.poecdn.com/gen/image/ok.png"));
    // Everything the page would load: images, and the icon the script compares.
    let mut urls = Vec::new();
    for marker in ["src=\"", "data-icon=\"", "url("] {
        for (at, _) in page.match_indices(marker) {
            let rest = &page[at + marker.len()..];
            let end = rest.find(['"', ')']).unwrap();
            urls.push(rest[..end].trim_matches('\'').to_string());
        }
    }
    assert!(urls.len() >= icons.len(), "{urls:?}");
    for url in &urls {
        let local = url.starts_with('/') && !url.starts_with("//");
        let game = url.starts_with("https://web.poecdn.com/");
        assert!(local || game, "{url:?} is loaded by the overlay");
    }
    let mut ws = w
        .app
        .connect_ws_at(&format!("/overlay/{}/live", w.token), None, None)
        .await
        .unwrap();
    check_html(&support::next_html(&mut ws).await, "overlay push");
}

/// A group named like markup, in every page the overlay adds to it.
#[tokio::test]
async fn a_hostile_group_name_is_inert_around_the_overlay() {
    let app = spawn().await;
    let alice = app.register("<zq>\"zq=\"'zq='", "alice@example.test").await;
    let group = app.create_group(&alice, "<zq>\"zq=\"'zq='").await;
    let enable = app
        .post(
            &format!("/groups/{group}/overlay/enable"),
            Some(&alice),
            Via::Page,
            &[],
        )
        .await;
    check_html(&enable.text().await.unwrap(), "enable");
    for p in ["", "/overlay", "/activity"] {
        check_html(
            &app.page(&format!("/groups/{group}{p}"), Some(&alice)).await,
            p,
        );
    }
    let bad = app
        .post(
            &format!("/groups/{group}/overlay/settings"),
            Some(&alice),
            Via::Page,
            &[("depth", "<zq>"), ("layout", "\"zq=\"")],
        )
        .await;
    check_html(&bad.text().await.unwrap(), "bad settings");
}

/// On a group whose overlay is off, nobody else can turn it on either.
#[tokio::test]
async fn nobody_but_the_owner_turns_a_disabled_overlay_on() {
    let w = world().await;
    let on = overlay_rows(&w.app).await;
    let url = |action: &str| format!("/groups/{}/overlay/{action}", w.group);
    let res = w
        .app
        .post(&url("disable"), Some(&w.alice), Via::Page, &[])
        .await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let off = overlay_rows(&w.app).await;
    assert_ne!(off, on, "the owner's disable leaves no trace to compare");
    for (who, user) in [
        ("anon", None),
        ("member", Some(&w.bob)),
        ("stranger", Some(&w.eve)),
    ] {
        let res = w.app.post(&url("enable"), user, Via::Page, &[]).await;
        let body = res.text().await.unwrap_or_default();
        assert!(!body.contains("overlay-link"), "{who} got a link");
        assert_eq!(overlay_rows(&w.app).await, off, "{who} enabled the overlay");
    }
    let res = w
        .app
        .post(&url("enable"), Some(&w.alice), Via::Page, &[])
        .await;
    assert_eq!(res.status(), StatusCode::OK, "the owner still can");
}
