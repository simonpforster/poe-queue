use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::user::entity::User;
use poe_queue_domain::user::value::{normalize_email, parse_display_name, parse_email};
use tracing::info;

use crate::port::inbound::auth::{
    AuthError, AuthenticateUser, AuthenticatedUser, LoginRequest, RegisterRequest, RegisterUser,
};
use crate::port::outbound::user_repo::{RepoError, UserRepository};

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

#[async_trait]
impl RegisterUser for AuthUseCase {
    async fn register(&self, req: RegisterRequest) -> Result<User, AuthError> {
        let email = parse_email(&req.email).map_err(|_| AuthError::InvalidEmail)?;
        if req.password.len() < 8 {
            return Err(AuthError::WeakPassword);
        }
        let display_name =
            parse_display_name(&req.display_name).map_err(|_| AuthError::InvalidDisplayName)?;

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

        self.user_repo.save(&user).await.map_err(|e| match e {
            // Another registration took the email since the check above.
            RepoError::Duplicate => AuthError::EmailAlreadyExists,
            e => AuthError::Internal(e.to_string()),
        })?;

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
