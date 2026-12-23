//! Prices of queue entries' trade links (ADR 0012).

use async_trait::async_trait;
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::league::League;
use poe_queue_domain::time::Timestamp;

#[derive(Debug, thiserror::Error)]
pub enum TradeLinkServiceError {
    #[error("internal error: {0}")]
    Internal(String),
}

/// Why a trade link has no price.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TradeLinkProblem {
    /// The link isn't a `PoE2` trade site search, so nothing can be searched.
    NotASearch,
    /// Not searched yet (or the last attempt failed and will be retried).
    NotSearched,
    /// The trade site can't run the search any more.
    Expired,
    /// The search has no instant buyout listings.
    NoListings,
    /// No currency prices in the link's league to convert listings with.
    NoRates { league: League },
}

/// A trade link's price, from cached searches only.
#[derive(Debug, Clone, PartialEq)]
pub struct TradeLinkPrice {
    /// The league in the link; `None` when it isn't a trade search.
    pub league: Option<League>,
    /// Median of the 5 cheapest instant buyout listings, in exalted.
    pub exalted: Option<f64>,
    /// Instant buyout listings matching the search.
    pub listings: u32,
    pub fetched_at: Option<Timestamp>,
    /// The item's image, from the cached search.
    pub icon: Option<ItemIcon>,
    /// The kind of item the search looks for, when the link says.
    pub category: Option<ItemCategory>,
    /// The unique's name, when the search lists a unique item.
    pub unique_name: Option<String>,
    /// Set exactly when `exalted` is `None`.
    pub problem: Option<TradeLinkProblem>,
}

#[async_trait]
pub trait PriceTradeLinks: Send + Sync {
    /// The cached prices of trade links, in order, in one query. Never
    /// searches, so pages that re-render on every change can call it.
    async fn cached_many(
        &self,
        links: &[&str],
    ) -> Result<Vec<TradeLinkPrice>, TradeLinkServiceError>;
}

#[async_trait]
pub trait RefreshTradeLinkPrices: Send + Sync {
    /// Search one link if it is a trade search whose cached price is stale;
    /// announces new prices so live queues update. Returns whether it searched.
    async fn refresh_one(&self, link: &str) -> Result<bool, TradeLinkServiceError>;
    /// Refresh stale trade links of open (queued or staged) entries, one at
    /// a time, stopping at the rate limit. Returns how many it searched.
    async fn refresh_queued(&self) -> Result<usize, TradeLinkServiceError>;
}

/// Both halves of trade link pricing, for what holds one object of each.
pub trait LinkPrices: PriceTradeLinks + RefreshTradeLinkPrices {}

impl<T: PriceTradeLinks + RefreshTradeLinkPrices> LinkPrices for T {}
