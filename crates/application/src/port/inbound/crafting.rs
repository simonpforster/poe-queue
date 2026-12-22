use std::collections::HashMap;

use async_trait::async_trait;
use poe_queue_domain::crafting::gem::{
    CorruptionRecipe, CraftEstimate, GemKind, GemTarget, Verdict,
};
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::league::League;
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

#[derive(Debug, Clone, PartialEq)]
pub struct GemCraftView {
    pub league: League,
    pub target: GemTarget,
    /// From trade listings; skill when no listing showed it yet.
    pub kind: GemKind,
    pub recipe: CorruptionRecipe,
    pub inputs: Vec<CraftInput>,
    /// `None` when an input has no price.
    pub estimate: Option<CraftEstimate>,
    /// Exalted per divine, to show large sums in divines.
    pub divine_rate: Option<f64>,
    pub buy: Option<BuyPrice>,
    /// The search on the trade website, once searched.
    pub search_url: Option<String>,
    /// The gem's image, from the cached trade search.
    pub icon: Option<ItemIcon>,
    pub problem: Option<TradeProblem>,
    pub verdict: Option<Verdict>,
}

#[async_trait]
pub trait CompareGemCraft: Send + Sync {
    /// Expected cost of crafting `target` in `league` against buying it.
    async fn compare(
        &self,
        league: &League,
        target: &GemTarget,
        lookup: TradeLookup,
    ) -> Result<GemCraftView, CraftServiceError>;
    /// The same from cached prices only, for many targets in a few queries.
    /// Keyed by `GemTarget::key`.
    async fn compare_cached(
        &self,
        league: &League,
        targets: &[GemTarget],
    ) -> Result<HashMap<String, GemCraftView>, CraftServiceError>;
}

#[async_trait]
pub trait RefreshGemPrices: Send + Sync {
    /// Search trade for one target if its cached price is stale; announces a
    /// price change so live queues update. Returns whether it searched.
    async fn refresh_one(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<bool, CraftServiceError>;
    /// Refresh stale prices of targets in open queues (queued or staged
    /// entries named like `Spark 21/20`), stopping at the rate limit.
    /// Returns how many were searched.
    async fn refresh_queued(&self) -> Result<usize, CraftServiceError>;
}
