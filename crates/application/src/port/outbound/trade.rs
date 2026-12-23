use async_trait::async_trait;
use poe_queue_domain::crafting::gem::{GemKind, GemTarget};
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::item::icon::ItemIcon;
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
    /// The gem's image, from the cheapest listing that has one.
    pub icon: Option<ItemIcon>,
}

/// The cheapest instant buyout listings of a saved trade search.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchListings {
    /// Listings matching the search, of which `listings` are the cheapest.
    pub total: u32,
    pub listings: Vec<TradeListing>,
    /// The item's image, from the cheapest listing that has one.
    pub icon: Option<ItemIcon>,
    /// The unique's name (e.g. `Headhunter`) when the cheapest listing is a
    /// unique item.
    pub unique_name: Option<String>,
}

#[derive(Debug, Clone, thiserror::Error, PartialEq)]
pub enum TradeError {
    /// The trade site has no gem by that name.
    #[error("no gem is called that")]
    UnknownGem,
    /// The trade site can't run the linked search: its id can't be read,
    /// or the site rejects the query it holds (e.g. a stat that no longer
    /// exists).
    #[error("the trade search has expired or can't be read")]
    SearchExpired,
    /// We are at the trade site's rate limit; searching now would be refused.
    #[error("trade search is rate limited for {retry_after_secs}s")]
    RateLimited { retry_after_secs: u64 },
    /// Too many requests are already waiting for the trade site (ADR 0015).
    #[error("too many trade requests are waiting")]
    QueueFull,
    #[error("trade site unavailable: {0}")]
    Unavailable(String),
    #[error("unexpected response from trade site: {0}")]
    InvalidResponse(String),
}

/// How soon a trade request matters, which sets its place in the queue in
/// front of the site (ADR 0015).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TradePriority {
    /// A page is waiting on the answer: first in line, and given up if it
    /// waits too long.
    Waiting,
    /// Someone just asked, but nothing waits on it (a new entry's link): first
    /// in line, and kept until the site answers.
    Interactive,
    /// The scheduled refresh: after everyone else.
    Background,
}

/// Searches the official trade site (ADR 0011). Its rate limits are strict,
/// so callers cache results and search only when asked to.
#[async_trait]
pub trait TradeSearch: Send + Sync {
    async fn gem_listings(
        &self,
        league: &League,
        target: &GemTarget,
        priority: TradePriority,
    ) -> Result<GemListings, TradeError>;
    /// Run a saved search again, instant buyout listings only, cheapest
    /// first, in the league its link names.
    async fn link_listings(
        &self,
        link: &TradeSearchLink,
        priority: TradePriority,
    ) -> Result<SearchListings, TradeError>;
    /// The kind of item a saved search looks for, read from the link itself
    /// without asking the site. `None` when it doesn't say.
    fn link_category(&self, link: &TradeSearchLink) -> Option<ItemCategory>;
}

/// The kind of item a saved search looks for, read from the link itself
/// without asking the site. `None` when it doesn't say.
pub trait LinkCategories: Send + Sync {
    fn category(&self, link: &TradeSearchLink) -> Option<ItemCategory>;
}
