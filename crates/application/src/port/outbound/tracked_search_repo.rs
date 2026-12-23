//! Which tracker search stands for a link (ADR 0018). Holds ids, never prices.

use async_trait::async_trait;
use poe_queue_domain::time::Timestamp;

use super::RepoError;
use super::tracker::TrackerId;

/// A link's league and search id, the key of a tracked search.
pub type LinkKey = (String, String);

#[async_trait]
pub trait TrackedSearchRepository: Send + Sync {
    /// Every tracked link.
    async fn all_links(&self) -> Result<Vec<(LinkKey, TrackerId)>, RepoError>;
    /// Remember the tracker search of a link, replacing an older one.
    async fn save_link(
        &self,
        link: &LinkKey,
        id: &TrackerId,
        at: Timestamp,
    ) -> Result<(), RepoError>;
    /// Forget the links of searches the tracker no longer knows.
    async fn forget(&self, ids: &[TrackerId]) -> Result<(), RepoError>;
}
