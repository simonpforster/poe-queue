//! The price history routes of an entry. Links show no history until the
//! tracker serves it (ADR 0018, PR 5); what the trade site stored stays hidden.

mod support;

use poe_queue_adapter::outbound::persistence::price_history_repo::SqlitePriceHistoryRepository;
use poe_queue_application::port::outbound::price_history_repo::{
    PriceHistoryRepository, PricePoint, SeriesKey,
};
use poe_queue_application::port::outbound::trade_link_price_repo::LinkSearchOutcome;
use poe_queue_domain::time::{Duration, now};
use poe_queue_domain::trade::TradeSearchLink;
use reqwest::StatusCode;
use support::{TestApp, User, Via, spawn};

/// A readable search id; searching it fails here (nothing listens at the
/// trade site address), which stores nothing.
const LINK: &str = "https://www.pathofexile.com/trade2/search/poe2/Standard/H4sIAAAAAAAAA6tWKi5JLCktVrKqVsovKMnMz1OyUsrPy8nMS1Wq1VEqqSxIBQq4ZJYBBRT8i5KUagEn-4_fMgAAAA";

struct Setup {
    app: TestApp,
    alice: User,
    group: String,
    linked: String,
    plain: String,
}

async fn entry_id(app: &TestApp, name: &str) -> String {
    sqlx::query_scalar("SELECT id FROM queue_items WHERE custom_name = ?")
        .bind(name)
        .fetch_one(&app.db)
        .await
        .unwrap()
}

/// A group with an entry that has a trade link and one that doesn't.
async fn setup() -> Setup {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    app.add_entry(&alice, &group, "Plain", false).await;
    let form = [("custom_name", "Linked"), ("trade_link", LINK)];
    let res = app
        .post(
            &format!("/groups/{group}/entries"),
            Some(&alice),
            Via::Fixi,
            &form,
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let linked = entry_id(&app, "Linked").await;
    let plain = entry_id(&app, "Plain").await;
    Setup {
        app,
        alice,
        group,
        linked,
        plain,
    }
}

fn point(hours_ago: i64, outcome: LinkSearchOutcome, median: Option<f64>) -> PricePoint {
    PricePoint {
        series: SeriesKey::trade_link(&TradeSearchLink::parse(LINK).unwrap()),
        recorded_at: now() - Duration::hours(hours_ago),
        outcome,
        median_exalted: median,
        cheapest_exalted: median,
        total: 9,
        divine_exalted: Some(300.0),
        asks: Vec::new(),
    }
}

async fn seed(s: &Setup) {
    let repo = SqlitePriceHistoryRepository::new(s.app.db.clone());
    for p in [
        point(60, LinkSearchOutcome::Priced, Some(100.0)),
        point(30, LinkSearchOutcome::Priced, Some(120.0)),
        point(20, LinkSearchOutcome::NoListings, None),
        point(10, LinkSearchOutcome::Priced, Some(150.0)),
        point(1, LinkSearchOutcome::Priced, Some(180.0)),
    ] {
        repo.record(&p).await.unwrap();
    }
}

fn chart_url(s: &Setup, entry: &str) -> String {
    format!("/groups/{}/entries/{entry}/chart", s.group)
}

#[tokio::test]
async fn the_card_has_no_history_link_or_chart_for_trade_searches() {
    let s = setup().await;
    seed(&s).await;
    let board = s
        .app
        .page(&format!("/groups/{}", s.group), Some(&s.alice))
        .await;
    assert!(!board.contains("pchart\""), "no chart placeholder");
    assert!(!board.contains("Price history"));
    assert!(!board.contains("<svg viewBox"));
}

#[tokio::test]
async fn points_the_trade_site_stored_are_never_shown() {
    let s = setup().await;
    seed(&s).await;
    let html = s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert!(html.contains("No price history yet"), "{html}");
    assert!(!html.contains("<svg") && !html.contains("180"), "{html}");
    let path = format!("/groups/{}/entries/{}/history", s.group, s.linked);
    let html = s.app.page(&path, Some(&s.alice)).await;
    assert!(html.contains("No price history yet"), "{html}");
    assert!(!html.contains(">180<"), "{html}");
}

#[tokio::test]
async fn entries_without_a_search_say_so() {
    let s = setup().await;
    let html = s.app.page(&chart_url(&s, &s.plain), Some(&s.alice)).await;
    assert!(html.contains("No trade search to chart"));
}

#[tokio::test]
async fn charts_follow_the_group_page_access_rules() {
    let s = setup().await;
    seed(&s).await;
    let bob = s.app.register("Bob", "bob@example.test").await;
    let other = s.app.create_group(&bob, "Elsewhere").await;
    for path in [
        chart_url(&s, &s.linked),
        format!("/groups/{}/entries/{}/history", s.group, s.linked),
    ] {
        // Private: members only.
        for viewer in [None, Some(&bob)] {
            let res = s.app.get(&path, viewer).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
        }
        assert_eq!(
            s.app.get(&path, Some(&s.alice)).await.status(),
            StatusCode::OK
        );
    }
    // An entry id doesn't open another group's history.
    let res = s
        .app
        .get(
            &format!("/groups/{other}/entries/{}/chart", s.linked),
            Some(&bob),
        )
        .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);

    // Public: anyone may look, as at the group page.
    let res = s
        .app
        .post(
            &format!("/groups/{}/visibility", s.group),
            Some(&s.alice),
            Via::Page,
            &[("visibility", "public")],
        )
        .await;
    assert!(res.status().is_redirection() || res.status().is_success());
    let res = s.app.get(&chart_url(&s, &s.linked), None).await;
    assert_eq!(res.status(), StatusCode::OK);
}
