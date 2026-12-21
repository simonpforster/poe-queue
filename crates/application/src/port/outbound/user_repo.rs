use std::collections::HashMap;

use async_trait::async_trait;
use poe_queue_domain::user::entity::User;
use poe_queue_domain::user::value::UserId;

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("database error: {0}")]
    Database(String),
    #[error("not found")]
    NotFound,
    /// A unique value, such as a user's email, is already taken.
    #[error("already exists")]
    Duplicate,
}

#[async_trait]
pub trait UserRepository: Send + Sync {
    /// `Duplicate` when another user has the email.
    async fn save(&self, user: &User) -> Result<(), RepoError>;
    async fn find_by_id(&self, id: &UserId) -> Result<Option<User>, RepoError>;
    async fn find_by_email(&self, email: &str) -> Result<Option<User>, RepoError>;
    /// Look up display names for a set of users. Unknown ids are omitted.
    async fn display_names(&self, ids: &[UserId]) -> Result<HashMap<UserId, String>, RepoError>;
}
