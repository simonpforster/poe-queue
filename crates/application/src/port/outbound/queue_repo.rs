use async_trait::async_trait;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::queue::aggregate::GroupQueue;
use poe_queue_domain::queue::entity::QueueItem;

use super::RepoError;

#[async_trait]
pub trait QueueRepository: Send + Sync {
    /// Every queue, staging and purchased entry of the group.
    async fn load(&self, group_id: &GroupId) -> Result<Vec<QueueItem>, RepoError>;
    /// Persist all entries (batch upsert, including positions) and delete the
    /// aggregate's removed entries, in one transaction.
    async fn save(&self, queue: &GroupQueue) -> Result<(), RepoError>;
}
