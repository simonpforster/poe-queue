use std::collections::HashMap;

use async_trait::async_trait;
use poe_queue_domain::crafting::gem::{GemKind, GemTarget};
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::league::League;
use poe_queue_domain::time::Timestamp;

use super::RepoError;

/// The last trade search for a target gem in a league.
#[derive(Debug, Clone, PartialEq)]
pub struct GemPriceRecord {
    pub league: League,
    /// The gem as searched: the trade site's spelling when it knows the gem.
    pub target: GemTarget,
    /// `false` when the trade site has no gem by that name.
    pub known: bool,
    pub kind: Option<GemKind>,
    /// Typical buy price in exalted; `None` without convertible listings.
    pub price_exalted: Option<f64>,
    /// Listings matching the search.
    pub listings: u32,
    /// Empty when the gem is unknown.
    pub search_url: String,
    /// The gem's image from the listings; `None` for searches stored before
    /// images were kept.
    pub icon: Option<ItemIcon>,
    pub fetched_at: Timestamp,
}

/// Cached trade searches, keyed by league and `GemTarget::key`.
#[async_trait]
pub trait GemPriceRepository: Send + Sync {
    async fn find(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<Option<GemPriceRecord>, RepoError>;
    /// Batch lookup, keyed by `GemTarget::key`; targets never searched are omitted.
    async fn find_many(
        &self,
        league: &League,
        targets: &[GemTarget],
    ) -> Result<HashMap<String, GemPriceRecord>, RepoError>;
    /// Insert or replace the record for its league and gem; without an icon it
    /// keeps the stored one.
    async fn save(&self, record: &GemPriceRecord) -> Result<(), RepoError>;
    /// Delete records of unknown gems last searched before `cutoff`.
    async fn delete_unknown_before(&self, cutoff: Timestamp) -> Result<(), RepoError>;
}
