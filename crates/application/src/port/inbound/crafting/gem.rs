use std::collections::HashMap;

use async_trait::async_trait;
use poe_queue_domain::crafting::gem::{CorruptionRecipe, GemKind, GemTarget};
use poe_queue_domain::crafting::odds::CraftEstimate;
use poe_queue_domain::crafting::verdict::Verdict;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::league::League;

use super::{BuyPrice, CraftInput, CraftProblem, CraftServiceError, TradeLookup, TradeProblem};

#[derive(Debug, Clone, PartialEq)]
pub struct GemCraftView {
    pub league: League,
    pub target: GemTarget,
    /// Learnt from the gem's first trade listings; `None` while unknown.
    pub kind: Option<GemKind>,
    pub recipe: CorruptionRecipe,
    pub inputs: Vec<CraftInput>,
    /// `None` when an input has no price.
    pub estimate: Option<CraftEstimate>,
    /// Exalted per divine, to show large sums in divines.
    pub divine_rate: Option<f64>,
    pub buy: Option<BuyPrice>,
    /// The search on the trade website, once the gem's name is known to it.
    pub search_url: Option<String>,
    /// The gem's image, as an earlier trade search kept it.
    pub icon: Option<ItemIcon>,
    pub problem: Option<TradeProblem>,
    pub craft_problem: Option<CraftProblem>,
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
    /// Register one target's search with the price service if it hasn't been
    /// asked yet; announces a price change so live queues update. Returns
    /// whether it registered.
    async fn refresh_one(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<bool, CraftServiceError>;
    /// Read the prices of targets in open queues (queued or staged entries
    /// named like `Spark 21/20`) and register the ones not yet asked about.
    /// Returns how many were registered.
    async fn refresh_queued(&self) -> Result<usize, CraftServiceError>;
}
