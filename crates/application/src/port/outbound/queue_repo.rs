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
    /// Custom names of queued and staged entries in every group, each with
    /// its group's league; duplicates removed.
    async fn open_custom_names(&self) -> Result<Vec<(League, String)>, RepoError>;
    /// Trade links of queued and staged entries in every group; duplicates
    /// removed.
    async fn open_trade_links(&self) -> Result<Vec<String>, RepoError>;
    /// Every entry of every group, purchased ones too, with its group's
    /// league.
    async fn all_entries(&self) -> Result<Vec<(League, QueueItem)>, RepoError>;
    /// Entries without a catalogue item whose name or trade link contains
    /// `needle`, ignoring case, each with its group's league: queued and
    /// staged ones, and purchased ones that have no stored image yet (a bought
    /// entry keeps the image it has, but may still be given one).
    async fn custom_entries_needing_picture_containing(
        &self,
        needle: &str,
    ) -> Result<Vec<(League, QueueItem)>, RepoError>;
    /// Replace the stored icons of these entries; entries removed meanwhile
    /// are skipped.
    async fn remember_icons(&self, icons: &[(QueueItemId, ItemIcon)]) -> Result<(), RepoError>;
    /// Like `remember_icons`, for images a search found: an entry that was
    /// bought meanwhile, and has an image by now, keeps it. The same rule as
    /// `custom_entries_needing_picture_containing`, applied at the write.
    async fn remember_found_icons(
        &self,
        icons: &[(QueueItemId, ItemIcon)],
    ) -> Result<(), RepoError>;
}
