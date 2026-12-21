use async_trait::async_trait;
use chrono::{DateTime, Utc};
use poe_queue_domain::item::value::PoeItemId;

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
    pub price_updated_at: Option<DateTime<Utc>>,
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
    async fn search(&self, query: &str) -> Result<Vec<ItemView>, ItemServiceError>;
}

#[async_trait]
pub trait RefreshPrices: Send + Sync {
    /// Whether cached prices are missing or older than the staleness window.
    async fn needs_refresh(&self) -> Result<bool, ItemServiceError>;
    async fn refresh(&self) -> Result<RefreshReport, ItemServiceError>;
}
