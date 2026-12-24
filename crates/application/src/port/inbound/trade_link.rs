//! Prices of queue entries' trade links, from poe-trade-tracker (ADR 0018).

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
    /// The tracker has no price for it yet.
    NotSearched,
    /// No tracker is set up, so links are not priced.
    NoTracker,
    /// The tracker stopped refreshing it for want of interest.
    Dormant,
    /// The tracker has ended the search.
    Ended,
    /// The tracker refused or doesn't know the link (an unknown league, say).
    NotTracked,
    /// The tracker can't be reached, or hasn't answered lately.
    TrackerUnavailable,
    /// The tracker answered in terms this version doesn't understand.
    Unrecognised,
    /// The tracker's latest snapshot is days old.
    TooOld,
    /// The tracker priced it in a currency the board doesn't use.
    OtherCurrency,
    /// The trade site can't run the search any more.
    Expired,
    /// The search has no instant buyout listings.
    NoListings,
    /// No currency prices in the link's league to convert listings with.
    NoRates { league: League },
}

/// A trade link's price, as the tracker last said.
#[derive(Debug, Clone, PartialEq)]
pub struct TradeLinkPrice {
    /// The league in the link; `None` when it isn't a trade search.
    pub league: Option<League>,
    /// Median of the 5 cheapest instant buyout listings, in exalted.
    pub exalted: Option<f64>,
    /// Instant buyout listings matching the search.
    pub listings: u32,
    pub fetched_at: Option<Timestamp>,
    /// The kind of item the search looks for, when the link says.
    pub category: Option<ItemCategory>,
    /// The cheapest listing's image, from the tracker.
    pub icon: Option<ItemIcon>,
    /// The cheapest listing's name, when it is a unique.
    pub unique_name: Option<String>,
    /// Set exactly when `exalted` is `None`.
    pub problem: Option<TradeLinkProblem>,
}

#[async_trait]
pub trait PriceTradeLinks: Send + Sync {
    /// The prices of trade links, in order, as last read from the tracker.
    /// Never calls it, so pages that re-render on every change can use it.
    async fn cached_many(
        &self,
        links: &[&str],
    ) -> Result<Vec<TradeLinkPrice>, TradeLinkServiceError>;
}

#[async_trait]
pub trait RefreshTradeLinkPrices: Send + Sync {
    /// Register one link with the tracker if it is a trade search it doesn't
    /// have yet; announces new prices so live queues update.
    async fn refresh_one(&self, link: &str) -> Result<bool, TradeLinkServiceError>;
    /// Read the prices of the links of open (queued or staged) entries.
    async fn read_queued(&self) -> Result<(), TradeLinkServiceError>;
    /// Register the open entries' links the tracker hasn't been asked about.
    /// Returns how many links it registered.
    async fn register_queued(&self) -> Result<usize, TradeLinkServiceError>;
    /// Both, reading first.
    async fn refresh_queued(&self) -> Result<usize, TradeLinkServiceError> {
        self.read_queued().await?;
        self.register_queued().await
    }
}

/// Both halves of trade link pricing, for what holds one object of each.
pub trait LinkPrices: PriceTradeLinks + RefreshTradeLinkPrices {}

impl<T: PriceTradeLinks + RefreshTradeLinkPrices> LinkPrices for T {}
