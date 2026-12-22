use crate::time::{Timestamp, now};

use super::value::Role;
use crate::user::value::UserId;

#[derive(Debug, Clone)]
pub struct Membership {
    user_id: UserId,
    role: Role,
    joined_at: Timestamp,
}

impl Membership {
    pub fn new(user_id: UserId, role: Role) -> Self {
        Self {
            user_id,
            role,
            joined_at: now(),
        }
    }

    pub fn reconstitute(user_id: UserId, role: Role, joined_at: Timestamp) -> Self {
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

    pub fn joined_at(&self) -> &Timestamp {
        &self.joined_at
    }
}
