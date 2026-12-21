use async_trait::async_trait;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::league::League;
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
    /// Custom names of queued and staged entries in every group, each with
    /// its group's league; duplicates removed.
    async fn open_custom_names(&self) -> Result<Vec<(League, String)>, RepoError>;
    /// Trade links of queued and staged entries in every group; duplicates
    /// removed.
    async fn open_trade_links(&self) -> Result<Vec<String>, RepoError>;
}
