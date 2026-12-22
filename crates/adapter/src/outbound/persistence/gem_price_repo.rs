use std::collections::HashMap;

use async_trait::async_trait;
use poe_queue_domain::time::{Timestamp, to_db_string};
use sqlx::SqlitePool;

use poe_queue_application::port::outbound::RepoError;
use poe_queue_application::port::outbound::gem_price_repo::{GemPriceRecord, GemPriceRepository};
use poe_queue_domain::crafting::gem::{GemKind, GemTarget};
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::league::League;

use super::{db_err, parse_db_string};

pub struct SqliteGemPriceRepository {
    pool: SqlitePool,
}

impl SqliteGemPriceRepository {
    #[must_use]
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl GemPriceRepository for SqliteGemPriceRepository {
    async fn find(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<Option<GemPriceRecord>, RepoError> {
        let row = sqlx::query_as::<_, GemPriceRow>(
            "SELECT gem, name, known, kind, price_exalted, listings, search_url, icon_url, fetched_at
             FROM gem_prices WHERE league = ? AND gem = ?",
        )
        .bind(league.as_str())
        .bind(target.key())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        row.map(|r| r.into_record(league)).transpose()
    }

    async fn find_many(
        &self,
        league: &League,
        targets: &[GemTarget],
    ) -> Result<HashMap<String, GemPriceRecord>, RepoError> {
        if targets.is_empty() {
            return Ok(HashMap::new());
        }
        // Only numbered placeholders are interpolated; values are bound.
        let placeholders = (2..targets.len() + 2)
            .map(|n| format!("?{n}"))
            .collect::<Vec<_>>()
            .join(",");
        let mut query = sqlx::query_as::<_, GemPriceRow>(sqlx::AssertSqlSafe(format!(
            "SELECT gem, name, known, kind, price_exalted, listings, search_url, icon_url,
                    fetched_at
             FROM gem_prices WHERE league = ?1 AND gem IN ({placeholders})"
        )))
        .bind(league.as_str());
        for t in targets {
            query = query.bind(t.key());
        }
        let rows = query.fetch_all(&self.pool).await.map_err(|e| db_err(&e))?;
        rows.into_iter()
            .map(|r| {
                let key = r.gem.clone();
                r.into_record(league).map(|rec| (key, rec))
            })
            .collect()
    }

    async fn save(&self, r: &GemPriceRecord) -> Result<(), RepoError> {
        sqlx::query(
            "INSERT INTO gem_prices
                 (league, gem, name, known, kind, price_exalted, listings, search_url,
                  icon_url, fetched_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(league, gem) DO UPDATE SET
                 name = excluded.name, known = excluded.known, kind = excluded.kind,
                 price_exalted = excluded.price_exalted, listings = excluded.listings,
                 search_url = excluded.search_url, icon_url = COALESCE(excluded.icon_url, gem_prices.icon_url),
                 fetched_at = excluded.fetched_at",
        )
        .bind(r.league.as_str())
        .bind(r.target.key())
        .bind(r.target.name())
        .bind(r.known)
        .bind(r.kind.map(GemKind::as_str))
        .bind(r.price_exalted)
        .bind(i64::from(r.listings))
        .bind(&r.search_url)
        .bind(r.icon.as_ref().map(ItemIcon::as_str))
        .bind(to_db_string(r.fetched_at))
        .execute(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        Ok(())
    }

    async fn delete_unknown_before(&self, cutoff: Timestamp) -> Result<(), RepoError> {
        sqlx::query("DELETE FROM gem_prices WHERE known = 0 AND fetched_at < ?")
            .bind(to_db_string(cutoff))
            .execute(&self.pool)
            .await
            .map_err(|e| db_err(&e))?;
        Ok(())
    }
}

#[derive(sqlx::FromRow)]
struct GemPriceRow {
    gem: String,
    name: String,
    known: bool,
    kind: Option<String>,
    price_exalted: Option<f64>,
    listings: i64,
    search_url: String,
    icon_url: Option<String>,
    fetched_at: String,
}

impl GemPriceRow {
    fn into_record(self, league: &League) -> Result<GemPriceRecord, RepoError> {
        let target = GemTarget::new(&self.name)
            .map_err(|e| RepoError::Database(format!("gem {:?}: {e}", self.name)))?;
        Ok(GemPriceRecord {
            league: league.clone(),
            target,
            known: self.known,
            kind: self.kind.as_deref().and_then(GemKind::parse),
            price_exalted: self.price_exalted,
            listings: u32::try_from(self.listings).unwrap_or(0),
            search_url: self.search_url,
            // Checked again on the way out, as on the way in.
            icon: self.icon_url.as_deref().and_then(ItemIcon::parse),
            fetched_at: parse_db_string(&self.fetched_at)?,
        })
    }
}
