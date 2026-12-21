use async_trait::async_trait;
use poe_queue_domain::crafting::gem::{GemKind, GemTarget};
use poe_queue_domain::league::League;

/// One listing's asking price, in the currency the seller chose.
#[derive(Debug, Clone, PartialEq)]
pub struct TradeListing {
    pub amount: f64,
    /// The trade site's currency id, e.g. `divine`, `exalted` or `chaos`;
    /// the same ids as the price catalogue's `api_id`.
    pub currency: String,
}

/// The cheapest listings of a target gem (corrupted, level 21 or more, 20%
/// quality or more, five support sockets), already out of the trade site's
/// own API shape.
#[derive(Debug, Clone, PartialEq)]
pub struct GemListings {
    /// The gem's name as the trade site spells it.
    pub name: String,
    /// Skill or spirit gem, when a listing showed which.
    pub kind: Option<GemKind>,
    /// Listings matching the search, of which `listings` are the cheapest.
    pub total: u32,
    pub listings: Vec<TradeListing>,
    /// The same search on the trade website, for people to browse.
    pub search_url: String,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum TradeError {
    /// The trade site has no gem by that name.
    #[error("no gem is called that")]
    UnknownGem,
    /// We are at the trade site's rate limit; searching now would be refused.
    #[error("trade search is rate limited for {retry_after_secs}s")]
    RateLimited { retry_after_secs: u64 },
    #[error("trade site unavailable: {0}")]
    Unavailable(String),
    #[error("unexpected response from trade site: {0}")]
    InvalidResponse(String),
}

/// Searches the official trade site (ADR 0011). Its rate limits are strict,
/// so callers cache results and search only when asked to.
#[async_trait]
pub trait TradeSearch: Send + Sync {
    async fn gem_listings(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<GemListings, TradeError>;
}
