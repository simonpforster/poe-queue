//! The price history routes: who may open them, what a hostile entry name,
//! trade link or stored number does to them. `FUZZ_ITERS=500` runs the random
//! test for longer, `FUZZ_SEED` varies it.

mod support;

use poe_queue_adapter::outbound::persistence::price_history_repo::SqlitePriceHistoryRepository;
use poe_queue_application::port::outbound::price_history_repo::{
    PriceHistoryRepository, PricePoint, SeriesKey,
};
use poe_queue_application::port::outbound::trade::TradeListing;
use poe_queue_application::port::outbound::trade_link_price_repo::LinkSearchOutcome;
use poe_queue_domain::time::{Duration, now};
use poe_queue_domain::trade::TradeSearchLink;
use reqwest::StatusCode;
use support::fuzz::{Rng, check_html, find_word, iterations};
use support::{TestApp, User, Via, spawn};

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

fn point(link: &TradeSearchLink, rng: &mut Rng, secs_ago: i64) -> PricePoint {
    let outcome = [
        LinkSearchOutcome::Priced,
        LinkSearchOutcome::Priced,
        LinkSearchOutcome::Priced,
        LinkSearchOutcome::NoListings,
        LinkSearchOutcome::Expired,
        LinkSearchOutcome::NoRates,
    ][rng.below(6)];
    let median = rng.number();
    PricePoint {
        series: SeriesKey::trade_link(link),
        recorded_at: now() - Duration::seconds(secs_ago),
        outcome,
        median_exalted: median,
        cheapest_exalted: median,
        total: u32::try_from(rng.below(1_000_000)).unwrap(),
        divine_exalted: rng.number(),
        asks: vec![TradeListing {
            amount: rng.number().unwrap_or(1.0),
            currency: "<zq>".into(),
        }],
    }
}

struct World {
    app: TestApp,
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

async fn world() -> World {
    let app = spawn().await;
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
    World {
        app,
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
    let repo = SqlitePriceHistoryRepository::new(w.app.db.clone());
    // Each search has one price of its own to look for: 111 and 222.
    for (url, price) in [(LINK, 111.0), (OTHER_LINK, 222.0)] {
        let link = TradeSearchLink::parse(url).unwrap();
        for h in [50, 40, 30, 20, 10] {
            let mut p = point(&link, &mut Rng::new(7), h * 3600);
            p.outcome = LinkSearchOutcome::Priced;
            p.median_exalted = Some(price);
            p.cheapest_exalted = Some(price);
            p.divine_exalted = None;
            repo.record(&p).await.unwrap();
        }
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
                    assert!(
                        body.contains(own),
                        "{name} {path}: its own price is missing"
                    );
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
async fn stored_numbers_and_hostile_names_render_inert() {
    let w = world().await;
    let link = TradeSearchLink::parse(LINK).unwrap();
    let repo = SqlitePriceHistoryRepository::new(w.app.db.clone());
    // A hostile name on a linked entry of the public group.
    for name in ["<zq>", "\"zq=\"", "'zq='", "</title><zq>", "{{ zq }}"] {
        add_linked(&w.app, &w.bob, &w.g2, name, LINK).await;
    }
    let ids: Vec<String> = sqlx::query_scalar("SELECT id FROM queue_items WHERE group_id = ?")
        .bind(&w.g2)
        .fetch_all(&w.app.db)
        .await
        .unwrap();
    let mut rng = Rng::new(11);
    let mut clock = 0i64;
    for round in 0..=iterations() / 4 {
        for _ in 0..=rng.below(30) {
            clock += i64::try_from(1 + rng.below(40_000)).unwrap();
            let age = 190 * 86_400 - clock;
            repo.record(&point(&link, &mut rng, age.max(0)))
                .await
                .unwrap();
        }
        for id in &ids {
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
        }
        let page = w.app.page(&format!("/groups/{}", w.g2), None).await;
        assert_clean(&page, "group page");
    }
}

#[tokio::test]
async fn damaged_stored_numbers_render_inert() {
    let w = world().await;
    let link = TradeSearchLink::parse(OTHER_LINK).unwrap();
    let repo = SqlitePriceHistoryRepository::new(w.app.db.clone());
    let mut rng = Rng::new(13).damaged();
    for i in 0..200 {
        repo.record(&point(&link, &mut rng, 6 * 86_400 - i * 600))
            .await
            .unwrap();
    }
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
    let link = TradeSearchLink::parse(OTHER_LINK).unwrap();
    let repo = SqlitePriceHistoryRepository::new(w.app.db.clone());
    for i in 0..500 {
        let mut p = point(&link, &mut Rng::new(3), 500 - i);
        p.outcome = LinkSearchOutcome::Priced;
        p.median_exalted = Some(42.0);
        p.divine_exalted = Some(300.0);
        repo.record(&p).await.unwrap();
    }
    for route in ["chart", "history"] {
        let path = format!("/groups/{}/entries/{}/{route}", w.g2, w.e2);
        let body = w.app.page(&path, None).await;
        assert_clean(&body, &path);
        assert!(body.len() < 200_000, "{} bytes for {path}", body.len());
    }
}
