//! The price history of an entry: read from a stand-in poe-trade-tracker and
//! from nothing else (ADR 0018), and the views its users make reported back.

mod support;

use reqwest::StatusCode;
use std::time::{Duration, Instant};
use support::tracker::{StubTracker, bucket};
use support::{TestApp, User, Via, between, spawn_with};

const LINK: &str = "https://www.pathofexile.com/trade2/search/poe2/Standard/H4sIAAAAAAAAA6tWKi5JLCktVrKqVsovKMnMz1OyUsrPy8nMS1Wq1VEqqSxIBQq4ZJYBBRT8i5KUagEn-4_fMgAAAA";
const TOKEN: &str = "tok_0123456789";
const SECRET: &str = "0123456789abcdef0123";

struct Setup {
    app: TestApp,
    tracker: StubTracker,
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

/// The app with the tracker's token and secret, or without them.
async fn setup_with(reporting: bool) -> Setup {
    let tracker = StubTracker::start().await;
    let url = tracker.url.clone();
    let app = spawn_with(|c| {
        c.tracker.url = Some(url);
        c.tracker.sync_interval = Duration::from_millis(100);
        if reporting {
            c.tracker.token = Some(TOKEN.into());
            c.tracker.client_key_secret = Some(SECRET.into());
        }
    })
    .await;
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
    let s = Setup {
        app,
        tracker,
        alice,
        group,
        linked,
        plain,
    };
    wait_registered(&s.app).await;
    s
}

async fn setup() -> Setup {
    setup_with(true).await
}

/// The sync registers the link with the tracker in the background.
async fn wait_registered(app: &TestApp) {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracked_searches")
            .fetch_one(&app.db)
            .await
            .unwrap();
        if n > 0 || Instant::now() > until {
            assert!(n > 0, "the link was never registered");
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// A week and a bit of history: 100, 120, none listed, 150, 180 exalted.
fn give_history(s: &Setup) {
    s.tracker.set_history(
        LINK,
        vec![
            bucket(180, Some(90.0), "priced"),
            bucket(60, Some(100.0), "priced"),
            bucket(30, Some(120.0), "priced"),
            bucket(20, None, "no_listings"),
            bucket(10, Some(150.0), "priced"),
            bucket(1, Some(180.0), "priced"),
        ],
    );
}

fn chart_url(s: &Setup, entry: &str) -> String {
    format!("/groups/{}/entries/{entry}/chart", s.group)
}

fn history_url(s: &Setup, entry: &str) -> String {
    format!("/groups/{}/entries/{entry}/history", s.group)
}

#[tokio::test]
async fn the_card_links_to_the_history_and_its_chart_comes_from_the_tracker() {
    let s = setup().await;
    give_history(&s);
    let board = s
        .app
        .page(&format!("/groups/{}", s.group), Some(&s.alice))
        .await;
    assert!(board.contains("Price history"), "{board}");
    assert!(!board.contains("<svg viewBox"), "the board draws no chart");

    let html = s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert!(html.contains("<svg"), "{html}");
    assert!(html.contains("100 to 180 ex, now 180"), "{html}");
    assert!(html.contains("24h"), "{html}");
    assert!(html.contains("50%"), "a day's change: {html}");
    assert!(html.contains("100%"), "a week's change: {html}");
    let reads = s.tracker.history_queries();
    assert_ne!(reads.len(), 0);
    assert!(reads.iter().all(|q| q["resolution"] == "1h"), "{reads:?}");

    let page = s
        .app
        .page(&history_url(&s, &s.linked), Some(&s.alice))
        .await;
    assert!(
        page.contains("<svg") && page.contains("Median (ex)"),
        "{page}"
    );
    assert!(
        page.contains(">180<") && page.contains("none listed"),
        "{page}"
    );
    let reads = s.tracker.history_queries();
    assert!(reads.iter().any(|q| q["resolution"] == "6h"), "{reads:?}");
}

#[tokio::test]
async fn a_price_worth_a_divine_is_charted_in_divine() {
    let s = setup().await;
    s.tracker.set_history(
        LINK,
        vec![
            bucket(30, Some(300.0), "priced"),
            bucket(1, Some(900.0), "priced"),
        ],
    );
    let html = s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert!(html.contains("1 to 3 div, now 3"), "{html}");
    let page = s
        .app
        .page(&history_url(&s, &s.linked), Some(&s.alice))
        .await;
    assert!(page.contains("Median (div)"), "{page}");
}

#[tokio::test]
async fn a_tracker_that_is_down_or_doesnt_know_the_search_gives_a_note() {
    let s = setup().await;
    give_history(&s);
    s.tracker.forget(LINK);
    let res = s.app.get(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let html = res.text().await.unwrap();
    assert!(html.contains("know this search"), "{html}");
    assert!(!html.contains("<svg"), "{html}");

    let s = setup().await;
    give_history(&s);
    s.tracker.go_down();
    let html = s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert!(html.contains("for now"), "{html}");
    let page = s
        .app
        .page(&history_url(&s, &s.linked), Some(&s.alice))
        .await;
    assert!(page.contains("for now"), "{page}");
    // The board never reads history, so it renders as ever.
    let board = s
        .app
        .page(&format!("/groups/{}", s.group), Some(&s.alice))
        .await;
    assert!(board.contains("Linked"), "{board}");
}

#[tokio::test]
async fn without_a_tracker_a_link_has_a_note_and_no_chart() {
    let app = spawn_with(|c| c.tracker.url = None).await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raid").await;
    let form = [("custom_name", "Linked"), ("trade_link", LINK)];
    app.post(
        &format!("/groups/{group}/entries"),
        Some(&alice),
        Via::Fixi,
        &form,
    )
    .await;
    let entry = entry_id(&app, "Linked").await;
    let html = app
        .page(
            &format!("/groups/{group}/entries/{entry}/chart"),
            Some(&alice),
        )
        .await;
    assert!(html.contains("No price service is set up"), "{html}");
}

#[tokio::test]
async fn entries_without_a_search_say_so() {
    let s = setup().await;
    let html = s.app.page(&chart_url(&s, &s.plain), Some(&s.alice)).await;
    assert!(html.contains("No trade search to chart"));
    let board = s
        .app
        .page(&format!("/groups/{}", s.group), Some(&s.alice))
        .await;
    assert_eq!(
        board.matches("Price history").count(),
        1,
        "only the link has one"
    );
}

#[tokio::test]
async fn charts_follow_the_group_page_access_rules() {
    let s = setup().await;
    give_history(&s);
    let bob = s.app.register("Bob", "bob@example.test").await;
    let other = s.app.create_group(&bob, "Elsewhere").await;
    for path in [chart_url(&s, &s.linked), history_url(&s, &s.linked)] {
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

async fn flushed(s: &Setup) -> Vec<serde_json::Value> {
    s.app
        .views
        .as_ref()
        .expect("views are reported")
        .flush()
        .await;
    s.tracker.views()
}

/// A board load queues keep-alives; these tests are about the views.
fn views_only(sent: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    sent.into_iter().filter(|v| v["kind"] == "view").collect()
}

#[tokio::test]
async fn looking_at_a_history_is_one_view_a_day_per_person() {
    let s = setup().await;
    give_history(&s);
    let id = StubTracker::id_of(LINK);
    for path in [chart_url(&s, &s.linked), history_url(&s, &s.linked)] {
        s.app.page(&path, Some(&s.alice)).await;
    }
    let sent = views_only(flushed(&s).await);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["id"], id);
    assert_eq!(sent[0]["kind"], "view");
    let client = sent[0]["client"].as_str().unwrap();
    assert!(
        client.len() == 32 && client.bytes().all(|b| b.is_ascii_hexdigit()),
        "{client}"
    );
    assert!(
        !client.contains(&s.alice.cookie),
        "the key says nothing of the user"
    );
    assert_eq!(s.tracker.view_tokens(), [Some(format!("Bearer {TOKEN}"))]);

    // The same person again the same day sends nothing; another person does.
    s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert_eq!(views_only(flushed(&s).await).len(), 1);
    let bob = s.app.register("Bob", "bob@example.test").await;
    let code = s.app.invite_code(&s.alice, &s.group).await;
    s.app.join(&bob, &code).await;
    s.app.page(&chart_url(&s, &s.linked), Some(&bob)).await;
    let sent = views_only(flushed(&s).await);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_ne!(sent[0]["client"], sent[1]["client"]);
}

#[tokio::test]
async fn nobody_who_may_not_look_and_nobody_signed_out_is_a_view() {
    let s = setup().await;
    give_history(&s);
    let bob = s.app.register("Bob", "bob@example.test").await;
    for viewer in [None, Some(&bob)] {
        let res = s.app.get(&chart_url(&s, &s.linked), viewer).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }
    assert_eq!(views_only(flushed(&s).await).len(), 0);
    // Even on a public group a visitor without an account is no client.
    s.app
        .post(
            &format!("/groups/{}/visibility", s.group),
            Some(&s.alice),
            Via::Page,
            &[("visibility", "public")],
        )
        .await;
    s.app.page(&chart_url(&s, &s.linked), None).await;
    assert_eq!(views_only(flushed(&s).await).len(), 0);
}

#[tokio::test]
async fn a_board_load_is_a_keepalive_for_its_links_once_a_day() {
    let s = setup().await;
    let board = format!("/groups/{}", s.group);
    s.app.page(&board, Some(&s.alice)).await;
    s.app.page(&board, Some(&s.alice)).await;
    // Spawned after the page is sent: give it a moment.
    let until = Instant::now() + Duration::from_secs(5);
    let sent = loop {
        let sent = flushed(&s).await;
        if !sent.is_empty() || Instant::now() > until {
            break sent;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["kind"], "keepalive");
    assert_eq!(sent[0]["id"], StubTracker::id_of(LINK));
    // A visitor without an account keeps nothing alive.
    s.app
        .post(
            &format!("/groups/{}/visibility", s.group),
            Some(&s.alice),
            Via::Page,
            &[("visibility", "public")],
        )
        .await;
    s.app.page(&board, None).await;
    // A person who is signed in follows; theirs is the only report added.
    let bob = s.app.register("Bob", "bob@example.test").await;
    let code = s.app.invite_code(&s.alice, &s.group).await;
    s.app.join(&bob, &code).await;
    let until = Instant::now() + Duration::from_secs(5);
    let sent = loop {
        s.app.page(&board, Some(&bob)).await;
        let sent = flushed(&s).await;
        if sent.len() >= 2 || Instant::now() > until {
            break sent;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    assert_eq!(sent.len(), 2, "{sent:?}");
}

const GEM_ID: &str = "2a78fd4b61b6b51320a9c4d1aa774b54";

/// A 21/20 gem entry whose search the tracker already knows.
async fn add_gem(s: &Setup) {
    s.app
        .add_entry(&s.alice, &s.group, "Spark 21/20", false)
        .await;
    sqlx::query(
        "INSERT INTO tracked_searches (kind, league, subject, tracker_id, registered_at)
         VALUES ('gem', 'Standard', 'spark', ?, '2026-01-01T00:00:00Z')",
    )
    .bind(GEM_ID)
    .execute(&s.app.db)
    .await
    .unwrap();
}

/// The ids kept alive, once `n` have arrived.
async fn keepalive_ids(s: &Setup, n: usize) -> Vec<String> {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let mut ids: Vec<String> = flushed(s)
            .await
            .iter()
            .filter(|v| v["kind"] == "keepalive")
            .map(|v| v["id"].as_str().unwrap().to_string())
            .collect();
        if ids.len() >= n || Instant::now() > until {
            ids.sort();
            return ids;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

#[tokio::test]
async fn a_board_load_keeps_a_gem_entrys_search_alive_with_the_links() {
    let s = setup().await;
    add_gem(&s).await;
    let board = format!("/groups/{}", s.group);
    s.app.page(&board, Some(&s.alice)).await;
    s.app.page(&board, Some(&s.alice)).await;
    let ids = keepalive_ids(&s, 2).await;
    assert_eq!(ids, sorted(vec![StubTracker::id_of(LINK), GEM_ID.into()]));
}

#[tokio::test]
async fn without_a_token_and_secret_no_views_are_reported_and_charts_still_draw() {
    let s = setup_with(false).await;
    give_history(&s);
    assert!(s.app.views.is_none());
    let html = s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert!(html.contains("<svg"), "{html}");
    s.app
        .page(&format!("/groups/{}", s.group), Some(&s.alice))
        .await;
    assert_eq!(s.tracker.views().len(), 0);
}

const SECOND_LINK: &str = "https://www.pathofexile.com/trade2/search/poe2/Standard/SecondSearchZz";

/// A second link entry, registered with the tracker.
async fn add_second(s: &Setup) {
    let form = [("custom_name", "Second"), ("trade_link", SECOND_LINK)];
    s.app
        .post(
            &format!("/groups/{}/entries", s.group),
            Some(&s.alice),
            Via::Fixi,
            &form,
        )
        .await;
    let until = Instant::now() + Duration::from_secs(10);
    while Instant::now() < until {
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM tracked_searches")
            .fetch_one(&s.app.db)
            .await
            .unwrap();
        if n >= 2 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the second link was never registered");
}

async fn purchase(s: &Setup, entry: &str) {
    let res = s
        .app
        .post(
            &format!("/groups/{}/entries/{entry}/purchase", s.group),
            Some(&s.alice),
            Via::Fixi,
            &[],
        )
        .await;
    assert!(res.status().is_success(), "{}", res.status());
}

#[tokio::test]
async fn a_bought_entry_keeps_its_chart_and_is_never_kept_alive() {
    let s = setup().await;
    add_second(&s).await;
    give_history(&s);
    purchase(&s, &s.linked).await;
    // Its chart still comes from the tracker, and looking at it is a view.
    let html = s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert!(html.contains("100 to 180"), "{html}");
    let board = format!("/groups/{}", s.group);
    let page = s.app.page(&board, Some(&s.alice)).await;
    assert!(
        page.matches("Price history").count() >= 2,
        "both keep a link"
    );
    // The board's keep-alives are for the queued link alone; both come from
    // one task, so once that one has arrived the bought one is not coming.
    let until = Instant::now() + Duration::from_secs(5);
    let sent = loop {
        let sent = flushed(&s).await;
        if sent.iter().any(|v| v["kind"] == "keepalive") || Instant::now() > until {
            break sent;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    let kept: Vec<_> = sent.iter().filter(|v| v["kind"] == "keepalive").collect();
    assert_eq!(kept.len(), 1, "{sent:?}");
    assert_eq!(kept[0]["id"], StubTracker::id_of(SECOND_LINK));
    let seen: Vec<_> = sent.iter().filter(|v| v["kind"] == "view").collect();
    assert_eq!(seen.len(), 1, "{sent:?}");
    assert_eq!(seen[0]["id"], StubTracker::id_of(LINK));
}

#[tokio::test]
async fn when_the_divine_read_fails_the_chart_is_in_exalted() {
    let s = setup().await;
    s.tracker.set_history(
        LINK,
        vec![
            bucket(30, Some(600.0), "priced"),
            bucket(1, Some(900.0), "priced"),
        ],
    );
    s.tracker.divine_goes_down();
    let html = s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert!(html.contains("600 to 900 ex, now 900"), "{html}");
    let page = s
        .app
        .page(&history_url(&s, &s.linked), Some(&s.alice))
        .await;
    assert!(page.contains("Median (ex)"), "{page}");
}

#[tokio::test]
async fn when_only_the_exalted_read_fails_a_cheap_history_shows_in_divine() {
    let s = setup().await;
    s.tracker.set_history(
        LINK,
        vec![
            bucket(30, Some(90.0), "priced"),
            bucket(1, Some(150.0), "priced"),
        ],
    );
    s.tracker.base_goes_down();
    let html = s.app.page(&chart_url(&s, &s.linked), Some(&s.alice)).await;
    assert!(html.contains("0.3 to 0.5 div, now 0.5"), "{html}");
}

#[tokio::test]
async fn an_open_overlay_is_a_board_view_by_the_owner_once_a_day() {
    let s = setup().await;
    add_gem(&s).await;
    let page = s
        .app
        .post(
            &format!("/groups/{}/overlay/enable", s.group),
            Some(&s.alice),
            Via::Page,
            &[],
        )
        .await
        .text()
        .await
        .unwrap();
    let link = between(&page, r#"id="overlay-link" readonly value=""#, "\"");
    // No session: the overlay is opened by its link alone, twice.
    s.app.page(link, None).await;
    s.app.page(link, None).await;

    let ids = keepalive_ids(&s, 2).await;
    assert_eq!(ids, sorted(vec![StubTracker::id_of(LINK), GEM_ID.into()]));

    // The owner's own board load is the same client and search: nothing new.
    let board = format!("/groups/{}", s.group);
    s.app.page(&board, Some(&s.alice)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(flushed(&s).await.len(), 2, "the key is the owner's");
}
