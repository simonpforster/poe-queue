//! Inbound ports for crafting. This module holds what every crafting process
//! shares; each process has a module with its view and use case traits (ADR 0014).

pub mod gem;

use poe_queue_domain::time::Timestamp;

#[derive(Debug, thiserror::Error)]
pub enum CraftServiceError {
    #[error("internal error: {0}")]
    Internal(String),
}

/// Whether a comparison may register the gem's search with the price service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TradeLookup {
    /// Resolve the gem and keep reading its price for a while, when a page
    /// asks. Nothing is registered: the page does that without waiting.
    IfStale,
    /// Use only what is known: pages re-rendered on every change (the live
    /// queue) must not register anything.
    CachedOnly,
}

/// One craft input: how many an average craft uses, and the unit price.
#[derive(Debug, Clone, PartialEq)]
pub struct CraftInput {
    pub name: String,
    /// Per average craft, e.g. 8 Vaal Orbs or 1 level 20 gem.
    pub quantity: f64,
    /// In exalted; `None` when the catalogue has no price.
    pub unit_exalted: Option<f64>,
}

/// Why the buy price is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TradeProblem {
    /// The price service has no price yet: just registered, or not asked.
    NotSearched,
    /// The trade site has no gem by that name.
    UnknownGem,
    NoListings,
    /// Nobody looked at the search for two weeks: its price is paused.
    Dormant,
    /// The league is over.
    Ended,
    /// The price service refused the search.
    NotTracked,
    /// The price service can't be reached or hasn't answered lately.
    Unavailable,
    /// The newest price is days old.
    TooOld,
    /// The price service priced it in a currency the board doesn't show.
    OtherCurrency,
    /// The trade site no longer accepts the search.
    Expired,
    /// The price service has no exchange rate for the listings' currencies.
    NoRates,
    /// No price service is set up (`TRACKER_URL=off`).
    NoTracker,
    /// The price service answered in terms this version doesn't understand.
    Unrecognised,
    /// The trade site's list of gem names couldn't be loaded.
    NamesUnavailable,
}

/// Why the craft side is missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CraftProblem {
    /// Skill or spirit isn't known, and the craft needs the right uncut gems.
    KindUnknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BuyPrice {
    pub exalted: f64,
    pub divine: Option<f64>,
    pub listings: u32,
    pub fetched_at: Timestamp,
}

pub use gem::{CompareGemCraft, GemCraftView, RefreshGemPrices};
