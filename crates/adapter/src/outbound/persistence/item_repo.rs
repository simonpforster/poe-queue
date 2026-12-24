use std::collections::HashMap;

use async_trait::async_trait;
use poe_queue_domain::time::{Timestamp, to_db_string};
use sqlx::SqlitePool;

use poe_queue_application::port::outbound::RepoError;
use poe_queue_application::port::outbound::item_repo::ItemRepository;
use poe_queue_domain::item::entity::{PoeItem, PoeItemRecord};
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::item::value::{PoeItemId, Price};
use poe_queue_domain::league::League;

use super::{db_err, parse_db_string, parse_uuid, placeholders};

/// Item columns plus its price in the league bound as `?1`.
const SELECT: &str = "SELECT i.id, i.api_id, i.name, i.base_type, i.category, i.icon_url,
                             i.is_currency, i.cached_at, i.catalogue_id,
                             p.price_exalted, p.updated_at AS price_updated_at
                      FROM poe_items i
                      LEFT JOIN item_prices p ON p.poe_item_id = i.id AND p.league = ?1";

pub struct SqliteItemRepository {
    pool: SqlitePool,
}

impl SqliteItemRepository {
    #[must_use]
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

/// Longer than any item name. SQLite refuses LIKE patterns over 50,000 bytes.
const MAX_QUERY_CHARS: usize = 100;

/// Whether an item name could contain `query`. Control characters never appear
/// in names, and SQLite ends a pattern at a NUL, which would match everything.
fn is_searchable(query: &str) -> bool {
    query.chars().count() <= MAX_QUERY_CHARS && !query.contains(char::is_control)
}

/// Escape LIKE wildcards in user input (used with `ESCAPE '\'`).
fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

#[async_trait]
impl ItemRepository for SqliteItemRepository {
    async fn upsert_catalogue(
        &self,
        league: &League,
        items: &[PoeItem],
    ) -> Result<usize, RepoError> {
        let mut tx = self.pool.begin().await.map_err(|e| db_err(&e))?;
        for item in items {
            // Existing items keep their id; RETURNING gives whichever id is stored.
            let id: String = sqlx::query_scalar(
                "INSERT INTO poe_items (id, api_id, name, base_type, category, icon_url,
                     is_currency, cached_at, catalogue_id)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(api_id) DO UPDATE SET
                     name = excluded.name,
                     base_type = excluded.base_type,
                     category = excluded.category,
                     icon_url = COALESCE(NULLIF(excluded.icon_url, ''), poe_items.icon_url),
                     is_currency = excluded.is_currency,
                     cached_at = excluded.cached_at,
                     catalogue_id = COALESCE(excluded.catalogue_id, poe_items.catalogue_id)
                 RETURNING id",
            )
            .bind(item.id().as_uuid().to_string())
            .bind(item.api_id())
            .bind(item.name())
            .bind(item.base_type())
            .bind(item.category())
            .bind(item.icon_url())
            .bind(item.is_currency())
            .bind(to_db_string(*item.cached_at()))
            .bind(item.catalogue_id())
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| db_err(&e))?;

            match (item.current_price(), item.last_price_update()) {
                (Some(price), Some(at)) => {
                    sqlx::query(
                        "INSERT INTO item_prices (poe_item_id, league, price_exalted, updated_at)
                         VALUES (?, ?, ?, ?)
                         ON CONFLICT(poe_item_id, league) DO UPDATE SET
                             price_exalted = excluded.price_exalted,
                             updated_at = excluded.updated_at",
                    )
                    .bind(&id)
                    .bind(league.as_str())
                    .bind(price.amount)
                    .bind(to_db_string(*at))
                    .execute(&mut *tx)
                    .await
                    .map_err(|e| db_err(&e))?;
                }
                // No longer priced in this league: drop the old price.
                _ => {
                    sqlx::query("DELETE FROM item_prices WHERE poe_item_id = ? AND league = ?")
                        .bind(&id)
                        .bind(league.as_str())
                        .execute(&mut *tx)
                        .await
                        .map_err(|e| db_err(&e))?;
                }
            }
        }
        tx.commit().await.map_err(|e| db_err(&e))?;
        Ok(items.len())
    }

    async fn search(
        &self,
        league: &League,
        query: &str,
        limit: u32,
    ) -> Result<Vec<PoeItem>, RepoError> {
        if !is_searchable(query) {
            return Ok(vec![]);
        }
        let escaped = escape_like(query);
        let rows = sqlx::query_as::<_, ItemRow>(sqlx::AssertSqlSafe(format!(
            "{SELECT}
             WHERE i.name LIKE ?2 ESCAPE '\\' OR i.base_type LIKE ?2 ESCAPE '\\'
             ORDER BY (i.name LIKE ?3 ESCAPE '\\') DESC, i.name COLLATE NOCASE
             LIMIT ?4"
        )))
        .bind(league.as_str())
        .bind(format!("%{escaped}%"))
        .bind(format!("{escaped}%"))
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        rows.into_iter().map(ItemRow::into_entity).collect()
    }

    async fn find_by_id(&self, id: &PoeItemId) -> Result<Option<PoeItem>, RepoError> {
        // No league: '' matches no price, so the item comes back unpriced.
        sqlx::query_as::<_, ItemRow>(sqlx::AssertSqlSafe(format!("{SELECT} WHERE i.id = ?2")))
            .bind("")
            .bind(id.as_uuid().to_string())
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| db_err(&e))?
            .map(ItemRow::into_entity)
            .transpose()
    }

    async fn all(&self) -> Result<Vec<PoeItem>, RepoError> {
        sqlx::query_as::<_, ItemRow>(SELECT)
            .bind("")
            .fetch_all(&self.pool)
            .await
            .map_err(|e| db_err(&e))?
            .into_iter()
            .map(ItemRow::into_entity)
            .collect()
    }

    async fn find_by_ids(
        &self,
        league: &League,
        ids: &[PoeItemId],
    ) -> Result<HashMap<PoeItemId, PoeItem>, RepoError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let in_list = placeholders(ids.len(), 1);
        let mut query = sqlx::query_as::<_, ItemRow>(sqlx::AssertSqlSafe(format!(
            "{SELECT} WHERE i.id IN ({in_list})"
        )))
        .bind(league.as_str());
        for id in ids {
            query = query.bind(id.as_uuid().to_string());
        }
        let rows = query.fetch_all(&self.pool).await.map_err(|e| db_err(&e))?;
        rows.into_iter()
            .map(|r| r.into_entity().map(|i| (i.id().clone(), i)))
            .collect()
    }

    async fn find_by_api_id(
        &self,
        league: &League,
        api_id: &str,
    ) -> Result<Option<PoeItem>, RepoError> {
        sqlx::query_as::<_, ItemRow>(sqlx::AssertSqlSafe(format!("{SELECT} WHERE i.api_id = ?2")))
            .bind(league.as_str())
            .bind(api_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| db_err(&e))?
            .map(ItemRow::into_entity)
            .transpose()
    }

    async fn find_by_api_ids(
        &self,
        league: &League,
        api_ids: &[String],
    ) -> Result<HashMap<String, PoeItem>, RepoError> {
        if api_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let in_list = placeholders(api_ids.len(), 1);
        let mut query = sqlx::query_as::<_, ItemRow>(sqlx::AssertSqlSafe(format!(
            "{SELECT} WHERE i.api_id IN ({in_list})"
        )))
        .bind(league.as_str());
        for id in api_ids {
            query = query.bind(id);
        }
        let rows = query.fetch_all(&self.pool).await.map_err(|e| db_err(&e))?;
        rows.into_iter()
            .map(|r| r.into_entity().map(|i| (i.api_id().to_string(), i)))
            .collect()
    }

    async fn last_price_update(&self, league: &League) -> Result<Option<Timestamp>, RepoError> {
        let latest: Option<String> =
            sqlx::query_scalar("SELECT MAX(updated_at) FROM item_prices WHERE league = ?")
                .bind(league.as_str())
                .fetch_one(&self.pool)
                .await
                .map_err(|e| db_err(&e))?;
        latest.as_deref().map(parse_db_string).transpose()
    }

    async fn lacks_catalogue_ids(&self) -> Result<bool, RepoError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM poe_items)
                 AND NOT EXISTS (SELECT 1 FROM poe_items WHERE catalogue_id IS NOT NULL)",
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|e| db_err(&e))
    }
}

#[derive(sqlx::FromRow)]
struct ItemRow {
    id: String,
    api_id: String,
    name: String,
    base_type: Option<String>,
    category: String,
    icon_url: String,
    is_currency: bool,
    cached_at: String,
    catalogue_id: Option<i64>,
    price_exalted: Option<f64>,
    price_updated_at: Option<String>,
}

impl ItemRow {
    fn into_entity(self) -> Result<PoeItem, RepoError> {
        Ok(PoeItem::reconstitute(PoeItemRecord {
            id: PoeItemId::from_uuid(parse_uuid(&self.id)?),
            api_id: self.api_id,
            name: self.name,
            base_type: self.base_type,
            category: self.category,
            // Rows from before icons were checked on the way in.
            icon_url: ItemIcon::parse(&self.icon_url).map_or_default(|_| self.icon_url),
            current_price: self.price_exalted.map(Price::exalted),
            is_currency: self.is_currency,
            last_price_update: self
                .price_updated_at
                .as_deref()
                .map(parse_db_string)
                .transpose()?,
            cached_at: parse_db_string(&self.cached_at)?,
            catalogue_id: self.catalogue_id,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_QUERY_CHARS, escape_like, is_searchable};

    #[test]
    fn escapes_like_wildcards() {
        assert_eq!(escape_like("50%_off\\"), "50\\%\\_off\\\\");
        assert_eq!(escape_like("Headhunter"), "Headhunter");
    }

    #[test]
    fn refuses_queries_no_name_can_match() {
        assert!(is_searchable("Atziri's Splendour"));
        assert!(is_searchable(&"é".repeat(MAX_QUERY_CHARS)));
        assert!(!is_searchable(&"a".repeat(MAX_QUERY_CHARS + 1)));
        assert!(!is_searchable("\0zzz"));
        assert!(!is_searchable("Divine\nOrb"));
    }
}
