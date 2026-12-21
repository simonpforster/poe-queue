use std::collections::HashMap;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::item::value::PoeItemId;

use super::RepoError;

#[async_trait]
pub trait ItemRepository: Send + Sync {
    /// Insert or update items keyed by `api_id`. Existing rows keep their id so
    /// queue entries that reference them stay valid. Returns the number written.
    async fn upsert_catalogue(&self, items: &[PoeItem]) -> Result<usize, RepoError>;
    /// Case-insensitive substring match on name and base type, prefix matches first.
    async fn search(&self, query: &str, limit: u32) -> Result<Vec<PoeItem>, RepoError>;
    async fn find_by_id(&self, id: &PoeItemId) -> Result<Option<PoeItem>, RepoError>;
    /// Batch lookup; unknown ids are omitted.
    async fn find_by_ids(
        &self,
        ids: &[PoeItemId],
    ) -> Result<HashMap<PoeItemId, PoeItem>, RepoError>;
    async fn find_by_api_id(&self, api_id: &str) -> Result<Option<PoeItem>, RepoError>;
    /// Most recent price update across the catalogue, if any.
    async fn last_price_update(&self) -> Result<Option<DateTime<Utc>>, RepoError>;
}
