use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::user::entity::User;
use poe_queue_domain::user::value::{normalize_email, parse_display_name, parse_email};
use tracing::info;

use crate::port::inbound::auth::{
    AuthError, AuthenticateUser, AuthenticatedUser, LoginRequest, RegisterRequest, RegisterUser,
};
use crate::port::outbound::user_repo::{RepoError, UserRepository};

#[async_trait]
pub trait PasswordHasher: Send + Sync {
    async fn hash_password(&self, password: &str) -> Result<String, AuthError>;
    /// Without a hash (no such account) this does the same work and answers
    /// `false`, so response times don't reveal which emails have accounts.
    async fn verify_password(&self, password: &str, hash: Option<&str>) -> Result<bool, AuthError>;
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

        let password_hash = self.password_hasher.hash_password(&req.password).await?;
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
            .map_err(|e| AuthError::Internal(e.to_string()))?;

        let valid = self
            .password_hasher
            .verify_password(&req.password, user.as_ref().map(User::password_hash))
            .await?;
        let user = user
            .filter(|_| valid)
            .ok_or(AuthError::InvalidCredentials)?;

        info!(user_id = %user.id().as_uuid(), "user authenticated");
        Ok(AuthenticatedUser {
            user_id: user.id().clone(),
            display_name: user.display_name().to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use poe_queue_domain::user::value::UserId;

    use super::*;

    /// Finds nobody, and refuses every save as a duplicate.
    struct TakenMeanwhile;

    #[async_trait]
    impl UserRepository for TakenMeanwhile {
        async fn save(&self, _: &User) -> Result<(), RepoError> {
            Err(RepoError::Duplicate)
        }
        async fn find_by_id(&self, _: &UserId) -> Result<Option<User>, RepoError> {
            Ok(None)
        }
        async fn find_by_email(&self, _: &str) -> Result<Option<User>, RepoError> {
            Ok(None)
        }
        async fn display_names(&self, _: &[UserId]) -> Result<HashMap<UserId, String>, RepoError> {
            Ok(HashMap::new())
        }
    }

    /// Records whether each verification had a hash to check.
    #[derive(Default)]
    struct Hasher(Mutex<Vec<bool>>);

    #[async_trait]
    impl PasswordHasher for Hasher {
        async fn hash_password(&self, _: &str) -> Result<String, AuthError> {
            Ok("hash".into())
        }
        async fn verify_password(&self, _: &str, hash: Option<&str>) -> Result<bool, AuthError> {
            self.0.lock().unwrap().push(hash.is_some());
            Ok(hash.is_some())
        }
    }

    #[tokio::test]
    async fn unknown_emails_are_verified_too() {
        let hasher = Arc::new(Hasher::default());
        let uc = AuthUseCase::new(Arc::new(TakenMeanwhile), hasher.clone());
        let res = uc
            .authenticate(LoginRequest {
                email: "nobody@example.test".into(),
                password: "password123".into(),
            })
            .await;
        assert!(matches!(res, Err(AuthError::InvalidCredentials)));
        assert_eq!(*hasher.0.lock().unwrap(), [false]);
    }

    #[tokio::test]
    async fn losing_a_race_for_an_email_is_not_an_internal_error() {
        let uc = AuthUseCase::new(Arc::new(TakenMeanwhile), Arc::new(Hasher::default()));
        let res = uc
            .register(RegisterRequest {
                email: "a@example.test".into(),
                password: "password123".into(),
                display_name: "A".into(),
            })
            .await;
        assert!(matches!(res, Err(AuthError::EmailAlreadyExists)));
    }
}
