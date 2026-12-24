//! The price history of a catalogue item (ADR 0020), read when a chart opens.
//! Nothing is stored.

use async_trait::async_trait;
use poe_queue_domain::league::League;
use poe_queue_domain::time::Timestamp;

use super::pricing::PricingError;

/// The catalogue's price of an item at one time, in Exalted Orbs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CataloguePoint {
    pub at: Timestamp,
    pub price_exalted: f64,
}

#[async_trait]
pub trait CatalogueHistory: Send + Sync {
    /// The item's prices since `since`, oldest first. `catalogue_id` is the
    /// source's own id for the item (`PoeItem::catalogue_id`).
    async fn history(
        &self,
        league: &League,
        catalogue_id: i64,
        since: Timestamp,
    ) -> Result<Vec<CataloguePoint>, PricingError>;
}
