use chrono::{DateTime, Utc};

use super::value::UserId;

#[derive(Debug, Clone)]
pub struct User {
    id: UserId,
    email: String,
    password_hash: String,
    display_name: String,
    created_at: DateTime<Utc>,
}

impl User {
    pub fn register(email: String, password_hash: String, display_name: String) -> Self {
        Self {
            id: UserId::new(),
            email,
            password_hash,
            display_name,
            created_at: Utc::now(),
        }
    }

    pub fn reconstitute(
        id: UserId,
        email: String,
        password_hash: String,
        display_name: String,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id,
            email,
            password_hash,
            display_name,
            created_at,
        }
    }

    pub fn id(&self) -> &UserId {
        &self.id
    }

    pub fn email(&self) -> &str {
        &self.email
    }

    pub fn password_hash(&self) -> &str {
        &self.password_hash
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }

    pub fn created_at(&self) -> &DateTime<Utc> {
        &self.created_at
    }
}
