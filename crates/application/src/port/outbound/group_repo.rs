use async_trait::async_trait;
use poe_queue_domain::group::entity::Group;
use poe_queue_domain::group::overlay::OverlayTokenHash;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::user::value::UserId;

use super::RepoError;

#[async_trait]
pub trait GroupRepository: Send + Sync {
    /// Store a new group and its members.
    async fn create(&self, group: &Group) -> Result<(), RepoError>;
    /// Update a stored group and replace its membership list. Fails with
    /// `NotFound` rather than bring back a deleted group.
    async fn save(&self, group: &Group) -> Result<(), RepoError>;
    async fn find_by_id(&self, id: &GroupId) -> Result<Option<Group>, RepoError>;
    async fn find_by_invite_code(&self, code: &str) -> Result<Option<Group>, RepoError>;
    async fn find_by_overlay_token(
        &self,
        hash: &OverlayTokenHash,
    ) -> Result<Option<Group>, RepoError>;
    async fn list_for_user(&self, user_id: &UserId) -> Result<Vec<Group>, RepoError>;
    /// Delete the group; all dependent data cascades.
    async fn delete(&self, id: &GroupId) -> Result<(), RepoError>;
}
