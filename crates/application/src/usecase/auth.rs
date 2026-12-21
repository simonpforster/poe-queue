use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::user::entity::User;
use tracing::info;

use crate::port::inbound::auth::{
    AuthError, AuthenticateUser, AuthenticatedUser, LoginRequest, RegisterRequest, RegisterUser,
};
use crate::port::outbound::user_repo::UserRepository;

pub trait PasswordHasher: Send + Sync {
    fn hash_password(&self, password: &str) -> Result<String, AuthError>;
    fn verify_password(&self, password: &str, hash: &str) -> Result<bool, AuthError>;
}

pub struct AuthUseCase {
    user_repo: Arc<dyn UserRepository>,
    password_hasher: Arc<dyn PasswordHasher>,
}

impl AuthUseCase {
    pub fn new(
        user_repo: Arc<dyn UserRepository>,
        password_hasher: Arc<dyn PasswordHasher>,
    ) -> Self {
        Self {
            user_repo,
            password_hasher,
        }
    }
}

/// Emails are stored and looked up trimmed and lowercased, so one address
/// can't hold two accounts and logging in doesn't depend on case.
fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

#[async_trait]
impl RegisterUser for AuthUseCase {
    async fn register(&self, req: RegisterRequest) -> Result<User, AuthError> {
        let email = normalize_email(&req.email);
        if !email.contains('@') || email.len() < 3 {
            return Err(AuthError::InvalidEmail);
        }
        if req.password.len() < 8 {
            return Err(AuthError::WeakPassword);
        }
        let display_name = req.display_name.trim().to_string();
        if display_name.is_empty() || display_name.len() > 32 {
            return Err(AuthError::InvalidDisplayName);
        }

        let existing = self
            .user_repo
            .find_by_email(&email)
            .await
            .map_err(|e| AuthError::Internal(e.to_string()))?;
        if existing.is_some() {
            return Err(AuthError::EmailAlreadyExists);
        }

        let password_hash = self.password_hasher.hash_password(&req.password)?;
        let user = User::register(email, password_hash, display_name);

        self.user_repo
            .save(&user)
            .await
            .map_err(|e| AuthError::Internal(e.to_string()))?;

        info!(user_id = %user.id().as_uuid(), "user registered");
        Ok(user)
    }
}

#[async_trait]
impl AuthenticateUser for AuthUseCase {
    async fn authenticate(&self, req: LoginRequest) -> Result<AuthenticatedUser, AuthError> {
        let user = self
            .user_repo
            .find_by_email(&normalize_email(&req.email))
            .await
            .map_err(|e| AuthError::Internal(e.to_string()))?
            .ok_or(AuthError::InvalidCredentials)?;

        let valid = self
            .password_hasher
            .verify_password(&req.password, user.password_hash())?;
        if !valid {
            return Err(AuthError::InvalidCredentials);
        }

        info!(user_id = %user.id().as_uuid(), "user authenticated");
        Ok(AuthenticatedUser {
            user_id: user.id().clone(),
            display_name: user.display_name().to_string(),
        })
    }
}
