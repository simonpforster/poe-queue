use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::error::GroupError;
use super::member::Membership;
use super::value::{GroupId, Role, Visibility};
use crate::user::value::UserId;

#[derive(Debug, Clone)]
pub struct Group {
    id: GroupId,
    name: String,
    invite_code: String,
    visibility: Visibility,
    members: Vec<Membership>,
    created_at: DateTime<Utc>,
}

impl Group {
    pub fn create(name: String, owner_id: UserId) -> Self {
        let owner = Membership::new(owner_id, Role::Owner);
        Self {
            id: GroupId::new(),
            name,
            invite_code: Self::generate_invite_code(),
            visibility: Visibility::Private,
            members: vec![owner],
            created_at: Utc::now(),
        }
    }

    pub fn reconstitute(
        id: GroupId,
        name: String,
        invite_code: String,
        visibility: Visibility,
        members: Vec<Membership>,
        created_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id,
            name,
            invite_code,
            visibility,
            members,
            created_at,
        }
    }

    pub fn join(&mut self, user_id: UserId) -> Result<(), GroupError> {
        if self.is_member(&user_id) {
            return Err(GroupError::AlreadyMember);
        }
        self.members.push(Membership::new(user_id, Role::Member));
        Ok(())
    }

    pub fn leave(&mut self, user_id: &UserId) -> Result<(), GroupError> {
        let pos = self
            .members
            .iter()
            .position(|m| m.user_id() == user_id)
            .ok_or(GroupError::NotAMember)?;
        if *self.members[pos].role() == Role::Owner && self.members.len() > 1 {
            return Err(GroupError::OwnerCannotLeaveWithMembers);
        }
        self.members.remove(pos);
        Ok(())
    }

    pub fn set_visibility(&mut self, visibility: Visibility) {
        self.visibility = visibility;
    }

    pub fn is_public(&self) -> bool {
        self.visibility == Visibility::Public
    }

    pub fn is_member(&self, user_id: &UserId) -> bool {
        self.members.iter().any(|m| m.user_id() == user_id)
    }

    pub fn find_member(&self, user_id: &UserId) -> Option<&Membership> {
        self.members.iter().find(|m| m.user_id() == user_id)
    }

    pub fn regenerate_invite_code(&mut self) {
        self.invite_code = Self::generate_invite_code();
    }

    fn generate_invite_code() -> String {
        Uuid::new_v4().to_string()[..8].to_string()
    }

    pub fn id(&self) -> &GroupId {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn invite_code(&self) -> &str {
        &self.invite_code
    }

    pub fn visibility(&self) -> &Visibility {
        &self.visibility
    }

    pub fn members(&self) -> &[Membership] {
        &self.members
    }

    pub fn created_at(&self) -> &DateTime<Utc> {
        &self.created_at
    }
}
