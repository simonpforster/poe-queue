use std::collections::HashMap;

use async_trait::async_trait;
use sqlx::SqlitePool;

use poe_queue_application::port::outbound::RepoError;
use poe_queue_application::port::outbound::gem_kind_repo::GemKindRepository;
use poe_queue_domain::crafting::gem::{GemKind, GemTarget};

use super::{db_err, placeholders};

pub struct SqliteGemKindRepository {
    pool: SqlitePool,
}

impl SqliteGemKindRepository {
    #[must_use]
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl GemKindRepository for SqliteGemKindRepository {
    async fn find_many(
        &self,
        targets: &[GemTarget],
    ) -> Result<HashMap<String, GemKind>, RepoError> {
        if targets.is_empty() {
            return Ok(HashMap::new());
        }
        let in_list = placeholders(targets.len(), 0);
        let mut query = sqlx::query_as::<_, (String, String)>(sqlx::AssertSqlSafe(format!(
            "SELECT gem, kind FROM gem_kinds WHERE gem IN ({in_list})"
        )));
        for t in targets {
            query = query.bind(t.key());
        }
        let rows = query.fetch_all(&self.pool).await.map_err(|e| db_err(&e))?;
        Ok(rows
            .into_iter()
            .filter_map(|(gem, kind)| Some((gem, GemKind::parse(&kind)?)))
            .collect())
    }

    async fn save(&self, target: &GemTarget, kind: GemKind) -> Result<(), RepoError> {
        sqlx::query(
            "INSERT INTO gem_kinds (gem, kind) VALUES (?, ?)
             ON CONFLICT (gem) DO UPDATE SET kind = excluded.kind",
        )
        .bind(target.key())
        .bind(kind.as_str())
        .execute(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        Ok(())
    }
}
