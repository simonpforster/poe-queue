use crate::time::{Timestamp, now};
use uuid::Uuid;

use super::error::GroupError;
use super::member::Membership;
use super::overlay::{Overlay, OverlaySettings, OverlayToken, OverlayTokenHash};
use super::value::{Access, GroupId, Role, Visibility};
use crate::league::League;
use crate::name::clean_name;
use crate::user::value::UserId;

pub const MAX_GROUP_NAME_LEN: usize = 64;

#[derive(Debug, Clone)]
pub struct Group {
    id: GroupId,
    name: String,
    invite_code: String,
    visibility: Visibility,
    league: League,
    members: Vec<Membership>,
    overlay: Overlay,
    created_at: Timestamp,
}

impl Group {
    /// Creates a group with `owner_id` as its owner.
    ///
    /// # Errors
    ///
    /// Returns [`GroupError::InvalidGroupName`] when the cleaned name is empty or too long.
    pub fn create(name: &str, owner_id: UserId, league: League) -> Result<Self, GroupError> {
        let name = Self::validate_name(name)?;
        let owner = Membership::new(owner_id, Role::Owner);
        Ok(Self {
            id: GroupId::new(),
            name,
            invite_code: Self::generate_invite_code(),
            visibility: Visibility::Private,
            league,
            members: vec![owner],
            overlay: Overlay::default(),
            created_at: now(),
        })
    }

    #[must_use]
    pub fn reconstitute(
        id: GroupId,
        name: String,
        invite_code: String,
        visibility: Visibility,
        league: League,
        members: Vec<Membership>,
        created_at: Timestamp,
    ) -> Self {
        Self {
            id,
            name,
            invite_code,
            visibility,
            league,
            members,
            overlay: Overlay::default(),
            created_at,
        }
    }

    /// Sets the overlay read back from storage.
    #[must_use]
    pub fn with_overlay(mut self, overlay: Overlay) -> Self {
        self.overlay = overlay;
        self
    }

    fn validate_name(name: &str) -> Result<String, GroupError> {
        let name = clean_name(name);
        if name.is_empty() || name.chars().count() > MAX_GROUP_NAME_LEN {
            return Err(GroupError::InvalidGroupName);
        }
        Ok(name)
    }

    /// Resolve what a (possibly anonymous) viewer may do with this group.
    #[must_use]
    pub fn access_for(&self, user_id: Option<&UserId>) -> Access {
        match user_id
            .and_then(|id| self.find_member(id))
            .map(|m| *m.role())
        {
            Some(Role::Owner) => Access::Owner,
            Some(Role::Member) => Access::Member,
            None if self.is_public() => Access::Viewer,
            None => Access::None,
        }
    }

    /// Adds `user_id` as a member.
    ///
    /// # Errors
    ///
    /// Returns [`GroupError::AlreadyMember`] when they already belong.
    pub fn join(&mut self, user_id: UserId) -> Result<(), GroupError> {
        if self.is_member(&user_id) {
            return Err(GroupError::AlreadyMember);
        }
        self.members.push(Membership::new(user_id, Role::Member));
        Ok(())
    }

    /// Removes `user_id` from the group.
    ///
    /// # Errors
    ///
    /// Returns [`GroupError::NotAMember`] when they don't belong, or
    /// [`GroupError::OwnerCannotLeaveWithMembers`] for the owner while others remain.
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

    /// Removes `target` from the group on `actor`'s authority.
    ///
    /// # Errors
    ///
    /// Returns [`GroupError::NotAMember`] when `actor` or `target` isn't a member,
    /// [`GroupError::InsufficientPermission`] when `actor` may not kick, or
    /// [`GroupError::CannotKickSelf`].
    pub fn kick(&mut self, actor: &UserId, target: &UserId) -> Result<(), GroupError> {
        self.require_role(actor, Role::can_kick)?;
        if actor == target {
            return Err(GroupError::CannotKickSelf);
        }
        let pos = self
            .members
            .iter()
            .position(|m| m.user_id() == target)
            .ok_or(GroupError::NotAMember)?;
        self.members.remove(pos);
        Ok(())
    }

    /// Returns `true` if the visibility actually changed.
    ///
    /// # Errors
    ///
    /// Returns [`GroupError::NotAMember`] or [`GroupError::InsufficientPermission`]
    /// when `actor` isn't an owner.
    pub fn set_visibility(
        &mut self,
        actor: &UserId,
        visibility: Visibility,
    ) -> Result<bool, GroupError> {
        self.require_role(actor, Role::can_change_visibility)?;
        let changed = self.visibility != visibility;
        self.visibility = visibility;
        Ok(changed)
    }

    /// Returns the previous league if it actually changed. Owner only.
    ///
    /// # Errors
    ///
    /// Returns [`GroupError::NotAMember`] or [`GroupError::InsufficientPermission`]
    /// when `actor` isn't an owner.
    pub fn set_league(
        &mut self,
        actor: &UserId,
        league: League,
    ) -> Result<Option<League>, GroupError> {
        self.require_role(actor, Role::can_change_visibility)?;
        if self.league == league {
            return Ok(None);
        }
        Ok(Some(std::mem::replace(&mut self.league, league)))
    }

    /// Replaces the invite code.
    ///
    /// # Errors
    ///
    /// Returns [`GroupError::NotAMember`] or [`GroupError::InsufficientPermission`]
    /// when `actor` may not invite.
    pub fn regenerate_invite_code(&mut self, actor: &UserId) -> Result<(), GroupError> {
        self.require_role(actor, Role::can_invite)?;
        self.invite_code = Self::generate_invite_code();
        Ok(())
    }

    /// Makes an overlay link and returns its token, which is not stored: only
    /// its hash is. With `replace` an earlier token is replaced, so the old
    /// link stops working; without it a link that is already on is an error.
    ///
    /// # Errors
    ///
    /// Returns [`GroupError::NotAMember`] or [`GroupError::InsufficientPermission`]
    /// when `actor` isn't an owner, [`GroupError::OverlayAlreadyEnabled`] when
    /// a link exists and `replace` is off, or [`GroupError::OverlayNotEnabled`]
    /// when there is none and `replace` is on.
    pub fn issue_overlay_token(
        &mut self,
        actor: &UserId,
        replace: bool,
    ) -> Result<OverlayToken, GroupError> {
        self.require_role(actor, Role::can_manage_overlay)?;
        match (self.overlay.token_hash.is_some(), replace) {
            (true, false) => return Err(GroupError::OverlayAlreadyEnabled),
            (false, true) => return Err(GroupError::OverlayNotEnabled),
            _ => {}
        }
        let token = OverlayToken::generate();
        self.overlay.token_hash = Some(token.hash());
        Ok(token)
    }

    /// Removes the overlay link. Returns `true` if there was one.
    ///
    /// # Errors
    ///
    /// Returns [`GroupError::NotAMember`] or [`GroupError::InsufficientPermission`]
    /// when `actor` isn't an owner.
    pub fn disable_overlay(&mut self, actor: &UserId) -> Result<bool, GroupError> {
        self.require_role(actor, Role::can_manage_overlay)?;
        Ok(self.overlay.token_hash.take().is_some())
    }

    /// Returns `true` if the settings actually changed.
    ///
    /// # Errors
    ///
    /// Returns [`GroupError::NotAMember`] or [`GroupError::InsufficientPermission`]
    /// when `actor` isn't an owner.
    pub fn set_overlay_settings(
        &mut self,
        actor: &UserId,
        settings: OverlaySettings,
    ) -> Result<bool, GroupError> {
        self.require_role(actor, Role::can_manage_overlay)?;
        let changed = self.overlay.settings != settings;
        self.overlay.settings = settings;
        Ok(changed)
    }

    /// Checks that `actor` may delete the group.
    ///
    /// # Errors
    ///
    /// Returns [`GroupError::NotAMember`] or [`GroupError::InsufficientPermission`]
    /// when `actor` may not delete it.
    pub fn authorize_delete(&self, actor: &UserId) -> Result<(), GroupError> {
        self.require_role(actor, Role::can_delete_group)
    }

    fn require_role(&self, actor: &UserId, check: fn(&Role) -> bool) -> Result<(), GroupError> {
        let member = self.find_member(actor).ok_or(GroupError::NotAMember)?;
        if check(member.role()) {
            Ok(())
        } else {
            Err(GroupError::InsufficientPermission)
        }
    }

    #[must_use]
    pub fn is_public(&self) -> bool {
        self.visibility == Visibility::Public
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    #[must_use]
    pub fn is_member(&self, user_id: &UserId) -> bool {
        self.members.iter().any(|m| m.user_id() == user_id)
    }

    #[must_use]
    pub fn find_member(&self, user_id: &UserId) -> Option<&Membership> {
        self.members.iter().find(|m| m.user_id() == user_id)
    }

    fn generate_invite_code() -> String {
        Uuid::new_v4().simple().to_string()[..8].to_string()
    }

    #[must_use]
    pub fn id(&self) -> &GroupId {
        &self.id
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn invite_code(&self) -> &str {
        &self.invite_code
    }

    #[must_use]
    pub fn league(&self) -> &League {
        &self.league
    }

    #[must_use]
    pub fn visibility(&self) -> &Visibility {
        &self.visibility
    }

    #[must_use]
    pub fn members(&self) -> &[Membership] {
        &self.members
    }

    #[must_use]
    pub fn overlay_settings(&self) -> &OverlaySettings {
        &self.overlay.settings
    }

    #[must_use]
    pub fn overlay_token_hash(&self) -> Option<&OverlayTokenHash> {
        self.overlay.token_hash.as_ref()
    }

    #[must_use]
    pub fn created_at(&self) -> &Timestamp {
        &self.created_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group_with_member() -> (Group, UserId, UserId) {
        let owner = UserId::new();
        let member = UserId::new();
        let mut g = Group::create("Test", owner.clone(), League::standard()).unwrap();
        g.join(member.clone()).unwrap();
        (g, owner, member)
    }

    #[test]
    fn create_validates_and_trims_name() {
        assert_eq!(
            Group::create("   ", UserId::new(), League::standard()).unwrap_err(),
            GroupError::InvalidGroupName
        );
        assert_eq!(
            Group::create(&"x".repeat(65), UserId::new(), League::standard()).unwrap_err(),
            GroupError::InvalidGroupName
        );
        assert_eq!(
            Group::create("\u{200b}\u{202e}", UserId::new(), League::standard()).unwrap_err(),
            GroupError::InvalidGroupName
        );
        let g = Group::create("  Raiders ", UserId::new(), League::standard()).unwrap();
        assert_eq!(g.name(), "Raiders");
        assert_eq!(g.invite_code().len(), 8);
        assert_eq!(*g.visibility(), Visibility::Private);
    }

    #[test]
    fn name_length_limit_counts_characters_after_trimming() {
        let create = |n: &str| Group::create(n, UserId::new(), League::standard());
        let max = MAX_GROUP_NAME_LEN;
        assert_eq!(create(&"x".repeat(max - 1)).unwrap().name().len(), max - 1);
        assert_eq!(create(&"x".repeat(max)).unwrap().name().len(), max);
        assert_eq!(
            create(&"x".repeat(max + 1)).unwrap_err(),
            GroupError::InvalidGroupName
        );
        assert_eq!(
            create(&format!("  {}  ", "x".repeat(max)))
                .unwrap()
                .name()
                .len(),
            max
        );
        assert!(create(&"é".repeat(max)).is_ok());
        assert!(create(&"é".repeat(max + 1)).is_err());
        assert!(create("").is_err());
        assert!(create(" \t\n ").is_err());
        assert_eq!(create("a").unwrap().name(), "a");
    }

    #[test]
    fn group_exposes_its_id_and_knows_when_it_has_no_members() {
        let id = GroupId::new();
        let empty = Group::reconstitute(
            id.clone(),
            "Empty".into(),
            "abcd1234".into(),
            Visibility::Private,
            League::standard(),
            vec![],
            now(),
        );
        assert_eq!(empty.id(), &id);
        assert!(empty.is_empty());
        let (g, _, _) = group_with_member();
        assert!(!g.is_empty());
        assert_ne!(g.id(), empty.id());
    }

    #[test]
    fn access_depends_on_membership_and_visibility() {
        let (mut g, owner, member) = group_with_member();
        let stranger = UserId::new();
        for (visibility, outsider) in [
            (Visibility::Private, Access::None),
            (Visibility::Public, Access::Viewer),
        ] {
            g.set_visibility(&owner, visibility).unwrap();
            assert_eq!(g.access_for(Some(&owner)), Access::Owner);
            assert_eq!(g.access_for(Some(&member)), Access::Member);
            assert_eq!(g.access_for(Some(&stranger)), outsider);
            assert_eq!(g.access_for(None), outsider);
        }
    }

    #[test]
    fn only_the_owner_changes_the_league() {
        let (mut g, owner, member) = group_with_member();
        let hc = League::new("Hardcore").unwrap();
        assert_eq!(
            g.set_league(&member, hc.clone()).unwrap_err(),
            GroupError::InsufficientPermission
        );
        assert_eq!(
            g.set_league(&owner, hc.clone()).unwrap(),
            Some(League::standard())
        );
        assert_eq!(g.league(), &hc);
        assert_eq!(g.set_league(&owner, hc).unwrap(), None, "unchanged");
    }

    #[test]
    fn join_twice_fails() {
        let (mut g, _, member) = group_with_member();
        assert_eq!(g.join(member).unwrap_err(), GroupError::AlreadyMember);
    }

    #[test]
    fn owner_cannot_leave_with_members_but_can_when_alone() {
        let (mut g, owner, member) = group_with_member();
        assert_eq!(
            g.leave(&owner).unwrap_err(),
            GroupError::OwnerCannotLeaveWithMembers
        );
        g.leave(&member).unwrap();
        g.leave(&owner).unwrap();
        assert!(g.is_empty());
    }

    #[test]
    fn only_owner_can_kick_and_not_self() {
        let (mut g, owner, member) = group_with_member();
        assert_eq!(
            g.kick(&member, &owner).unwrap_err(),
            GroupError::InsufficientPermission
        );
        assert_eq!(
            g.kick(&owner, &owner).unwrap_err(),
            GroupError::CannotKickSelf
        );
        g.kick(&owner, &member).unwrap();
        assert!(!g.is_member(&member));
    }

    #[test]
    fn owner_only_settings() {
        let (mut g, owner, member) = group_with_member();
        assert!(g.set_visibility(&member, Visibility::Public).is_err());
        assert!(g.regenerate_invite_code(&member).is_err());
        assert!(g.authorize_delete(&member).is_err());

        assert!(g.set_visibility(&owner, Visibility::Public).unwrap());
        assert!(!g.set_visibility(&owner, Visibility::Public).unwrap());
        let old = g.invite_code().to_string();
        g.regenerate_invite_code(&owner).unwrap();
        assert_ne!(old, g.invite_code());
        g.authorize_delete(&owner).unwrap();
    }

    #[test]
    fn only_the_owner_manages_the_overlay() {
        let (mut g, owner, member) = group_with_member();
        let settings = OverlaySettings {
            show_prices: false,
            ..OverlaySettings::default()
        };
        assert_eq!(
            g.issue_overlay_token(&member, false).unwrap_err(),
            GroupError::InsufficientPermission
        );
        assert!(g.disable_overlay(&member).is_err());
        assert!(g.set_overlay_settings(&member, settings).is_err());
        assert!(g.overlay_token_hash().is_none());

        assert_eq!(
            g.issue_overlay_token(&owner, true).unwrap_err(),
            GroupError::OverlayNotEnabled
        );
        let first = g.issue_overlay_token(&owner, false).unwrap();
        assert_eq!(g.overlay_token_hash(), Some(&first.hash()));
        assert_eq!(
            g.issue_overlay_token(&owner, false).unwrap_err(),
            GroupError::OverlayAlreadyEnabled
        );
        let second = g.issue_overlay_token(&owner, true).unwrap();
        assert_ne!(first.hash(), second.hash());
        assert_eq!(g.overlay_token_hash(), Some(&second.hash()));

        assert!(g.set_overlay_settings(&owner, settings).unwrap());
        assert!(!g.set_overlay_settings(&owner, settings).unwrap());
        assert!(g.disable_overlay(&owner).unwrap());
        assert!(!g.disable_overlay(&owner).unwrap());
        assert!(g.overlay_token_hash().is_none());
        assert_eq!(
            *g.overlay_settings(),
            settings,
            "settings outlive the token"
        );
    }

    #[test]
    fn access_levels() {
        let (mut g, owner, member) = group_with_member();
        let stranger = UserId::new();
        assert_eq!(g.access_for(Some(&owner)), Access::Owner);
        assert_eq!(g.access_for(Some(&member)), Access::Member);
        assert_eq!(g.access_for(Some(&stranger)), Access::None);
        assert_eq!(g.access_for(None), Access::None);

        g.set_visibility(&owner, Visibility::Public).unwrap();
        assert_eq!(g.access_for(Some(&stranger)), Access::Viewer);
        assert_eq!(g.access_for(None), Access::Viewer);
        assert!(!Access::Viewer.can_modify());
        assert!(Access::Member.can_modify());
    }
}
