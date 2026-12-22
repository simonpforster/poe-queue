use std::collections::HashMap;

use async_trait::async_trait;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::time::Timestamp;
use poe_queue_domain::trade::TradeSearchLink;

use super::RepoError;

/// How the last search of a trade link ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkSearchOutcome {
    /// Priced from instant buyout listings.
    Priced,
    /// The search found no instant buyout listings.
    NoListings,
    /// The trade site can't run the search any more.
    Expired,
    /// Listings were found, but there are no currency prices in the link's
    /// league to convert them with.
    NoRates,
}

impl LinkSearchOutcome {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Priced => "priced",
            Self::NoListings => "no_listings",
            Self::Expired => "expired",
            Self::NoRates => "no_rates",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        [Self::Priced, Self::NoListings, Self::Expired, Self::NoRates]
            .into_iter()
            .find(|o| o.as_str() == s)
    }
}

/// The last trade search of a queue entry's trade link (ADR 0012).
#[derive(Debug, Clone, PartialEq)]
pub struct TradeLinkPriceRecord {
    pub link: TradeSearchLink,
    pub outcome: LinkSearchOutcome,
    /// Median of the cheapest instant buyout listings, in exalted; set only
    /// when `outcome` is `Priced`.
    pub price_exalted: Option<f64>,
    /// Instant buyout listings matching the search.
    pub listings: u32,
    /// The item's image from the listings; `None` for searches stored before
    /// images were kept.
    pub icon: Option<ItemIcon>,
    /// The unique's name, when the listings are of a unique item.
    pub unique_name: Option<String>,
    pub fetched_at: Timestamp,
}

/// Cached trade-link searches, keyed by league and search id.
#[async_trait]
pub trait TradeLinkPriceRepository: Send + Sync {
    async fn find(&self, link: &TradeSearchLink)
    -> Result<Option<TradeLinkPriceRecord>, RepoError>;
    /// Batch lookup; links never searched are omitted.
    async fn find_many(
        &self,
        links: &[TradeSearchLink],
    ) -> Result<HashMap<TradeSearchLink, TradeLinkPriceRecord>, RepoError>;
    /// Insert or replace the record for its link; without an icon it
    /// keeps the stored one.
    async fn save(&self, record: &TradeLinkPriceRecord) -> Result<(), RepoError>;
}
