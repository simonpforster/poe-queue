use thiserror::Error;

#[derive(Debug, Error)]
pub enum UserError {
    #[error("invalid email address")]
    InvalidEmail,
    #[error("display name must be 1-32 characters")]
    InvalidDisplayName,
    #[error("password must be at least 8 characters")]
    WeakPassword,
}
