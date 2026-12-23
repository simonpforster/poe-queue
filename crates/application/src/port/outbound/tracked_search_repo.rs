//! Which tracker search stands for a link or a gem (ADR 0018). Holds ids,
//! never prices.

use async_trait::async_trait;
use poe_queue_domain::time::Timestamp;

use super::RepoError;
use super::tracker::TrackerId;

/// What a tracked search is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SearchKind {
    Link,
    Gem,
}

impl SearchKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::Gem => "gem",
        }
    }
}

/// A search's league and subject, its key: a link's search id, or a gem's
/// `GemTarget::key`.
pub type SearchKey = (String, String);

#[async_trait]
pub trait TrackedSearchRepository: Send + Sync {
    /// Every tracked search of a kind, with when it was last registered.
    async fn all(
        &self,
        kind: SearchKind,
    ) -> Result<Vec<(SearchKey, TrackerId, Timestamp)>, RepoError>;
    /// The tracker searches of these subjects, those that have one. A store
    /// can answer without reading every row.
    async fn find(
        &self,
        kind: SearchKind,
        keys: &[SearchKey],
    ) -> Result<Vec<(SearchKey, TrackerId)>, RepoError> {
        Ok(self
            .all(kind)
            .await?
            .into_iter()
            .filter(|(k, ..)| keys.contains(k))
            .map(|(k, id, _)| (k, id))
            .collect())
    }
    /// Remember the tracker search of a subject, replacing an older one.
    async fn save(
        &self,
        kind: SearchKind,
        key: &SearchKey,
        id: &TrackerId,
        at: Timestamp,
    ) -> Result<(), RepoError>;
    /// Forget the tracker searches of these subjects.
    async fn forget(&self, kind: SearchKind, keys: &[SearchKey]) -> Result<(), RepoError>;
}
