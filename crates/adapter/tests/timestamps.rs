//! Rows written before and after the date-time library swap must sort and
//! compare as one series, because SQL compares the stored text.

mod support;

use poe_queue_domain::time::{parse_db_string, to_db_string};
use support::spawn;

/// Text as the chrono-based writer produced it.
const OLD_ROWS: [(&str, &str); 3] = [
    ("old whole", "2026-03-01T00:00:00+00:00"),
    ("old nanos", "2026-03-01T00:00:00.123456789+00:00"),
    ("old at cutoff", "2026-03-02T00:00:00+00:00"),
];

/// Instants as the current writer stores them.
const NEW_ROWS: [(&str, &str); 2] = [
    ("new millis", "2026-03-01T00:00:00.500Z"),
    ("new just after cutoff", "2026-03-02T00:00:00.000000001Z"),
];

async fn mixed_rows() -> support::TestApp {
    let app = spawn().await;
    let new = NEW_ROWS.map(|(name, at)| (name, to_db_string(parse_db_string(at).unwrap())));
    let old = OLD_ROWS.map(|(name, at)| (name, at.to_string()));
    for (name, at) in old.into_iter().chain(new) {
        sqlx::query(
            "INSERT INTO tracked_searches (kind, league, subject, tracker_id, registered_at)
             VALUES ('link', 'Standard', ?, ?, ?)",
        )
        .bind(name)
        .bind(name)
        .bind(at)
        .execute(&app.db)
        .await
        .unwrap();
    }
    app
}

async fn names(app: &support::TestApp) -> Vec<String> {
    sqlx::query_scalar("SELECT subject FROM tracked_searches ORDER BY registered_at")
        .fetch_all(&app.db)
        .await
        .unwrap()
}

#[tokio::test]
async fn old_and_new_rows_sort_in_time_order() {
    let app = mixed_rows().await;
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
