use std::collections::HashMap;

use async_trait::async_trait;
use sqlx::SqlitePool;

use poe_queue_application::port::outbound::RepoError;
use poe_queue_application::port::outbound::trade_link_price_repo::{
    LinkSearchOutcome, TradeLinkPriceRecord, TradeLinkPriceRepository,
};
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::trade::TradeSearchLink;

use super::{db_err, parse_db_string};
use poe_queue_domain::time::to_db_string;

pub struct SqliteTradeLinkPriceRepository {
    pool: SqlitePool,
}

impl SqliteTradeLinkPriceRepository {
    #[must_use]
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
        let row = sqlx::query_as::<_, LinkRow>(
            "SELECT league, search_id, outcome, price_exalted, listings, icon_url, unique_name,
                    fetched_at
             FROM trade_link_prices WHERE league = ? AND search_id = ?",
        )
        .bind(link.league().as_str())
        .bind(link.search_id())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        row.map(|r| r.into_record(link)).transpose()
    }

    async fn find_many(
        &self,
        links: &[TradeSearchLink],
    ) -> Result<HashMap<TradeSearchLink, TradeLinkPriceRecord>, RepoError> {
        if links.is_empty() {
            return Ok(HashMap::new());
        }
        // Only numbered placeholders are interpolated; values are bound.
        let pairs = (0..links.len())
            .map(|n| format!("(?{},?{})", 2 * n + 1, 2 * n + 2))
            .collect::<Vec<_>>()
            .join(",");
        let mut query = sqlx::query_as::<_, LinkRow>(sqlx::AssertSqlSafe(format!(
            "SELECT league, search_id, outcome, price_exalted, listings, icon_url, unique_name,
                    fetched_at
             FROM trade_link_prices WHERE (league, search_id) IN (VALUES {pairs})"
        )));
        for l in links {
            query = query.bind(l.league().as_str()).bind(l.search_id());
        }
        let rows = query.fetch_all(&self.pool).await.map_err(|e| db_err(&e))?;
        let by_key: HashMap<(&str, &str), &TradeSearchLink> = links
            .iter()
            .map(|l| ((l.league().as_str(), l.search_id()), l))
            .collect();
        let mut found = HashMap::new();
        for row in rows {
            let Some(&link) = by_key.get(&(row.league.as_str(), row.search_id.as_str())) else {
                continue;
            };
            found.insert(link.clone(), row.into_record(link)?);
        }
        Ok(found)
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
        .bind(to_db_string(r.fetched_at))
        .execute(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        Ok(())
    }
}

#[derive(sqlx::FromRow)]
struct LinkRow {
    league: String,
    search_id: String,
    outcome: String,
    price_exalted: Option<f64>,
    listings: i64,
    icon_url: Option<String>,
    unique_name: Option<String>,
    fetched_at: String,
}

impl LinkRow {
    fn into_record(self, link: &TradeSearchLink) -> Result<TradeLinkPriceRecord, RepoError> {
        let outcome = LinkSearchOutcome::parse(&self.outcome)
            .ok_or_else(|| RepoError::Database(format!("unknown outcome {:?}", self.outcome)))?;
        Ok(TradeLinkPriceRecord {
            link: link.clone(),
            outcome,
            price_exalted: self.price_exalted,
            listings: u32::try_from(self.listings).unwrap_or(0),
            icon: self.icon_url.as_deref().and_then(ItemIcon::parse),
            unique_name: self.unique_name,
            fetched_at: parse_db_string(&self.fetched_at)?,
        })
    }
}
