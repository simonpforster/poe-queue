use async_trait::async_trait;
use sqlx::SqlitePool;

use poe_queue_application::port::outbound::RepoError;
use poe_queue_application::port::outbound::queue_repo::QueueRepository;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::item::value::PoeItemId;
use poe_queue_domain::league::League;
use poe_queue_domain::queue::aggregate::GroupQueue;
use poe_queue_domain::queue::entity::{QueueItem, QueueItemRecord};
use poe_queue_domain::queue::value::{Position, QueueItemId, QueueStatus};
use poe_queue_domain::time::to_db_string;
use poe_queue_domain::user::value::UserId;

use super::{db_err, parse_db_string, parse_uuid};

pub struct SqliteQueueRepository {
    pool: SqlitePool,
}

impl SqliteQueueRepository {
    #[must_use]
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    async fn write_icons(
        &self,
        sql: &'static str,
        icons: &[(QueueItemId, ItemIcon)],
    ) -> Result<(), RepoError> {
        let mut tx = self.pool.begin().await.map_err(|e| db_err(&e))?;
        for (id, icon) in icons {
            sqlx::query(sql)
                .bind(icon.as_str())
                .bind(id.as_uuid().to_string())
                .execute(&mut *tx)
                .await
                .map_err(|e| db_err(&e))?;
        }
        tx.commit().await.map_err(|e| db_err(&e))
    }
}

#[async_trait]
impl QueueRepository for SqliteQueueRepository {
    async fn open_custom_names(&self) -> Result<Vec<(League, String)>, RepoError> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT DISTINCT g.league, q.custom_name
             FROM queue_items q JOIN groups g ON g.id = q.group_id
             WHERE q.custom_name IS NOT NULL AND q.status IN ('queued', 'staged')",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        // Groups from before leagues (league '') get one on startup; skip them.
        Ok(rows
            .into_iter()
            .filter_map(|(league, name)| Some((League::new(&league).ok()?, name)))
            .collect())
    }

    async fn open_trade_links(&self) -> Result<Vec<String>, RepoError> {
        sqlx::query_scalar(
            "SELECT DISTINCT trade_link FROM queue_items
             WHERE trade_link IS NOT NULL AND status IN ('queued', 'staged')",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| db_err(&e))
    }

    async fn load(&self, group_id: &GroupId) -> Result<Vec<QueueItem>, RepoError> {
        let rows = sqlx::query_as::<_, QueueRow>(
            "SELECT id, group_id, poe_item_id, custom_name, trade_link, position, status,
                    added_by, notes, icon_url, created_at, updated_at
             FROM queue_items WHERE group_id = ?",
        )
        .bind(group_id.as_uuid().to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        rows.into_iter().map(QueueRow::into_entity).collect()
    }

    async fn find_entry(
        &self,
        group_id: &GroupId,
        entry: &QueueItemId,
    ) -> Result<Option<QueueItem>, RepoError> {
        sqlx::query_as::<_, QueueRow>(
            "SELECT id, group_id, poe_item_id, custom_name, trade_link, position, status,
                    added_by, notes, icon_url, created_at, updated_at
             FROM queue_items WHERE group_id = ? AND id = ?",
        )
        .bind(group_id.as_uuid().to_string())
        .bind(entry.as_uuid().to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| db_err(&e))?
        .map(QueueRow::into_entity)
        .transpose()
    }

    async fn all_entries(&self) -> Result<Vec<(League, QueueItem)>, RepoError> {
        let rows = sqlx::query_as::<_, LeagueQueueRow>(
            "SELECT g.league, q.id, q.group_id, q.poe_item_id, q.custom_name, q.trade_link,
                    q.position, q.status, q.added_by, q.notes, q.icon_url, q.created_at,
                    q.updated_at
             FROM queue_items q JOIN groups g ON g.id = q.group_id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        with_leagues(rows)
    }

    async fn custom_entries_needing_picture_containing(
        &self,
        needle: &str,
    ) -> Result<Vec<(League, QueueItem)>, RepoError> {
        let rows = sqlx::query_as::<_, LeagueQueueRow>(
            "SELECT g.league, q.id, q.group_id, q.poe_item_id, q.custom_name, q.trade_link,
                    q.position, q.status, q.added_by, q.notes, q.icon_url, q.created_at,
                    q.updated_at
             FROM queue_items q JOIN groups g ON g.id = q.group_id
             WHERE q.poe_item_id IS NULL
               AND (q.status IN ('queued', 'staged') OR q.icon_url IS NULL OR q.icon_url = '')
               AND (instr(lower(q.custom_name), lower(?1)) > 0
                    OR instr(lower(q.trade_link), lower(?1)) > 0)",
        )
        .bind(needle)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        with_leagues(rows)
    }

    async fn remember_icons(&self, icons: &[(QueueItemId, ItemIcon)]) -> Result<(), RepoError> {
        self.write_icons("UPDATE queue_items SET icon_url = ? WHERE id = ?", icons)
            .await
    }

    async fn remember_found_icons(
        &self,
        icons: &[(QueueItemId, ItemIcon)],
    ) -> Result<(), RepoError> {
        self.write_icons(
            "UPDATE queue_items SET icon_url = ? WHERE id = ?
               AND (status IN ('queued', 'staged') OR icon_url IS NULL OR icon_url = '')",
            icons,
        )
        .await
    }

    async fn save(&self, queue: &GroupQueue) -> Result<(), RepoError> {
        let group_id = queue.group_id().as_uuid().to_string();
        let mut tx = self.pool.begin().await.map_err(|e| db_err(&e))?;

        for id in queue.removed() {
            sqlx::query("DELETE FROM queue_items WHERE id = ? AND group_id = ?")
                .bind(id.as_uuid().to_string())
                .bind(&group_id)
                .execute(&mut *tx)
                .await
                .map_err(|e| db_err(&e))?;
        }

        // Queues are small, so writing every entry is simpler than diffing and
        // keeps all positions consistent in one transaction.
        for e in queue.entries() {
            sqlx::query(
                "INSERT INTO queue_items (id, group_id, poe_item_id, custom_name, trade_link,
                     position, status, added_by, notes, created_at, updated_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(id) DO UPDATE SET
                     custom_name = excluded.custom_name,
                     trade_link = excluded.trade_link,
                     position = excluded.position,
                     status = excluded.status,
                     notes = excluded.notes,
                     updated_at = excluded.updated_at
                 WHERE queue_items.group_id = excluded.group_id",
            )
            .bind(e.id().as_uuid().to_string())
            .bind(&group_id)
            .bind(e.poe_item_id().map(|i| i.as_uuid().to_string()))
            .bind(e.custom_name())
            .bind(e.trade_link())
            .bind(
                e.position()
                    .map(poe_queue_domain::queue::value::Position::as_i32),
            )
            .bind(e.status().to_string())
            .bind(e.added_by().as_uuid().to_string())
            .bind(e.notes())
            .bind(to_db_string(*e.created_at()))
            .bind(to_db_string(*e.updated_at()))
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(&e))?;
        }

        tx.commit().await.map_err(|e| db_err(&e))
    }
}

/// Groups without a league yet are skipped, as in `open_custom_names`.
fn with_leagues(rows: Vec<LeagueQueueRow>) -> Result<Vec<(League, QueueItem)>, RepoError> {
    rows.into_iter()
        .filter_map(|r| Some((League::new(&r.league).ok()?, r.entry)))
        .map(|(league, row)| Ok((league, row.into_entity()?)))
        .collect()
}

#[derive(sqlx::FromRow)]
struct LeagueQueueRow {
    league: String,
    #[sqlx(flatten)]
    entry: QueueRow,
}

#[derive(sqlx::FromRow)]
struct QueueRow {
    id: String,
    group_id: String,
    poe_item_id: Option<String>,
    custom_name: Option<String>,
    trade_link: Option<String>,
    position: Option<i32>,
    status: String,
    added_by: String,
    notes: Option<String>,
    icon_url: Option<String>,
    created_at: String,
    updated_at: String,
}

impl QueueRow {
    fn into_entity(self) -> Result<QueueItem, RepoError> {
        let status: QueueStatus = self.status.parse().map_err(RepoError::Database)?;
        Ok(QueueItem::reconstitute(QueueItemRecord {
            id: QueueItemId::from_uuid(parse_uuid(&self.id)?),
            group_id: GroupId::from_uuid(parse_uuid(&self.group_id)?),
            poe_item_id: self
                .poe_item_id
                .as_deref()
                .map(parse_uuid)
                .transpose()?
                .map(PoeItemId::from_uuid),
            custom_name: self.custom_name,
            trade_link: self.trade_link,
            position: self.position.map(Position::new),
            status,
            added_by: UserId::from_uuid(parse_uuid(&self.added_by)?),
            notes: self.notes,
            icon: self.icon_url.as_deref().and_then(ItemIcon::parse),
            created_at: parse_db_string(&self.created_at)?,
            updated_at: parse_db_string(&self.updated_at)?,
        }))
    }
}
