pub mod audit_repo;
pub mod gem_price_repo;
pub mod group_repo;
pub mod item_repo;
pub mod league_repo;
pub mod price_history_repo;
pub mod queue_repo;
pub mod tracked_search_repo;
pub mod trade_link_price_repo;
pub mod user_repo;

use poe_queue_application::port::outbound::RepoError;
use poe_queue_domain::time::Timestamp;

pub(crate) fn db_err(e: &sqlx::Error) -> RepoError {
    RepoError::Database(e.to_string())
}

pub(crate) fn parse_uuid(s: &str) -> Result<uuid::Uuid, RepoError> {
    uuid::Uuid::parse_str(s).map_err(|e| RepoError::Database(format!("invalid uuid {s:?}: {e}")))
}

pub(crate) fn parse_db_string(s: &str) -> Result<Timestamp, RepoError> {
    poe_queue_domain::time::parse_db_string(s)
        .map_err(|e| RepoError::Database(format!("invalid timestamp {s:?}: {e}")))
}

/// `?{offset+1},…,?{offset+n}` for an `IN (…)` list. Only placeholders reach
/// the SQL text; the caller binds the values.
pub(crate) fn placeholders(n: usize, offset: usize) -> String {
    (offset + 1..=offset + n)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::placeholders;

    #[test]
    fn placeholders_are_numbered_after_the_offset() {
        assert_eq!(placeholders(3, 0), "?1,?2,?3");
        assert_eq!(placeholders(2, 1), "?2,?3");
        assert_eq!(placeholders(0, 4), "");
    }
}
