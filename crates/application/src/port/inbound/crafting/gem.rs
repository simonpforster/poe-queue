use std::collections::HashMap;

use async_trait::async_trait;
use poe_queue_domain::crafting::gem::{CorruptionRecipe, GemKind, GemTarget};
use poe_queue_domain::crafting::odds::CraftEstimate;
use poe_queue_domain::crafting::verdict::Verdict;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::league::League;

use super::{BuyPrice, CraftInput, CraftServiceError, TradeLookup, TradeProblem};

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
