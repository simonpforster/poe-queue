use crate::time::{Timestamp, now};

use super::value::UserId;

#[derive(Debug, Clone)]
pub struct User {
    id: UserId,
    email: String,
    password_hash: String,
    display_name: String,
    created_at: Timestamp,
}

impl User {
    #[must_use]
    pub fn register(email: String, password_hash: String, display_name: String) -> Self {
        Self {
            id: UserId::new(),
            email,
            password_hash,
            display_name,
            created_at: now(),
        }
    }

    #[must_use]
    pub fn reconstitute(
        id: UserId,
        email: String,
        password_hash: String,
        display_name: String,
        created_at: Timestamp,
    ) -> Self {
        Self {
            id,
            email,
            password_hash,
            display_name,
            created_at,
        }
    }

    #[must_use]
    pub fn id(&self) -> &UserId {
        &self.id
    }

    #[must_use]
    pub fn email(&self) -> &str {
        &self.email
    }

    #[must_use]
    pub fn password_hash(&self) -> &str {
        &self.password_hash
    }

    #[must_use]
    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    #[must_use]
    pub fn created_at(&self) -> &Timestamp {
        &self.created_at
    }
}
