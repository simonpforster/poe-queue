use chrono::{DateTime, Utc};

use super::value::Role;
use crate::user::value::UserId;

#[derive(Debug, Clone)]
pub struct Membership {
    user_id: UserId,
    role: Role,
    joined_at: DateTime<Utc>,
}

impl Membership {
    pub fn new(user_id: UserId, role: Role) -> Self {
        Self {
            user_id,
            role,
            joined_at: Utc::now(),
        }
    }

    pub fn reconstitute(user_id: UserId, role: Role, joined_at: DateTime<Utc>) -> Self {
        Self {
            user_id,
            role,
            joined_at,
        }
    }

    pub fn user_id(&self) -> &UserId {
        &self.user_id
    }

    pub fn role(&self) -> &Role {
        &self.role
    }

    pub fn joined_at(&self) -> &DateTime<Utc> {
        &self.joined_at
    }
}
