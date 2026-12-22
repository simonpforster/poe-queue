use async_trait::async_trait;
use sqlx::SqlitePool;

use poe_queue_application::port::outbound::RepoError;
use poe_queue_application::port::outbound::audit_repo::AuditRepository;
use poe_queue_domain::audit::entity::AuditEntry;
use poe_queue_domain::audit::value::{AuditAction, AuditEntryId};
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::user::value::UserId;

use super::{db_err, parse_db_string, parse_uuid};
use poe_queue_domain::time::to_db_string;

pub struct SqliteAuditRepository {
    pool: SqlitePool,
}

impl SqliteAuditRepository {
    #[must_use]
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl AuditRepository for SqliteAuditRepository {
    async fn append(&self, entry: &AuditEntry) -> Result<(), RepoError> {
        sqlx::query(
            "INSERT INTO audit_log (id, group_id, actor_id, action, details, created_at)
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(entry.id().as_uuid().to_string())
        .bind(entry.group_id().as_uuid().to_string())
        .bind(entry.actor_id().as_uuid().to_string())
        .bind(entry.action().to_string())
        .bind(entry.details())
        .bind(to_db_string(*entry.created_at()))
        .execute(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        Ok(())
    }

    async fn list_for_group(
        &self,
        group_id: &GroupId,
        limit: u32,
    ) -> Result<Vec<AuditEntry>, RepoError> {
        let rows = sqlx::query_as::<_, AuditRow>(
            "SELECT id, group_id, actor_id, action, details, created_at
             FROM audit_log WHERE group_id = ?
             ORDER BY created_at DESC, rowid DESC
             LIMIT ?",
        )
        .bind(group_id.as_uuid().to_string())
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;

        rows.into_iter()
            .map(|r| {
                let action: AuditAction = r.action.parse().map_err(RepoError::Database)?;
                Ok(AuditEntry::reconstitute(
                    AuditEntryId::from_uuid(parse_uuid(&r.id)?),
                    GroupId::from_uuid(parse_uuid(&r.group_id)?),
                    UserId::from_uuid(parse_uuid(&r.actor_id)?),
                    action,
                    r.details,
                    parse_db_string(&r.created_at)?,
                ))
            })
            .collect()
    }
}

#[derive(sqlx::FromRow)]
struct AuditRow {
    id: String,
    group_id: String,
    actor_id: String,
    action: String,
    details: Option<String>,
    created_at: String,
}
