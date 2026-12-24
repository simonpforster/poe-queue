use std::collections::HashMap;

use async_trait::async_trait;
use poe_queue_domain::crafting::gem::{GemKind, GemTarget};

use super::RepoError;

/// Whether a gem is a skill or a spirit gem, as poe2db's list of spirit gems
/// showed (ADR 0019). Kept, so a restart or an outage of poe2db leaves them.
#[async_trait]
pub trait GemKindRepository: Send + Sync {
    /// Keyed by `GemTarget::key`; gems with no stored kind are omitted.
    async fn find_many(&self, targets: &[GemTarget])
    -> Result<HashMap<String, GemKind>, RepoError>;
    async fn save(&self, target: &GemTarget, kind: GemKind) -> Result<(), RepoError>;
}
