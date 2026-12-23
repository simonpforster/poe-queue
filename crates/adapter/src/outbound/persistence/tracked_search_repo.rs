use async_trait::async_trait;
use sqlx::SqlitePool;

use poe_queue_application::port::outbound::RepoError;
use poe_queue_application::port::outbound::tracked_search_repo::{
    SearchKey, SearchKind, TrackedSearchRepository,
};
use poe_queue_application::port::outbound::tracker::TrackerId;
use poe_queue_domain::time::{Timestamp, to_db_string};

use super::{db_err, parse_db_string};

pub struct SqliteTrackedSearchRepository {
    pool: SqlitePool,
}

impl SqliteTrackedSearchRepository {
    #[must_use]
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl TrackedSearchRepository for SqliteTrackedSearchRepository {
    async fn all(
        &self,
        kind: SearchKind,
    ) -> Result<Vec<(SearchKey, TrackerId, Timestamp)>, RepoError> {
        let rows = sqlx::query_as::<_, (String, String, String, String)>(
            "SELECT league, subject, tracker_id, registered_at FROM tracked_searches
             WHERE kind = ?",
        )
        .bind(kind.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        // A row that isn't readable is skipped: it is registered again.
        Ok(rows
            .into_iter()
            .filter_map(|(league, subject, id, at)| {
                Some((
                    (league, subject),
                    TrackerId::parse(&id)?,
                    parse_db_string(&at).ok()?,
                ))
            })
            .collect())
    }

    async fn find(
        &self,
        kind: SearchKind,
        keys: &[SearchKey],
    ) -> Result<Vec<(SearchKey, TrackerId)>, RepoError> {
        let mut found = Vec::new();
        for (league, subject) in keys {
            let id: Option<String> = sqlx::query_scalar(
                "SELECT tracker_id FROM tracked_searches
                 WHERE kind = ? AND league = ? AND subject = ?",
            )
            .bind(kind.as_str())
            .bind(league)
            .bind(subject)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| db_err(&e))?;
            if let Some(id) = id.as_deref().and_then(TrackerId::parse) {
                found.push(((league.clone(), subject.clone()), id));
            }
        }
        Ok(found)
    }

    async fn save(
        &self,
        kind: SearchKind,
        link: &SearchKey,
        id: &TrackerId,
        at: Timestamp,
    ) -> Result<(), RepoError> {
        sqlx::query(
            "INSERT INTO tracked_searches (kind, league, subject, tracker_id, registered_at)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(kind, league, subject) DO UPDATE SET
                 tracker_id = excluded.tracker_id, registered_at = excluded.registered_at",
        )
        .bind(kind.as_str())
        .bind(&link.0)
        .bind(&link.1)
        .bind(id.as_str())
        .bind(to_db_string(at))
        .execute(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        Ok(())
    }

    async fn forget(&self, kind: SearchKind, links: &[SearchKey]) -> Result<(), RepoError> {
        let mut tx = self.pool.begin().await.map_err(|e| db_err(&e))?;
        for (league, subject) in links {
            sqlx::query(
                "DELETE FROM tracked_searches WHERE kind = ? AND league = ? AND subject = ?",
            )
            .bind(kind.as_str())
            .bind(league)
            .bind(subject)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(&e))?;
        }
        tx.commit().await.map_err(|e| db_err(&e))
    }
}
