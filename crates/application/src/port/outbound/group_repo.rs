use async_trait::async_trait;
use poe_queue_domain::group::entity::Group;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::user::value::UserId;

use super::RepoError;

#[async_trait]
pub trait GroupRepository: Send + Sync {
    /// Insert or update the group and replace its membership list.
    async fn save(&self, group: &Group) -> Result<(), RepoError>;
    async fn find_by_id(&self, id: &GroupId) -> Result<Option<Group>, RepoError>;
    async fn find_by_invite_code(&self, code: &str) -> Result<Option<Group>, RepoError>;
    async fn list_for_user(&self, user_id: &UserId) -> Result<Vec<Group>, RepoError>;
    /// Delete the group; all dependent data cascades.
    async fn delete(&self, id: &GroupId) -> Result<(), RepoError>;
}
