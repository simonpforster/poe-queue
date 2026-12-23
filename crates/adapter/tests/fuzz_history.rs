//! The price history routes: who may open them, what a hostile entry name,
//! trade link or stored number does to them. `FUZZ_ITERS=500` runs the random
//! test for longer, `FUZZ_SEED` varies it.

mod support;

use std::time::{Duration, Instant};

use reqwest::StatusCode;
use serde_json::{Value, json};
use support::fuzz::{Rng, check_html, find_word, iterations};
use support::tracker::StubTracker;
use support::{TestApp, User, Via, spawn_with};

/// A second search, so a price shown in the wrong place can be told apart.
const OTHER_LINK: &str = "https://www.pathofexile.com/trade2/search/poe2/Standard/OtherSearchIdZz";
const LINK: &str = "https://www.pathofexile.com/trade2/search/poe2/Standard/H4sIAAAAAAAAA6tWKi5JLCktVrKqVsovKMnMz1OyUsrPy8nMS1Wq1VEqqSxIBQq4ZJYBBRT8i5KUagEn-4_fMgAAAA";

impl Rng {
    fn number(&mut self) -> Option<f64> {
        const REAL: &[f64] = &[1e-9, 0.01, 0.5, 99.995, 100.0, 1e9, 1e12];
        const DAMAGED: &[f64] = &[
            0.0,
            -0.0,
            -1.0,
            1e-300,
            5e-324,
            1e300,
            f64::MAX,
            f64::MIN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            f64::MIN_POSITIVE,
        ];
        match self.below(6) {
            0 => None,
            // Half of a damaged database's numbers, so a thinned chart still meets them.
            1..=3 if self.is_damaged() => Some(DAMAGED[self.below(DAMAGED.len())]),
            1..=2 => Some(REAL[self.below(REAL.len())]),
            _ => Some(f64::from(u32::try_from(self.below(100_000)).unwrap()) / 7.0),
        }
    }
}

/// A bucket of history, `secs_ago` back, as the tracker would serve it.
fn point(rng: &mut Rng, secs_ago: i64) -> Value {
    let outcome = [
        "priced",
        "priced",
        "priced",
        "no_listings",
        "expired",
        "no_rates",
    ][rng.below(6)];
    let median = rng.number();
    let t = poe_queue_domain::time::now().unix_timestamp() - secs_ago;
    json!({"t": t, "median": median, "low": median, "high": median,
           "total": rng.below(1_000_000), "outcome": outcome})
}

struct World {
    app: TestApp,
    tracker: StubTracker,
    alice: User,
    bob: User,
    carol: User,
    /// A member of the private group who doesn't own it.
    dave: User,
    /// Private, Alice's, with an entry carrying `LINK`.
    g1: String,
    e1: String,
    /// Public, Bob's, with an entry carrying `OTHER_LINK`.
    g2: String,
    e2: String,
}

async fn entry_id(app: &TestApp, name: &str) -> String {
    sqlx::query_scalar("SELECT id FROM queue_items WHERE custom_name = ?")
        .bind(name)
        .fetch_one(&app.db)
        .await
        .unwrap()
}

async fn add_linked(app: &TestApp, user: &User, group: &str, name: &str, link: &str) {
    let form = [("custom_name", name), ("trade_link", link)];
    let res = app
        .post(
            &format!("/groups/{group}/entries"),
            Some(user),
            Via::Fixi,
            &form,
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK, "{name}");
}

/// Waits for the sync to register `n` links with the tracker.
async fn wait_registered(app: &TestApp, n: i64) {
    let until = Instant::now() + Duration::from_secs(20);
    loop {
        let have: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracked_searches")
            .fetch_one(&app.db)
            .await
            .unwrap();
        if have >= n || Instant::now() > until {
            assert!(have >= n, "{have} of {n} links registered");
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn world() -> World {
    let tracker = StubTracker::start().await;
    let url = tracker.url.clone();
    let app = spawn_with(|c| {
        c.tracker.url = Some(url);
        c.tracker.sync_interval = Duration::from_millis(100);
    })
    .await;
    let alice = app.register("Alice", "alice@example.test").await;
    let bob = app.register("Bob", "bob@example.test").await;
    let carol = app.register("Carol", "carol@example.test").await;
    let dave = app.register("Dave", "dave@example.test").await;
    let g1 = app.create_group(&alice, "One").await;
    let g2 = app.create_group(&bob, "Two").await;
    app.post(
        &format!("/groups/{g2}/visibility"),
        Some(&bob),
        Via::Page,
        &[("visibility", "public")],
    )
    .await;
    let code = app.invite_code(&alice, &g1).await;
    app.join(&dave, &code).await;
    add_linked(&app, &alice, &g1, "EntryOneZz", LINK).await;
    add_linked(&app, &bob, &g2, "EntryTwoZz", OTHER_LINK).await;
    let (e1, e2) = (
        entry_id(&app, "EntryOneZz").await,
        entry_id(&app, "EntryTwoZz").await,
    );
    wait_registered(&app, 2).await;
    World {
        app,
        tracker,
        alice,
        bob,
        carol,
        dave,
        g1,
        e1,
        g2,
        e2,
    }
}

#[tokio::test]
async fn history_routes_open_only_for_who_may_see_the_entry_in_its_own_group() {
    let w = world().await;
    // Each search has one price of its own to look for: 111 and 222.
    for (url, price) in [(LINK, 111.0), (OTHER_LINK, 222.0)] {
        let hours = [50, 40, 30, 20, 10];
        let points = hours
            .iter()
            .map(|h| support::tracker::bucket(*h, Some(price), "priced"))
            .collect();
        w.tracker.set_history(url, points);
    }
    let missing = uuid::Uuid::new_v4().to_string();
    let viewers: [(&str, Option<&User>); 5] = [
        ("anonymous", None),
        ("alice", Some(&w.alice)),
        ("bob", Some(&w.bob)),
        ("carol", Some(&w.carol)),
        ("dave", Some(&w.dave)),
    ];
    let everyone: &[&str] = &["anonymous", "alice", "bob", "carol", "dave"];
    // (group, entry, who may see the group)
    let members: &[&str] = &["alice", "dave"];
    let pairs: [(&String, &String, &[&str], bool); 7] = [
        (&w.g1, &w.e1, members, true),
        (&w.g2, &w.e2, everyone, true),
        (&w.g1, &w.e2, members, false),
        (&w.g2, &w.e1, everyone, false),
        (&w.g1, &missing, members, false),
        (&w.g2, &missing, everyone, false),
        (&missing, &w.e1, &[], false),
    ];
    for (group, entry, may_see, belongs) in pairs {
        for route in ["chart", "history"] {
            let path = format!("/groups/{group}/entries/{entry}/{route}");
            for (name, viewer) in viewers {
                let res = w.app.get(&path, viewer).await;
                let ok = belongs && may_see.contains(&name);
                let want = if ok {
                    StatusCode::OK
                } else {
                    StatusCode::NOT_FOUND
                };
                assert_eq!(res.status(), want, "{name} {path}");
                let body = res.text().await.unwrap();
                let (own, other) = if entry == &w.e1 {
                    ("111 to 111", "222 to 222")
                } else {
                    ("222 to 222", "111 to 111")
                };
                if ok {
                    assert!(body.contains(own), "{name} {path}: its own price");
                } else {
                    // Nothing about either entry or either search leaks.
                    assert!(!body.contains("EntryOneZz") && !body.contains("EntryTwoZz"));
                    assert!(!body.contains("<figure"), "{name} {path}");
                    assert!(!body.contains(own), "{name} {path}");
                }
                assert!(
                    !body.contains(other),
                    "{name} {path}: the other search's price"
                );
            }
        }
    }
    for path in [
        format!("/groups/{}/entries/not-a-uuid/chart", w.g2),
        "/groups/not-a-uuid/entries/x/history".to_string(),
        format!("/groups/{}/entries/{}/chart/", w.g2, w.e2),
        format!("/groups/{}/entries/{}/history?x=%00", w.g2, w.e2),
    ] {
        let res = w.app.get(&path, Some(&w.bob)).await;
        assert!(
            res.status().is_client_error() || res.status().is_success(),
            "{} {path}",
            res.status()
        );
    }
}

/// Inert markup, and no number printed as text or drawn as a coordinate.
fn assert_clean(body: &str, what: &str) {
    check_html(body, what);
    for attr in [
        " d=\"",
        " x=\"",
        " y=\"",
        " width=\"",
        " x1=\"",
        " x2=\"",
        "viewBox=\"",
    ] {
        for (i, _) in body.match_indices(attr) {
            let rest = &body[i + attr.len()..];
            let value = &rest[..rest.find('"').unwrap()];
            assert!(
                find_word(value, "NaN").is_none() && !value.contains("inf"),
                "{value} for {what}"
            );
        }
    }
    for bad in ["NaN", "inf"] {
        assert!(find_word(body, bad).is_none(), "{bad} as text for {what}");
    }
    // Only the drawing and its caption: pages hold ids and timestamps too.
    let chart = body
        .find("<figure")
        .and_then(|i| body[i..].find("</figure>").map(|j| &body[i..i + j]))
        .unwrap_or_default();
    let digits = poe_queue_domain::item::value::MOST_SHOWN_EXALTED
        .to_string()
        .len()
        + 1;
    let longest = chart
        .split(|c: char| !c.is_ascii_digit())
        .map(str::len)
        .max()
        .unwrap_or(0);
    assert!(longest <= digits, "a {longest}-digit number for {what}");
}

#[tokio::test]
async fn served_numbers_and_hostile_names_render_inert() {
    let w = world().await;
    // Each hostile name gets a search of its own, with a history of its own.
    let names = ["<zq>", "\"zq=\"", "'zq='", "</title><zq>", "{{ zq }}"];
    let rounds = iterations() / 4 + 1;
    let links: Vec<String> = (0..rounds)
        .map(|i| format!("https://www.pathofexile.com/trade2/search/poe2/Standard/Fuzz{i}Zz"))
        .collect();
    for (i, link) in links.iter().enumerate() {
        add_linked(&w.app, &w.bob, &w.g2, names[i % names.len()], link).await;
    }
    wait_registered(&w.app, 2 + i64::try_from(rounds).unwrap()).await;
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM queue_items WHERE group_id = ? AND custom_name != 'EntryTwoZz' ORDER BY created_at, id",
    )
    .bind(&w.g2)
    .fetch_all(&w.app.db)
    .await
    .unwrap();
    assert_eq!(ids.len(), rounds);
    let mut rng = Rng::new(11);
    for (round, (link, id)) in links.iter().zip(&ids).enumerate() {
        let mut clock = 0i64;
        let points = (0..=rng.below(30) + 1)
            .map(|_| {
                clock += i64::try_from(1 + rng.below(40_000)).unwrap();
                point(&mut rng, (190 * 86_400 - clock).max(0))
            })
            .collect();
        w.tracker.set_history(link, points);
        for (route, viewer) in [
            ("chart", None),
            ("history", Some(&w.bob)),
            ("chart", Some(&w.carol)),
        ] {
            let path = format!("/groups/{}/entries/{id}/{route}", w.g2);
            let res = w.app.get(&path, viewer).await;
            let status = res.status();
            let body = res.text().await.unwrap();
            assert!(
                status.is_success(),
                "{status} round {round} {path}: {body:.400}"
            );
            assert_clean(&body, &format!("round {round} {path}"));
        }
        let page = w.app.page(&format!("/groups/{}", w.g2), None).await;
        assert_clean(&page, "group page");
    }
}

#[tokio::test]
async fn damaged_served_numbers_render_inert() {
    let w = world().await;
    let mut rng = Rng::new(13).damaged();
    let points = (0..200)
        .map(|i| point(&mut rng, 6 * 86_400 - i * 600))
        .collect();
    w.tracker.set_history(OTHER_LINK, points);
    for route in ["chart", "history"] {
        let path = format!("/groups/{}/entries/{}/{route}", w.g2, w.e2);
        let res = w.app.get(&path, None).await;
        assert!(res.status().is_success(), "{} {path}", res.status());
        assert_clean(&res.text().await.unwrap(), &path);
    }
}

#[tokio::test]
async fn many_points_of_one_second_apart_and_all_equal_draw() {
    let w = world().await;
    let points = (0..500)
        .map(|i| {
            let mut p = support::tracker::bucket(0, Some(42.0), "priced");
            p["t"] = json!(poe_queue_domain::time::now().unix_timestamp() - 500 + i);
            p
        })
        .collect();
    w.tracker.set_history(OTHER_LINK, points);
    for route in ["chart", "history"] {
        let path = format!("/groups/{}/entries/{}/{route}", w.g2, w.e2);
        let body = w.app.page(&path, None).await;
        assert_clean(&body, &path);
        assert!(body.contains("<svg"), "{path}");
        assert!(body.len() < 200_000, "{} bytes for {path}", body.len());
    }
}
