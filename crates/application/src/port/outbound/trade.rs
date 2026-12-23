use async_trait::async_trait;
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::league::League;
use poe_queue_domain::trade::TradeSearchLink;

/// One listing's asking price, in the currency the seller chose.
#[derive(Debug, Clone, PartialEq)]
pub struct TradeListing {
    pub amount: f64,
    /// The trade site's currency id, e.g. `divine`, `exalted` or `chaos`;
    /// the same ids as the price catalogue's `api_id`.
    pub currency: String,
}

#[derive(Debug, Clone, thiserror::Error, PartialEq)]
pub enum TradeError {
    /// We are at the trade site's rate limit; asking now would be refused.
    #[error("trade site is rate limited for {retry_after_secs}s")]
    RateLimited { retry_after_secs: u64 },
    #[error("trade site unavailable: {0}")]
    Unavailable(String),
    #[error("unexpected response from trade site: {0}")]
    InvalidResponse(String),
}

/// The search for a target gem (corrupted, level 21 or more, 20% quality or
/// more, five support sockets, instant buyout), as the trade site spells it.
#[derive(Debug, Clone, PartialEq)]
pub struct GemSearch {
    /// The gem's name as the trade site spells it.
    pub name: String,
    /// The trade site's query, as JSON text, for the price tracker.
    pub query: String,
    /// The same search on the trade website, for people to browse.
    pub url: String,
}

/// What the trade site knows about gems. This is its only use now: the
/// tracker does the searching (ADR 0018), the gem names stay until it serves
/// them itself.
#[async_trait]
pub trait GemSearches: Send + Sync {
    /// The search for `target` in `league`; `None` when the trade site has no
    /// gem by that name. Names are matched ignoring case, from a list loaded
    /// once a day.
    async fn find(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<Option<GemSearch>, TradeError>;
}

/// The kind of item a saved search looks for, read from the link itself
/// without asking the site. `None` when it doesn't say.
pub trait LinkCategories: Send + Sync {
    fn category(&self, link: &TradeSearchLink) -> Option<ItemCategory>;
}
