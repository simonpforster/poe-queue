//! Rows written before and after the date-time library swap must sort and
//! compare as one series, because SQL compares the stored text.

mod support;

use poe_queue_adapter::outbound::persistence::gem_price_repo::SqliteGemPriceRepository;
use poe_queue_application::port::outbound::gem_price_repo::{GemPriceRecord, GemPriceRepository};
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::league::League;
use poe_queue_domain::time::parse_db_string;
use support::spawn;

/// Text as the chrono-based writer produced it.
const OLD_ROWS: [(&str, &str); 3] = [
    ("old whole", "2026-03-01T00:00:00+00:00"),
    ("old nanos", "2026-03-01T00:00:00.123456789+00:00"),
    ("old at cutoff", "2026-03-02T00:00:00+00:00"),
];

/// Instants written through the repository, so by the current writer.
const NEW_ROWS: [(&str, &str); 2] = [
    ("new millis", "2026-03-01T00:00:00.500Z"),
    ("new just after cutoff", "2026-03-02T00:00:00.000000001Z"),
];

async fn mixed_rows() -> (support::TestApp, SqliteGemPriceRepository) {
    let app = spawn().await;
    for (name, at) in OLD_ROWS {
        sqlx::query(
            "INSERT INTO gem_prices (league, gem, name, known, listings, search_url, fetched_at)
             VALUES ('Standard', ?, ?, 0, 0, '', ?)",
        )
        .bind(name)
        .bind(name)
        .bind(at)
        .execute(&app.db)
        .await
        .unwrap();
    }
    let repo = SqliteGemPriceRepository::new(app.db.clone());
    for (name, at) in NEW_ROWS {
        repo.save(&GemPriceRecord {
            league: League::standard(),
            target: GemTarget::new(name).unwrap(),
            known: false,
            kind: None,
            price_exalted: None,
            listings: 0,
            search_url: String::new(),
            icon: None,
            fetched_at: parse_db_string(at).unwrap(),
        })
        .await
        .unwrap();
    }
    (app, repo)
}

async fn names(app: &support::TestApp) -> Vec<String> {
    sqlx::query_scalar("SELECT name FROM gem_prices ORDER BY fetched_at")
        .fetch_all(&app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn old_and_new_rows_sort_in_time_order() {
    let (app, _repo) = mixed_rows().await;
    assert_eq!(
        names(&app).await,
        [
            "old whole",
            "old nanos",
            "new millis",
            "old at cutoff",
            "new just after cutoff"
        ]
    );
}

#[tokio::test]
async fn cleanup_compares_old_and_new_rows_against_a_new_cutoff() {
    let (app, repo) = mixed_rows().await;
    repo.delete_unknown_before(parse_db_string("2026-03-02T00:00:00Z").unwrap())
        .await
        .unwrap();
    assert_eq!(
        names(&app).await,
        ["old at cutoff", "new just after cutoff"]
    );
}
