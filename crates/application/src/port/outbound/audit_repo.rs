use async_trait::async_trait;
use poe_queue_domain::audit::entity::AuditEntry;
use poe_queue_domain::group::value::GroupId;

use super::RepoError;

#[async_trait]
pub trait AuditRepository: Send + Sync {
    async fn append(&self, entry: &AuditEntry) -> Result<(), RepoError>;
    /// Most recent first.
    async fn list_for_group(
        &self,
        group_id: &GroupId,
        limit: u32,
    ) -> Result<Vec<AuditEntry>, RepoError>;
}
