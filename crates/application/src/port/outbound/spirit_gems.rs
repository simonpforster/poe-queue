use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;

#[derive(Debug, Clone, thiserror::Error, PartialEq)]
#[error("spirit gem list unavailable: {0}")]
pub struct SpiritGemsError(pub String);

/// The gems cut from an Uncut Spirit Gem, as poe2db lists them (ADR 0019).
/// Every other gem is cut from an Uncut Skill Gem.
#[async_trait]
pub trait SpiritGems: Send + Sync {
    /// The gems' names as poe2db spells them. After a failed refresh the
    /// last list loaded is still served; an error means none ever was.
    async fn names(&self) -> Result<Arc<HashSet<String>>, SpiritGemsError>;
}
