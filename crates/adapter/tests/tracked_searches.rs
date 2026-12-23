//! The tracked search store (migration 014, ADR 0018).

mod support;

use poe_queue_adapter::outbound::persistence::tracked_search_repo::SqliteTrackedSearchRepository;
use poe_queue_application::port::outbound::tracked_search_repo::{
    SearchKind, TrackedSearchRepository,
};
use poe_queue_application::port::outbound::tracker::TrackerId;
use poe_queue_domain::time::{Duration, now};
use support::spawn;

const A: &str = "1e78fd4b61b6b51320a9c4d1aa774b54";
const B: &str = "2e78fd4b61b6b51320a9c4d1aa774b54";

fn link(subject: &str) -> (String, String) {
    ("Standard".into(), subject.into())
}

fn id(raw: &str) -> TrackerId {
    TrackerId::parse(raw).unwrap()
}

#[tokio::test]
async fn links_are_saved_read_back_and_replaced_by_key() {
    let app = spawn().await;
    let repo = SqliteTrackedSearchRepository::new(app.db.clone());
    let at = now() - Duration::hours(30);
    repo.save(SearchKind::Link, &link("a"), &id(A), at)
        .await
        .unwrap();
    repo.save(SearchKind::Link, &link("b"), &id(B), at)
        .await
        .unwrap();
    let mut all = repo.all(SearchKind::Link).await.unwrap();
    all.sort_by(|x, y| x.0.cmp(&y.0));
    assert_eq!(all.len(), 2);
    assert_eq!((&all[0].0, &all[0].1), (&link("a"), &id(A)));
    assert_eq!(all[0].2.unix_timestamp(), at.unix_timestamp());
    repo.save(SearchKind::Link, &link("a"), &id(B), now())
        .await
        .unwrap();
    let all = repo.all(SearchKind::Link).await.unwrap();
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|(k, i, _)| k == &link("a") && i == &id(B)));
}

#[tokio::test]
async fn forgetting_goes_by_key_and_leaves_a_shared_id_for_the_others() {
    let app = spawn().await;
    let repo = SqliteTrackedSearchRepository::new(app.db.clone());
    repo.save(SearchKind::Link, &link("a"), &id(A), now())
        .await
        .unwrap();
    repo.save(SearchKind::Link, &link("b"), &id(A), now())
        .await
        .unwrap();
    repo.forget(SearchKind::Link, &[link("a"), link("missing")])
        .await
        .unwrap();
    let all = repo.all(SearchKind::Link).await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].0, link("b"));
}

#[tokio::test]
async fn a_row_that_cannot_be_read_is_skipped() {
    let app = spawn().await;
    let repo = SqliteTrackedSearchRepository::new(app.db.clone());
    repo.save(SearchKind::Link, &link("good"), &id(A), now())
        .await
        .unwrap();
    for (subject, tracker_id, at) in [
        ("badid", "not an id", "2026-01-01 00:00:00"),
        ("badtime", B, "yesterday"),
    ] {
        sqlx::query(
            "INSERT INTO tracked_searches (kind, league, subject, tracker_id, registered_at)
             VALUES ('link', 'Standard', ?, ?, ?)",
        )
        .bind(subject)
        .bind(tracker_id)
        .bind(at)
        .execute(&app.db)
        .await
        .unwrap();
    }
    let all = repo.all(SearchKind::Link).await.unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].0, link("good"));
}

#[tokio::test]
async fn kinds_are_kept_apart() {
    let app = spawn().await;
    let repo = SqliteTrackedSearchRepository::new(app.db.clone());
    repo.save(SearchKind::Link, &link("a"), &id(A), now())
        .await
        .unwrap();
    repo.save(SearchKind::Gem, &link("a"), &id(B), now())
        .await
        .unwrap();
    let gems = repo.all(SearchKind::Gem).await.unwrap();
    assert_eq!(gems.len(), 1);
    assert_eq!(gems[0].1, id(B));
    repo.forget(SearchKind::Gem, &[link("a")]).await.unwrap();
    assert_eq!(repo.all(SearchKind::Gem).await.unwrap(), vec![]);
    assert_eq!(repo.all(SearchKind::Link).await.unwrap().len(), 1);
}

#[tokio::test]
async fn find_answers_for_the_asked_keys_of_the_asked_kind_only() {
    let app = spawn().await;
    let repo = SqliteTrackedSearchRepository::new(app.db.clone());
    repo.save(SearchKind::Link, &link("a"), &id(A), now())
        .await
        .unwrap();
    repo.save(SearchKind::Gem, &link("b"), &id(B), now())
        .await
        .unwrap();
    let found = repo
        .find(SearchKind::Link, &[link("a"), link("b"), link("c")])
        .await
        .unwrap();
    assert_eq!(found, [(link("a"), id(A))]);
    assert_eq!(repo.find(SearchKind::Link, &[]).await.unwrap(), []);
}
