use crate::time::{Timestamp, now};

use super::value::{AuditAction, AuditEntryId};
use crate::group::value::GroupId;
use crate::user::value::UserId;

#[derive(Debug, Clone)]
pub struct AuditEntry {
    id: AuditEntryId,
    group_id: GroupId,
    actor_id: UserId,
    action: AuditAction,
    details: Option<String>,
    created_at: Timestamp,
}

impl AuditEntry {
    #[must_use]
    pub fn new(
        group_id: GroupId,
        actor_id: UserId,
        action: AuditAction,
        details: Option<String>,
    ) -> Self {
        Self {
            id: AuditEntryId::new(),
            group_id,
            actor_id,
            action,
            details,
            created_at: now(),
        }
    }

    #[must_use]
    pub fn reconstitute(
        id: AuditEntryId,
        group_id: GroupId,
        actor_id: UserId,
        action: AuditAction,
        details: Option<String>,
        created_at: Timestamp,
    ) -> Self {
        Self {
            id,
            group_id,
            actor_id,
            action,
            details,
            created_at,
        }
    }

    #[must_use]
    pub fn id(&self) -> &AuditEntryId {
        &self.id
    }

    #[must_use]
    pub fn group_id(&self) -> &GroupId {
        &self.group_id
    }

    #[must_use]
    pub fn actor_id(&self) -> &UserId {
        &self.actor_id
    }

    #[must_use]
    pub fn action(&self) -> &AuditAction {
        &self.action
    }

    #[must_use]
    pub fn details(&self) -> Option<&str> {
        self.details.as_deref()
    }

    #[must_use]
    pub fn created_at(&self) -> &Timestamp {
        &self.created_at
    }
}
