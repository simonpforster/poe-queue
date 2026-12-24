use std::collections::HashMap;

use async_trait::async_trait;
use sqlx::{AssertSqlSafe, SqliteConnection, SqlitePool};

use poe_queue_application::port::outbound::RepoError;
use poe_queue_application::port::outbound::group_repo::{GroupRepository, OverlayTarget};
use poe_queue_domain::group::entity::Group;
use poe_queue_domain::group::member::Membership;
use poe_queue_domain::group::overlay::{
    DEFAULT_OVERLAY_DEPTH, MAX_OVERLAY_DEPTH, MIN_OVERLAY_DEPTH, Overlay, OverlayDepth,
    OverlayLayout, OverlaySettings, OverlayTokenHash,
};
use poe_queue_domain::group::value::{GroupId, Role, Visibility};
use poe_queue_domain::league::League;
use poe_queue_domain::time::to_db_string;
use poe_queue_domain::user::value::UserId;

use super::{db_err, parse_db_string, parse_uuid, placeholders};

pub struct SqliteGroupRepository {
    pool: SqlitePool,
}

impl SqliteGroupRepository {
    #[must_use]
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }

    async fn find_one(&self, sql: &'static str, value: &str) -> Result<Option<Group>, RepoError> {
        let row = sqlx::query_as::<_, GroupRow>(sql)
            .bind(value)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| db_err(&e))?;
        match row {
            Some(row) => Ok(self.hydrate(vec![row]).await?.pop()),
            None => Ok(None),
        }
    }

    /// Load memberships for the given group rows in one query and build aggregates.
    async fn hydrate(&self, rows: Vec<GroupRow>) -> Result<Vec<Group>, RepoError> {
        if rows.is_empty() {
            return Ok(vec![]);
        }
        let in_list = placeholders(rows.len(), 0);
        let sql = format!(
            "SELECT group_id, user_id, role, joined_at FROM group_members
             WHERE group_id IN ({in_list}) ORDER BY joined_at"
        );
        let mut query = sqlx::query_as::<_, MemberRow>(AssertSqlSafe(sql));
        for row in &rows {
            query = query.bind(&row.id);
        }
        let member_rows = query.fetch_all(&self.pool).await.map_err(|e| db_err(&e))?;

        let mut members: HashMap<String, Vec<Membership>> = HashMap::new();
        for m in member_rows {
            let role: Role = m.role.parse().map_err(RepoError::Database)?;
            let membership = Membership::reconstitute(
                UserId::from_uuid(parse_uuid(&m.user_id)?),
                role,
                parse_db_string(&m.joined_at)?,
            );
            members.entry(m.group_id).or_default().push(membership);
        }

        rows.into_iter()
            .map(|r| {
                let visibility: Visibility = r.visibility.parse().map_err(RepoError::Database)?;
                let overlay = overlay_of(&r);
                Ok(Group::reconstitute(
                    GroupId::from_uuid(parse_uuid(&r.id)?),
                    r.name,
                    r.invite_code,
                    visibility,
                    league_of(&r.league)?,
                    members.remove(&r.id).unwrap_or_default(),
                    parse_db_string(&r.created_at)?,
                )
                .with_overlay(overlay))
            })
            .collect()
    }
}

#[async_trait]
impl GroupRepository for SqliteGroupRepository {
    async fn create(&self, group: &Group) -> Result<(), RepoError> {
        let id = group.id().as_uuid().to_string();
        let mut tx = self.pool.begin().await.map_err(|e| db_err(&e))?;

        sqlx::query(
            "INSERT INTO groups (id, name, invite_code, visibility, league, overlay_token_hash,
                    overlay_depth, overlay_layout, overlay_show_prices, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(group.name())
        .bind(group.invite_code())
        .bind(group.visibility().to_string())
        .bind(group.league().as_str())
        .bind(group.overlay_token_hash().map(OverlayTokenHash::as_str))
        .bind(i64::from(group.overlay_settings().depth.get()))
        .bind(group.overlay_settings().layout.to_string())
        .bind(group.overlay_settings().show_prices)
        .bind(to_db_string(*group.created_at()))
        .execute(&mut *tx)
        .await
        .map_err(|e| db_err(&e))?;
        insert_members(&mut tx, group).await?;

        tx.commit().await.map_err(|e| db_err(&e))
    }

    async fn save(&self, group: &Group) -> Result<(), RepoError> {
        let id = group.id().as_uuid().to_string();
        let mut tx = self.pool.begin().await.map_err(|e| db_err(&e))?;

        let updated = sqlx::query(
            "UPDATE groups SET name = ?, invite_code = ?, visibility = ?, league = ?,
                    overlay_token_hash = ?, overlay_depth = ?, overlay_layout = ?,
                    overlay_show_prices = ?
             WHERE id = ?",
        )
        .bind(group.name())
        .bind(group.invite_code())
        .bind(group.visibility().to_string())
        .bind(group.league().as_str())
        .bind(group.overlay_token_hash().map(OverlayTokenHash::as_str))
        .bind(i64::from(group.overlay_settings().depth.get()))
        .bind(group.overlay_settings().layout.to_string())
        .bind(group.overlay_settings().show_prices)
        .bind(&id)
        .execute(&mut *tx)
        .await
        .map_err(|e| db_err(&e))?;
        if updated.rows_affected() == 0 {
            return Err(RepoError::NotFound);
        }

        // Groups are small (2-6 members): replacing the member set is simplest.
        sqlx::query("DELETE FROM group_members WHERE group_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(&e))?;

        insert_members(&mut tx, group).await?;

        tx.commit().await.map_err(|e| db_err(&e))
    }

    async fn find_by_id(&self, id: &GroupId) -> Result<Option<Group>, RepoError> {
        self.find_one(
            "SELECT id, name, invite_code, visibility, league, overlay_token_hash, overlay_depth,
                    overlay_layout, overlay_show_prices, created_at FROM groups WHERE id = ?",
            &id.as_uuid().to_string(),
        )
        .await
    }

    async fn find_by_invite_code(&self, code: &str) -> Result<Option<Group>, RepoError> {
        self.find_one(
            "SELECT id, name, invite_code, visibility, league, overlay_token_hash, overlay_depth,
                    overlay_layout, overlay_show_prices, created_at FROM groups WHERE invite_code = ?",
            code,
        ).await
    }

    async fn overlay_by_token(
        &self,
        hash: &OverlayTokenHash,
    ) -> Result<Option<OverlayTarget>, RepoError> {
        let row = sqlx::query_as::<_, OverlayRow>(
            "SELECT id, league, overlay_depth, overlay_layout, overlay_show_prices,
                    (SELECT user_id FROM group_members
                     WHERE group_id = groups.id AND role = 'owner' LIMIT 1) AS owner_id
             FROM groups WHERE overlay_token_hash = ?",
        )
        .bind(hash.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        row.map(|r| {
            Ok(OverlayTarget {
                group_id: GroupId::from_uuid(parse_uuid(&r.id)?),
                league: league_of(&r.league)?,
                owner: UserId::from_uuid(parse_uuid(
                    &r.owner_id
                        .ok_or_else(|| RepoError::Database("group without an owner".into()))?,
                )?),
                settings: settings_of(r.overlay_depth, &r.overlay_layout, r.overlay_show_prices),
            })
        })
        .transpose()
    }

    async fn list_for_user(&self, user_id: &UserId) -> Result<Vec<Group>, RepoError> {
        let rows = sqlx::query_as::<_, GroupRow>(
            "SELECT g.id, g.name, g.invite_code, g.visibility, g.league, g.overlay_token_hash,
                    g.overlay_depth, g.overlay_layout, g.overlay_show_prices, g.created_at
             FROM groups g
             JOIN group_members gm ON gm.group_id = g.id
             WHERE gm.user_id = ?
             ORDER BY g.name COLLATE NOCASE",
        )
        .bind(user_id.as_uuid().to_string())
        .fetch_all(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        self.hydrate(rows).await
    }

    async fn delete(&self, id: &GroupId) -> Result<(), RepoError> {
        sqlx::query("DELETE FROM groups WHERE id = ?")
            .bind(id.as_uuid().to_string())
            .execute(&self.pool)
            .await
            .map_err(|e| db_err(&e))?;
        Ok(())
    }
}

async fn insert_members(conn: &mut SqliteConnection, group: &Group) -> Result<(), RepoError> {
    for m in group.members() {
        sqlx::query(
            "INSERT INTO group_members (group_id, user_id, role, joined_at)
             VALUES (?, ?, ?, ?)",
        )
        .bind(group.id().as_uuid().to_string())
        .bind(m.user_id().as_uuid().to_string())
        .bind(m.role().to_string())
        .bind(to_db_string(*m.joined_at()))
        .execute(&mut *conn)
        .await
        .map_err(|e| db_err(&e))?;
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct GroupRow {
    id: String,
    name: String,
    invite_code: String,
    visibility: String,
    league: String,
    overlay_token_hash: Option<String>,
    overlay_depth: i64,
    overlay_layout: String,
    overlay_show_prices: bool,
    created_at: String,
}

#[derive(sqlx::FromRow)]
struct OverlayRow {
    id: String,
    league: String,
    overlay_depth: i64,
    overlay_layout: String,
    overlay_show_prices: bool,
    owner_id: Option<String>,
}

/// Stored values outside what the form allows are read back as the nearest
/// valid one, so a bad row can't stop its group from loading.
fn overlay_of(row: &GroupRow) -> Overlay {
    Overlay {
        settings: settings_of(
            row.overlay_depth,
            &row.overlay_layout,
            row.overlay_show_prices,
        ),
        token_hash: row
            .overlay_token_hash
            .clone()
            .map(OverlayTokenHash::from_stored),
    }
}

fn settings_of(depth: i64, layout: &str, show_prices: bool) -> OverlaySettings {
    let depth =
        u8::try_from(depth.clamp(i64::from(MIN_OVERLAY_DEPTH), i64::from(MAX_OVERLAY_DEPTH)))
            .unwrap_or(DEFAULT_OVERLAY_DEPTH);
    OverlaySettings {
        depth: OverlayDepth::new(depth).unwrap_or_default(),
        layout: layout.parse().unwrap_or(OverlayLayout::Horizontal),
        show_prices,
    }
}

/// Groups from before leagues have '' until the default league is known and
/// assigned to them (see `ItemUseCase::prepare_leagues`). Until then they
/// show as Standard.
fn league_of(name: &str) -> Result<League, RepoError> {
    if name.is_empty() {
        return Ok(League::standard());
    }
    League::new(name).map_err(|e| RepoError::Database(format!("league {name:?}: {e}")))
}

#[derive(sqlx::FromRow)]
struct MemberRow {
    group_id: String,
    user_id: String,
    role: String,
    joined_at: String,
}
