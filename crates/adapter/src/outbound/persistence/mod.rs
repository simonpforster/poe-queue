pub mod audit_repo;
pub mod gem_price_repo;
pub mod group_repo;
pub mod item_repo;
pub mod league_repo;
pub mod queue_repo;
pub mod trade_link_price_repo;
pub mod user_repo;

use chrono::{DateTime, Utc};
use poe_queue_application::port::outbound::RepoError;

pub(crate) fn db_err(e: sqlx::Error) -> RepoError {
    RepoError::Database(e.to_string())
}

pub(crate) fn parse_uuid(s: &str) -> Result<uuid::Uuid, RepoError> {
    uuid::Uuid::parse_str(s).map_err(|e| RepoError::Database(format!("invalid uuid {s:?}: {e}")))
}

/// Timestamps are written as RFC 3339; SQLite's `datetime('now')` default
/// (`YYYY-MM-DD HH:MM:SS`, UTC) is accepted too.
pub(crate) fn parse_ts(s: &str) -> Result<DateTime<Utc>, RepoError> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .or_else(|_| {
            chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S").map(|n| n.and_utc())
        })
        .map_err(|e| RepoError::Database(format!("invalid timestamp {s:?}: {e}")))
}
