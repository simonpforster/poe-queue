use std::collections::HashMap;

use async_trait::async_trait;
use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::item::value::PoeItemId;
use poe_queue_domain::league::League;
use poe_queue_domain::time::Timestamp;

use super::RepoError;

#[async_trait]
///
/// Items are shared across leagues; prices belong to one league. Lookups that
/// take a league return items with their price in it (none if unpriced there).
pub trait ItemRepository: Send + Sync {
    /// Insert or update items keyed by `api_id`, and set their prices in
    /// `league`. Existing rows keep their id so queue entries that reference
    /// them stay valid, and keep their icon when the new one is empty. Returns the number written.
    async fn upsert_catalogue(
        &self,
        league: &League,
        items: &[PoeItem],
    ) -> Result<usize, RepoError>;
    /// Case-insensitive substring match on name and base type, prefix matches first.
    async fn search(
        &self,
        league: &League,
        query: &str,
        limit: u32,
    ) -> Result<Vec<PoeItem>, RepoError>;
    /// The item without a price, e.g. to check it exists.
    async fn find_by_id(&self, id: &PoeItemId) -> Result<Option<PoeItem>, RepoError>;
    /// The whole catalogue, without prices.
    async fn all(&self) -> Result<Vec<PoeItem>, RepoError>;
    /// Batch lookup; unknown ids are omitted.
    async fn find_by_ids(
        &self,
        league: &League,
        ids: &[PoeItemId],
    ) -> Result<HashMap<PoeItemId, PoeItem>, RepoError>;
    async fn find_by_api_id(
        &self,
        league: &League,
        api_id: &str,
    ) -> Result<Option<PoeItem>, RepoError>;
    /// Batch lookup by `api_id`; unknown ids are omitted.
    async fn find_by_api_ids(
        &self,
        league: &League,
        api_ids: &[String],
    ) -> Result<HashMap<String, PoeItem>, RepoError>;
    /// Most recent price update in `league`, if it has any prices.
    async fn last_price_update(&self, league: &League) -> Result<Option<Timestamp>, RepoError>;
    /// Whether the catalogue holds items but none has a `catalogue_id` yet.
    async fn lacks_catalogue_ids(&self) -> Result<bool, RepoError>;
}
