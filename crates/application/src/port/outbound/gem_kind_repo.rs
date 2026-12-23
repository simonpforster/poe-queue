use std::collections::HashMap;

use async_trait::async_trait;
use poe_queue_domain::crafting::gem::{GemKind, GemTarget};

use super::RepoError;

/// Whether a gem is a skill or a spirit gem, as the tracker's item properties
/// showed (ADR 0018). Kept for good: a gem never changes kind.
#[async_trait]
pub trait GemKindRepository: Send + Sync {
    /// Keyed by `GemTarget::key`; gems with no stored kind are omitted.
    async fn find_many(&self, targets: &[GemTarget])
    -> Result<HashMap<String, GemKind>, RepoError>;
    async fn save(&self, target: &GemTarget, kind: GemKind) -> Result<(), RepoError>;
}
