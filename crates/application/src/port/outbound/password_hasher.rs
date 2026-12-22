use async_trait::async_trait;

#[derive(Debug, thiserror::Error)]
pub enum HashError {
    #[error("password hashing failed: {0}")]
    Failed(String),
    /// Every hashing slot stayed taken for too long.
    #[error("password hashing is busy")]
    Busy,
}

#[async_trait]
pub trait PasswordHasher: Send + Sync {
    async fn hash_password(&self, password: &str) -> Result<String, HashError>;
    /// Without a hash (no such account) this does the same work and answers
    /// `false`, so response times don't reveal which emails have accounts.
    async fn verify_password(&self, password: &str, hash: Option<&str>) -> Result<bool, HashError>;
}
