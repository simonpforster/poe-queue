use async_trait::async_trait;
use poe_queue_domain::item::value::PoeItemId;
use poe_queue_domain::league::League;
use poe_queue_domain::time::Timestamp;

use crate::port::outbound::pricing::PricingError;

#[derive(Debug, thiserror::Error)]
pub enum ItemServiceError {
    #[error(transparent)]
    Pricing(#[from] PricingError),
    #[error("internal error: {0}")]
    Internal(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ItemView {
    pub id: PoeItemId,
    pub name: String,
    pub base_type: Option<String>,
    pub category: String,
    pub icon_url: String,
    pub price_exalted: Option<f64>,
    /// The same price in Divine Orbs, when the divine rate is known.
    pub price_divine: Option<f64>,
    pub price_updated_at: Option<Timestamp>,
    pub price_stale: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefreshReport {
    pub items: usize,
}

/// Shortest query that triggers a search; shorter ones return no results.
pub const MIN_QUERY_LEN: usize = 2;

#[async_trait]
pub trait SearchItems: Send + Sync {
    /// Items matching `query`, priced in `league`.
    async fn search(&self, league: &League, query: &str)
    -> Result<Vec<ItemView>, ItemServiceError>;
}

#[async_trait]
pub trait RefreshPrices: Send + Sync {
    /// Whether any league in use (or the default) lacks prices or has stale ones.
    async fn needs_refresh(&self) -> Result<bool, ItemServiceError>;
    /// Refresh the league list, then prices in every league in use and the default.
    async fn refresh(&self) -> Result<RefreshReport, ItemServiceError>;
    /// Fetch prices for `league` now if it has none or they are stale, e.g. when a group
    /// starts using it or price check asks for it. Concurrent calls share one fetch.
    async fn ensure_prices(&self, league: &League) -> Result<(), ItemServiceError>;
}
