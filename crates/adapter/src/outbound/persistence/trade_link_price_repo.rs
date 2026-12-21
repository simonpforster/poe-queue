use async_trait::async_trait;
use sqlx::SqlitePool;

use poe_queue_application::port::outbound::trade_link_price_repo::{
    LinkSearchOutcome, TradeLinkPriceRecord, TradeLinkPriceRepository,
};
use poe_queue_application::port::outbound::RepoError;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::trade::TradeSearchLink;

use super::{db_err, parse_ts};

pub struct SqliteTradeLinkPriceRepository {
    pool: SqlitePool,
}

impl SqliteTradeLinkPriceRepository {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl TradeLinkPriceRepository for SqliteTradeLinkPriceRepository {
    async fn find(
        &self,
        link: &TradeSearchLink,
    ) -> Result<Option<TradeLinkPriceRecord>, RepoError> {
        let row: Option<(
            String,
            Option<f64>,
            i64,
            Option<String>,
            Option<String>,
            String,
        )> = sqlx::query_as(
            "SELECT outcome, price_exalted, listings, icon_url, unique_name, fetched_at
             FROM trade_link_prices WHERE league = ? AND search_id = ?",
        )
        .bind(link.league().as_str())
        .bind(link.search_id())
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        let Some((outcome, price_exalted, listings, icon_url, unique_name, fetched_at)) = row
        else {
            return Ok(None);
        };
        let outcome = LinkSearchOutcome::parse(&outcome)
            .ok_or_else(|| RepoError::Database(format!("unknown outcome {outcome:?}")))?;
        Ok(Some(TradeLinkPriceRecord {
            link: link.clone(),
            outcome,
            price_exalted,
            listings: u32::try_from(listings).unwrap_or(0),
            icon: icon_url.as_deref().and_then(ItemIcon::parse),
            unique_name,
            fetched_at: parse_ts(&fetched_at)?,
        }))
    }

    async fn save(&self, r: &TradeLinkPriceRecord) -> Result<(), RepoError> {
        sqlx::query(
            "INSERT INTO trade_link_prices
                 (league, search_id, outcome, price_exalted, listings, icon_url, unique_name,
                  fetched_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(league, search_id) DO UPDATE SET
                 outcome = excluded.outcome, price_exalted = excluded.price_exalted,
                 listings = excluded.listings, icon_url = COALESCE(excluded.icon_url, trade_link_prices.icon_url),
                 unique_name = excluded.unique_name, fetched_at = excluded.fetched_at",
        )
        .bind(r.link.league().as_str())
        .bind(r.link.search_id())
        .bind(r.outcome.as_str())
        .bind(r.price_exalted)
        .bind(i64::from(r.listings))
        .bind(r.icon.as_ref().map(ItemIcon::as_str))
        .bind(r.unique_name.as_deref())
        .bind(r.fetched_at.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(())
    }
}
