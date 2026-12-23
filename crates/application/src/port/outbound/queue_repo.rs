use async_trait::async_trait;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::league::League;
use poe_queue_domain::queue::aggregate::GroupQueue;
use poe_queue_domain::queue::entity::QueueItem;
use poe_queue_domain::queue::value::QueueItemId;

use super::RepoError;

#[async_trait]
pub trait QueueRepository: Send + Sync {
    /// Every queue, staging and purchased entry of the group.
    async fn load(&self, group_id: &GroupId) -> Result<Vec<QueueItem>, RepoError>;
    /// One entry of the group.
    async fn find_entry(
        &self,
        group_id: &GroupId,
        entry: &QueueItemId,
    ) -> Result<Option<QueueItem>, RepoError>;
    /// Persist all entries (batch upsert, including positions) and delete the
    /// aggregate's removed entries, in one transaction. Leaves stored icons
    /// alone: only `remember_icons` writes them, so a save can't undo one.
    async fn save(&self, queue: &GroupQueue) -> Result<(), RepoError>;
    /// Custom names of entries in every group, purchased ones too, each with
    /// its group's league and whether some entry of that name is still open
    /// (queued or staged); duplicates removed.
    async fn custom_names(&self) -> Result<Vec<(League, String, bool)>, RepoError>;
    /// Trade links of entries in every group, purchased ones too, each with
    /// whether some entry of that link is still open; duplicates removed.
    async fn trade_links(&self) -> Result<Vec<(String, bool)>, RepoError>;
    /// Every entry of every group, purchased ones too, with its group's
    /// league.
    async fn all_entries(&self) -> Result<Vec<(League, QueueItem)>, RepoError>;
    /// Replace the stored icons of these entries; entries removed meanwhile
    /// are skipped.
    async fn remember_icons(&self, icons: &[(QueueItemId, ItemIcon)]) -> Result<(), RepoError>;
}
