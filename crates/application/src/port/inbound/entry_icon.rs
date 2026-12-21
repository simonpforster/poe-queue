//! The image an entry keeps (ADR 0013).

use async_trait::async_trait;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::league::League;
use poe_queue_domain::queue::entity::QueueItem;

#[derive(Debug, thiserror::Error)]
pub enum EntryIconError {
    #[error("internal error: {0}")]
    Internal(String),
}

#[async_trait]
pub trait KeepEntryIcons: Send + Sync {
    /// The image cached lookups have for an entry in a group of `league`: its
    /// catalogue item's, else its trade link's, else its 21/20 gem's. Never
    /// searches the trade site.
    async fn find(
        &self,
        league: &League,
        entry: &QueueItem,
    ) -> Result<Option<ItemIcon>, EntryIconError>;
    /// The image of the catalogue item a custom name most likely means.
    async fn guess(&self, name: &str) -> Result<Option<ItemIcon>, EntryIconError>;
    /// Store the images lookups now have on every entry, and guesses on
    /// custom entries that have none. Announces changes so live queues
    /// update. Returns how many entries changed.
    async fn refresh_stored(&self) -> Result<usize, EntryIconError>;
}
