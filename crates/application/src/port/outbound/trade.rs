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
    #[error("gem names unavailable: {0}")]
    Unavailable(String),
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

/// The gems the trade site lists, from the tracker (ADR 0018).
#[async_trait]
pub trait GemSearches: Send + Sync {
    /// The search for `target` in `league`; `None` when the trade site lists
    /// no gem by that name. Names are matched ignoring case.
    async fn find(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<Option<GemSearch>, TradeError>;
}

/// The kind of item a saved search looks for, read from the link itself. `None` when it doesn't say.
pub trait LinkCategories: Send + Sync {
    fn category(&self, link: &TradeSearchLink) -> Option<ItemCategory>;
}
