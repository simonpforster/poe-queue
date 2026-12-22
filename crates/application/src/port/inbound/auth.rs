use crate::port::outbound::password_hasher::HashError;
use async_trait::async_trait;
use poe_queue_domain::user::entity::User;
use poe_queue_domain::user::error::UserError;
use poe_queue_domain::user::value::UserId;

#[derive(Debug)]
pub struct RegisterRequest {
    pub email: String,
    pub password: String,
    pub display_name: String,
}

#[derive(Debug)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

#[derive(Debug, Clone)]
pub struct AuthenticatedUser {
    pub user_id: UserId,
    pub display_name: String,
}

#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    #[error("invalid credentials")]
    InvalidCredentials,
    #[error("email already registered")]
    EmailAlreadyExists,
    #[error("invalid email address")]
    InvalidEmail,
    #[error("password must be 8-256 characters")]
    WeakPassword,
    #[error("display name must be 1-32 characters")]
    InvalidDisplayName,
    #[error("busy, try again")]
    Busy,
    #[error("internal error: {0}")]
    Internal(String),
}

impl From<UserError> for AuthError {
    fn from(err: UserError) -> Self {
        match err {
            UserError::InvalidEmail => Self::InvalidEmail,
            UserError::InvalidDisplayName => Self::InvalidDisplayName,
            UserError::WeakPassword => Self::WeakPassword,
        }
    }
}

impl From<HashError> for AuthError {
    fn from(err: HashError) -> Self {
        match err {
            HashError::Busy => Self::Busy,
            HashError::Failed(_) => Self::Internal(err.to_string()),
        }
    }
}

#[async_trait]
pub trait RegisterUser: Send + Sync {
    async fn register(&self, req: RegisterRequest) -> Result<User, AuthError>;
}

#[async_trait]
pub trait AuthenticateUser: Send + Sync {
    async fn authenticate(&self, req: LoginRequest) -> Result<AuthenticatedUser, AuthError>;
}
