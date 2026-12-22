//! The price history chart in an entry's card, and the page behind it
//! (ADR 0016).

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
async fn the_card_holds_a_bare_placeholder_only_for_trade_searches() {
    let s = setup().await;
    let form = [
        ("custom_name", "Ninja"),
        ("trade_link", "https://poe.ninja/poe2/economy"),
    ];
    let res = s
        .app
        .post(
            &format!("/groups/{}/entries", s.group),
            Some(&s.alice),
            Via::Fixi,
            &form,
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let board = s
        .app
        .page(&format!("/groups/{}", s.group), Some(&s.alice))
        .await;
    assert_eq!(board.matches(r#"class="pchart""#).count(), 1);
    assert!(
        board.contains(&format!(
            r#"<div class="pchart"><a class="small" href="/groups/{}/entries/{}/history">Price history</a></div>"#,
            s.group, s.linked
        )),
        "the link names the entry; app.js finds the chart from it"
    );
    assert!(!board.contains("fx-action=\"/groups/{}/entries/{}/chart"));
    assert!(
        !board.contains("<svg viewBox"),
        "the chart isn't in the page"
    );
}

#[tokio::test]
async fn the_chart_is_inline_svg_with_changes_and_a_none_listed_band() {
    let s = setup().await;
    seed(&s).await;
    let html = s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert!(html.contains("<svg viewBox=\"0 0 240 64\""), "{html}");
    assert!(
        html.contains("pc-line") && html.contains("pc-none"),
        "{html}"
    );
    assert!(
        html.contains("24h \u{25b2} 50%"),
        "180 against the 120 of 30 hours ago: {html}"
    );
    assert!(html.contains("shaded: none listed"));
    assert!(!html.contains("<script"), "no script, no library");
}

#[tokio::test]
async fn entries_without_history_or_a_search_say_so() {
    let s = setup().await;
    let html = s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert!(html.contains("No price history yet"));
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

#[tokio::test]
async fn the_history_page_lists_the_points() {
    let s = setup().await;
    seed(&s).await;
    let path = format!("/groups/{}/entries/{}/history", s.group, s.linked);
    let html = s.app.page(&path, Some(&s.alice)).await;
    assert!(html.contains("Price history of Linked"));
    assert!(
        html.contains("none listed") && html.contains(">180<"),
        "{html}"
    );
    assert!(html.contains("<svg viewBox=\"0 0 640 200\""));
}

#[tokio::test]
async fn looking_at_a_chart_never_searches_the_trade_site() {
    let s = setup().await;
    // Nothing listens at the trade site address in tests, and the chart
    // reads only what is stored: no search is queued, so no price appears.
    s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    let stored: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM trade_link_prices")
        .fetch_one(&s.app.db)
        .await
        .unwrap();
    assert_eq!(stored, 0);
}

#[tokio::test]
async fn the_card_shows_a_week_change_from_points_older_than_the_week() {
    let s = setup().await;
    let repo = SqlitePriceHistoryRepository::new(s.app.db.clone());
    for p in [
        point(24 * 20, LinkSearchOutcome::Priced, Some(100.0)),
        point(24 * 9, LinkSearchOutcome::Priced, Some(200.0)),
        point(2, LinkSearchOutcome::Priced, Some(250.0)),
    ] {
        repo.record(&p).await.unwrap();
    }
    let html = s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert!(html.contains("7d \u{25b2} 25%"), "250 against 200: {html}");
    assert!(
        !html.contains("100 to"),
        "only the last week is drawn: {html}"
    );
}

#[tokio::test]
async fn the_caption_doesnt_pass_an_old_price_off_as_current() {
    let s = setup().await;
    let repo = SqlitePriceHistoryRepository::new(s.app.db.clone());
    for p in [
        point(5, LinkSearchOutcome::Priced, Some(100.0)),
        point(1, LinkSearchOutcome::NoListings, None),
    ] {
        repo.record(&p).await.unwrap();
    }
    let html = s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert!(html.contains("none listed now"), "{html}");
    assert!(!html.contains(", now "), "{html}");
}

#[tokio::test]
async fn an_old_price_is_not_this_weeks() {
    let s = setup().await;
    let repo = SqlitePriceHistoryRepository::new(s.app.db.clone());
    repo.record(&point(24 * 10, LinkSearchOutcome::Priced, Some(100.0)))
        .await
        .unwrap();
    let html = s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert!(html.contains("No price in the last 7 days"), "{html}");
    assert!(html.contains("/history\">History</a>"), "{html}");
}

#[tokio::test]
async fn long_histories_are_thinned_but_the_caption_keeps_the_real_figures() {
    let s = setup().await;
    let repo = SqlitePriceHistoryRepository::new(s.app.db.clone());
    // Half-hourly for three days; the price climbs 100 to 243.
    for i in 0..144 {
        let mut p = point(0, LinkSearchOutcome::Priced, Some(100.0 + f64::from(i)));
        p.recorded_at = now() - Duration::minutes(30 * (143 - i64::from(i)));
        repo.record(&p).await.unwrap();
    }
    let html = s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    let drawn = html.matches(['M', 'L']).count();
    assert!(drawn <= 100 + 2, "{drawn} points drawn");
    assert!(html.contains("100 to 243 ex, now 243"), "{html}");
}
