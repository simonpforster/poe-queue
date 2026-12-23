//! Which tracker search stands for a link (ADR 0018). Holds ids, never prices.

use async_trait::async_trait;
use poe_queue_domain::time::Timestamp;

use super::RepoError;
use super::tracker::TrackerId;

/// A link's league and search id, the key of a tracked search.
pub type LinkKey = (String, String);

#[async_trait]
pub trait TrackedSearchRepository: Send + Sync {
    /// Every tracked link, with when it was last registered.
    async fn all_links(&self) -> Result<Vec<(LinkKey, TrackerId, Timestamp)>, RepoError>;
    /// Remember the tracker search of a link, replacing an older one.
    async fn save_link(
        &self,
        link: &LinkKey,
        id: &TrackerId,
        at: Timestamp,
    ) -> Result<(), RepoError>;
    /// Forget the tracker searches of these links.
    async fn forget(&self, links: &[LinkKey]) -> Result<(), RepoError>;
}
