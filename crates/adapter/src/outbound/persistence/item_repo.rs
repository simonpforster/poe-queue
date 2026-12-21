use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use sqlx::SqlitePool;

use poe_queue_application::port::outbound::item_repo::ItemRepository;
use poe_queue_application::port::outbound::RepoError;
use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::item::value::{PoeItemId, Price, PriceCurrency};

use super::{db_err, parse_ts, parse_uuid};

const COLUMNS: &str = "id, api_id, name, base_type, category, icon_url, current_price, \
                       price_currency, is_currency, last_price_update, cached_at";

pub struct SqliteItemRepository {
    pool: SqlitePool,
}

impl SqliteItemRepository {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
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
    async fn upsert_catalogue(&self, items: &[PoeItem]) -> Result<usize, RepoError> {
        let mut tx = self.pool.begin().await.map_err(db_err)?;
        for item in items {
            let price = item.current_price();
            sqlx::query(
                "INSERT INTO poe_items (id, api_id, name, base_type, category, icon_url,
                     current_price, price_currency, is_currency, last_price_update, cached_at)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                 ON CONFLICT(api_id) DO UPDATE SET
                     name = excluded.name,
                     base_type = excluded.base_type,
                     category = excluded.category,
                     icon_url = excluded.icon_url,
                     current_price = excluded.current_price,
                     price_currency = excluded.price_currency,
                     is_currency = excluded.is_currency,
                     last_price_update = excluded.last_price_update,
                     cached_at = excluded.cached_at",
            )
            .bind(item.id().as_uuid().to_string())
            .bind(item.api_id())
            .bind(item.name())
            .bind(item.base_type())
            .bind(item.category())
            .bind(item.icon_url())
            .bind(price.map(|p| p.amount))
            .bind(price.map(|p| p.currency.to_string()))
            .bind(item.is_currency())
            .bind(item.last_price_update().map(|t| t.to_rfc3339()))
            .bind(item.cached_at().to_rfc3339())
            .execute(&mut *tx)
            .await
            .map_err(db_err)?;
        }
        tx.commit().await.map_err(db_err)?;
        Ok(items.len())
    }

    async fn search(&self, query: &str, limit: u32) -> Result<Vec<PoeItem>, RepoError> {
        let escaped = escape_like(query);
        let rows = sqlx::query_as::<_, ItemRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM poe_items
             WHERE name LIKE ?1 ESCAPE '\\' OR base_type LIKE ?1 ESCAPE '\\'
             ORDER BY (name LIKE ?2 ESCAPE '\\') DESC, name COLLATE NOCASE
             LIMIT ?3"
        )))
        .bind(format!("%{escaped}%"))
        .bind(format!("{escaped}%"))
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        rows.into_iter().map(ItemRow::into_entity).collect()
    }

    async fn find_by_id(&self, id: &PoeItemId) -> Result<Option<PoeItem>, RepoError> {
        sqlx::query_as::<_, ItemRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM poe_items WHERE id = ?"
        )))
        .bind(id.as_uuid().to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?
        .map(ItemRow::into_entity)
        .transpose()
    }

    async fn find_by_ids(
        &self,
        ids: &[PoeItemId],
    ) -> Result<HashMap<PoeItemId, PoeItem>, RepoError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        // Only `?` placeholders are interpolated; values are bound.
        let mut query = sqlx::query_as::<_, ItemRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM poe_items WHERE id IN ({placeholders})"
        )));
        for id in ids {
            query = query.bind(id.as_uuid().to_string());
        }
        let rows = query.fetch_all(&self.pool).await.map_err(db_err)?;
        rows.into_iter()
            .map(|r| r.into_entity().map(|i| (i.id().clone(), i)))
            .collect()
    }

    async fn find_by_api_id(&self, api_id: &str) -> Result<Option<PoeItem>, RepoError> {
        sqlx::query_as::<_, ItemRow>(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM poe_items WHERE api_id = ?"
        )))
        .bind(api_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?
        .map(ItemRow::into_entity)
        .transpose()
    }

    async fn last_price_update(&self) -> Result<Option<DateTime<Utc>>, RepoError> {
        let latest: Option<String> =
            sqlx::query_scalar("SELECT MAX(last_price_update) FROM poe_items")
                .fetch_one(&self.pool)
                .await
                .map_err(db_err)?;
        latest.as_deref().map(parse_ts).transpose()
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
    current_price: Option<f64>,
    price_currency: Option<String>,
    is_currency: bool,
    last_price_update: Option<String>,
    cached_at: String,
}

impl ItemRow {
    fn into_entity(self) -> Result<PoeItem, RepoError> {
        let price = match (self.current_price, self.price_currency) {
            (Some(amount), Some(currency)) => Some(Price {
                amount,
                currency: currency
                    .parse::<PriceCurrency>()
                    .map_err(RepoError::Database)?,
            }),
            _ => None,
        };
        Ok(PoeItem::reconstitute(
            PoeItemId::from_uuid(parse_uuid(&self.id)?),
            self.api_id,
            self.name,
            self.base_type,
            self.category,
            self.icon_url,
            price,
            self.is_currency,
            self.last_price_update
                .as_deref()
                .map(parse_ts)
                .transpose()?,
            parse_ts(&self.cached_at)?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::escape_like;

    #[test]
    fn escapes_like_wildcards() {
        assert_eq!(escape_like("50%_off\\"), "50\\%\\_off\\\\");
        assert_eq!(escape_like("Headhunter"), "Headhunter");
    }
}
