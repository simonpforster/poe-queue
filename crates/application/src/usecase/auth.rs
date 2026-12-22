use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::user::entity::User;
use poe_queue_domain::user::value::{
    normalize_email, parse_display_name, parse_email, parse_password,
};
use tracing::info;

use crate::port::inbound::auth::{
    AuthError, AuthenticateUser, AuthenticatedUser, LoginRequest, RegisterRequest, RegisterUser,
};
use crate::port::outbound::password_hasher::PasswordHasher;
use crate::port::outbound::user_repo::{RepoError, UserRepository};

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
        let email = parse_email(&req.email)?;
        parse_password(&req.password)?;
        let display_name = parse_display_name(&req.display_name)?;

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
    use crate::port::outbound::password_hasher::HashError;

    /// Finds nobody, and refuses every save as a duplicate.
    struct TakenMeanwhile;

    #[async_trait]
    impl UserRepository for TakenMeanwhile {
        async fn save(&self, _: &User) -> Result<(), RepoError> {
            Err(RepoError::Duplicate)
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
        async fn hash_password(&self, _: &str) -> Result<String, HashError> {
            Ok("hash".into())
        }
        async fn verify_password(&self, _: &str, hash: Option<&str>) -> Result<bool, HashError> {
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

    /// Users in memory, with a hasher that "hashes" by prefixing.
    #[derive(Default)]
    struct MemUsers(Mutex<Vec<User>>);

    #[async_trait]
    impl UserRepository for MemUsers {
        async fn save(&self, user: &User) -> Result<(), RepoError> {
            let mut users = self.0.lock().unwrap();
            if users.iter().any(|u| u.email() == user.email()) {
                return Err(RepoError::Duplicate);
            }
            users.push(user.clone());
            Ok(())
        }
        async fn find_by_email(&self, email: &str) -> Result<Option<User>, RepoError> {
            let users = self.0.lock().unwrap();
            Ok(users.iter().find(|u| u.email() == email).cloned())
        }
        async fn display_names(&self, _: &[UserId]) -> Result<HashMap<UserId, String>, RepoError> {
            Ok(HashMap::new())
        }
    }

    struct PrefixHasher;

    #[async_trait]
    impl PasswordHasher for PrefixHasher {
        async fn hash_password(&self, password: &str) -> Result<String, HashError> {
            Ok(format!("hashed:{password}"))
        }
        async fn verify_password(
            &self,
            password: &str,
            hash: Option<&str>,
        ) -> Result<bool, HashError> {
            Ok(hash == Some(format!("hashed:{password}").as_str()))
        }
    }

    fn use_case() -> AuthUseCase {
        AuthUseCase::new(Arc::new(MemUsers::default()), Arc::new(PrefixHasher))
    }

    fn signup(email: &str, password: &str, name: &str) -> RegisterRequest {
        RegisterRequest {
            email: email.into(),
            password: password.into(),
            display_name: name.into(),
        }
    }

    fn login(email: &str, password: &str) -> LoginRequest {
        LoginRequest {
            email: email.into(),
            password: password.into(),
        }
    }

    #[tokio::test]
    async fn registering_normalises_the_email_and_hashes_the_password() {
        let uc = use_case();
        let user = uc
            .register(signup("  Ann@Example.TEST ", "password123", "Ann"))
            .await
            .unwrap();
        assert_eq!(user.email(), "ann@example.test");
        assert_eq!(user.password_hash(), "hashed:password123");
        assert_eq!(user.display_name(), "Ann");
    }

    #[tokio::test]
    async fn registering_twice_with_one_email_fails_whatever_its_case() {
        let uc = use_case();
        uc.register(signup("a@example.test", "password123", "A"))
            .await
            .unwrap();
        let res = uc
            .register(signup("A@Example.test", "password123", "B"))
            .await;
        assert!(matches!(res, Err(AuthError::EmailAlreadyExists)));
    }

    #[tokio::test]
    async fn invalid_input_is_refused() {
        let uc = use_case();
        let bad_email = uc.register(signup("nope", "password123", "A")).await;
        assert!(matches!(bad_email, Err(AuthError::InvalidEmail)));
        let weak = uc.register(signup("a@example.test", "short", "A")).await;
        assert!(matches!(weak, Err(AuthError::WeakPassword)));
        // Seven characters, fourteen bytes.
        let multibyte = uc.register(signup("a@example.test", "пароль1", "A")).await;
        assert!(matches!(multibyte, Err(AuthError::WeakPassword)));
        let huge = "a".repeat(257);
        let too_long = uc.register(signup("a@example.test", &huge, "A")).await;
        assert!(matches!(too_long, Err(AuthError::WeakPassword)));
        let no_name = uc
            .register(signup("a@example.test", "password123", "  "))
            .await;
        assert!(matches!(no_name, Err(AuthError::InvalidDisplayName)));
    }

    #[tokio::test]
    async fn logging_in_needs_the_right_password() {
        let uc = use_case();
        let user = uc
            .register(signup("a@example.test", "password123", "A"))
            .await
            .unwrap();
        let ok = uc
            .authenticate(login("A@example.test", "password123"))
            .await
            .unwrap();
        assert_eq!(ok.user_id, *user.id());
        assert_eq!(ok.display_name, "A");
        let wrong = uc
            .authenticate(login("a@example.test", "password124"))
            .await;
        assert!(matches!(wrong, Err(AuthError::InvalidCredentials)));
    }

    #[tokio::test]
    async fn an_unknown_email_cannot_log_in() {
        let res = use_case()
            .authenticate(login("who@example.test", "password123"))
            .await;
        assert!(matches!(res, Err(AuthError::InvalidCredentials)));
    }
}
