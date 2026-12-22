//! Inbound ports for crafting. This module holds what every crafting process
//! shares; each process has a module with its view and use case traits (ADR 0014).

pub mod gem;

use poe_queue_domain::time::Timestamp;

#[derive(Debug, thiserror::Error)]
pub enum CraftServiceError {
    #[error("internal error: {0}")]
    Internal(String),
}

/// Whether a comparison may search the trade site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TradeLookup {
    /// Search when the cached price is missing or older than the cache lifetime.
    IfStale,
    /// Use only the cached price: pages re-rendered on every change (the live
    /// queue) must not spend the trade site's rate limit.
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

/// Why the buy price is missing or old.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TradeProblem {
    /// Not searched yet, and this view may not search.
    NotSearched,
    UnknownGem,
    NoListings,
    RateLimited {
        retry_after_secs: u64,
    },
    Unavailable,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BuyPrice {
    pub exalted: f64,
    pub divine: Option<f64>,
    pub listings: u32,
    pub fetched_at: Timestamp,
}

pub use gem::{CompareGemCraft, GemCraftView, RefreshGemPrices};
