use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::audit::entity::AuditEntry;
use poe_queue_domain::audit::value::AuditAction;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::group::entity::Group;
use poe_queue_domain::group::error::GroupError;
use poe_queue_domain::group::overlay::{OverlaySettings, OverlayToken, OverlayTokenHash};
use poe_queue_domain::group::value::{GroupId, Visibility};
use poe_queue_domain::league::League;
use poe_queue_domain::user::value::UserId;
use tokio::sync::OwnedMutexGuard;
use tracing::{info, warn};

use super::keyed_locks::KeyedLocks;
use crate::port::inbound::group::{
    AuditView, GroupServiceError, GroupSummary, GroupView, InvitePreview, LeaveOutcome,
    ManageGroups, MemberView, OverlayState, OverlayView, QueryGroups,
};
use crate::port::inbound::league::QueryLeagues;
use crate::port::outbound::RepoError;
use crate::port::outbound::audit_repo::AuditRepository;
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::group_repo::GroupRepository;
use crate::port::outbound::user_repo::UserRepository;

const AUDIT_PAGE_SIZE: u32 = 50;
const UNKNOWN_USER: &str = "(unknown user)";

impl From<RepoError> for GroupServiceError {
    fn from(e: RepoError) -> Self {
        match e {
            RepoError::NotFound => GroupServiceError::NotFound,
            e => GroupServiceError::Internal(e.to_string()),
        }
    }
}

pub struct GroupUseCase {
    groups: Arc<dyn GroupRepository>,
    users: Arc<dyn UserRepository>,
    audit: Arc<dyn AuditRepository>,
    events: Arc<dyn EventPublisher>,
    leagues: Arc<dyn QueryLeagues>,
    /// Serialises read-modify-write cycles per group within this process.
    locks: KeyedLocks<GroupId>,
}

impl GroupUseCase {
    pub fn new(
        groups: Arc<dyn GroupRepository>,
        users: Arc<dyn UserRepository>,
        audit: Arc<dyn AuditRepository>,
        events: Arc<dyn EventPublisher>,
        leagues: Arc<dyn QueryLeagues>,
    ) -> Self {
        Self {
            groups,
            users,
            audit,
            events,
            leagues,
            locks: KeyedLocks::new(),
        }
    }

    /// A league people may pick: a selectable one, or `keep` (a group's
    /// current league, which stays valid after its challenge league ends).
    async fn choosable_league(
        &self,
        name: &str,
        keep: Option<&League>,
    ) -> Result<League, GroupServiceError> {
        let league = League::new(name).map_err(|_| GroupServiceError::UnknownLeague)?;
        if keep == Some(&league) || self.leagues.selectable().await.contains(&league) {
            Ok(league)
        } else {
            Err(GroupServiceError::UnknownLeague)
        }
    }

    async fn load(&self, id: &GroupId) -> Result<Group, GroupServiceError> {
        self.groups
            .find_by_id(id)
            .await?
            .ok_or(GroupServiceError::NotFound)
    }

    /// Codes are matched trimmed and case-insensitively.
    async fn find_by_code(&self, invite_code: &str) -> Result<Group, GroupServiceError> {
        let code = invite_code.trim().to_ascii_lowercase();
        if code.is_empty() {
            return Err(GroupServiceError::InvalidInviteCode);
        }
        self.groups
            .find_by_invite_code(&code)
            .await?
            .ok_or(GroupServiceError::InvalidInviteCode)
    }

    async fn issue_overlay_token(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        replace: bool,
    ) -> Result<OverlayToken, GroupServiceError> {
        let (_guard, mut group) = self.begin(actor, group_id).await?;
        let token = group.issue_overlay_token(actor, replace)?;
        self.groups.save(&group).await?;
        self.record(group_id, actor, AuditAction::OverlayLinkCreated, None)
            .await;
        self.events.publish(DomainEvent::GroupSettingsChanged {
            group_id: group_id.clone(),
        });
        Ok(token)
    }

    async fn lock(&self, id: &GroupId) -> OwnedMutexGuard<()> {
        self.locks.lock(id).await
    }

    /// Lock a group the actor belongs to and load it. Hold the guard until
    /// the change is saved.
    async fn begin(
        &self,
        actor: &UserId,
        id: &GroupId,
    ) -> Result<(OwnedMutexGuard<()>, Group), GroupServiceError> {
        let guard = self.lock(id).await;
        let group = self.load_as_member(id, actor).await?;
        Ok((guard, group))
    }

    /// Delete a group whose lock the caller holds.
    async fn delete_locked(&self, id: &GroupId) -> Result<(), GroupServiceError> {
        self.groups.delete(id).await?;
        self.events.publish(DomainEvent::GroupDeleted {
            group_id: id.clone(),
        });
        Ok(())
    }

    /// Load a group the actor belongs to. Non-members get `NotFound` unless
    /// the group is public, in which case they get `NotAMember`.
    async fn load_as_member(
        &self,
        id: &GroupId,
        actor: &UserId,
    ) -> Result<Group, GroupServiceError> {
        let group = self.load(id).await?;
        let access = group.access_for(Some(actor));
        if !access.can_view() {
            return Err(GroupServiceError::NotFound);
        }
        if !access.can_modify() {
            return Err(GroupError::NotAMember.into());
        }
        Ok(group)
    }

    /// Audit writes never fail the mutation that already succeeded.
    async fn record(
        &self,
        group_id: &GroupId,
        actor: &UserId,
        action: AuditAction,
        details: Option<String>,
    ) {
        let entry = AuditEntry::new(group_id.clone(), actor.clone(), action, details);
        if let Err(e) = self.audit.append(&entry).await {
            warn!(group_id = %group_id.as_uuid(), %action, error = %e, "failed to write audit entry");
        }
    }

    async fn display_name(&self, id: &UserId) -> String {
        self.users
            .display_names(std::slice::from_ref(id))
            .await
            .ok()
            .and_then(|mut m| m.remove(id))
            .unwrap_or_else(|| UNKNOWN_USER.to_string())
    }
}

#[async_trait]
impl QueryGroups for GroupUseCase {
    async fn list_for_user(
        &self,
        user_id: &UserId,
    ) -> Result<Vec<GroupSummary>, GroupServiceError> {
        let groups = self.groups.list_for_user(user_id).await?;
        Ok(groups
            .into_iter()
            .filter_map(|g| {
                let role = *g.find_member(user_id)?.role();
                Some(GroupSummary {
                    id: g.id().clone(),
                    name: g.name().to_string(),
                    member_count: g.members().len(),
                    role,
                    visibility: *g.visibility(),
                    league: g.league().clone(),
                })
            })
            .collect())
    }

    async fn preview_invite(
        &self,
        invite_code: &str,
        viewer: Option<&UserId>,
    ) -> Result<InvitePreview, GroupServiceError> {
        let group = self.find_by_code(invite_code).await?;
        Ok(InvitePreview {
            group_id: group.id().clone(),
            name: group.name().to_string(),
            member_count: group.members().len(),
            already_member: viewer.is_some_and(|v| group.is_member(v)),
        })
    }

    async fn overlay_for_token(
        &self,
        token: &str,
    ) -> Result<Option<OverlayView>, GroupServiceError> {
        let hash = OverlayTokenHash::of(token);
        Ok(self
            .groups
            .overlay_by_token(&hash)
            .await?
            .map(|t| OverlayView {
                group_id: t.group_id,
                league: t.league,
                owner: t.owner,
                settings: t.settings,
            }))
    }

    async fn view(
        &self,
        group_id: &GroupId,
        viewer: Option<&UserId>,
    ) -> Result<GroupView, GroupServiceError> {
        let group = self.load(group_id).await?;
        let access = group.access_for(viewer);
        if !access.can_view() {
            return Err(GroupServiceError::NotFound);
        }

        let audit = self.audit.list_for_group(group_id, AUDIT_PAGE_SIZE).await?;

        let mut ids: Vec<UserId> = group
            .members()
            .iter()
            .map(|m| m.user_id().clone())
            .collect();
        ids.extend(audit.iter().map(|a| a.actor_id().clone()));
        ids.sort_by_key(|id| *id.as_uuid());
        ids.dedup();
        let names = self.users.display_names(&ids).await?;
        let name_of = |id: &UserId| {
            names
                .get(id)
                .cloned()
                .unwrap_or_else(|| UNKNOWN_USER.to_string())
        };

        let mut members: Vec<MemberView> = group
            .members()
            .iter()
            .map(|m| MemberView {
                user_id: m.user_id().clone(),
                display_name: name_of(m.user_id()),
                role: *m.role(),
                joined_at: *m.joined_at(),
            })
            .collect();
        // Owner first, then by join date.
        members.sort_by_key(|m| {
            (
                m.role != poe_queue_domain::group::value::Role::Owner,
                m.joined_at,
            )
        });

        let audit = audit
            .iter()
            .map(|a| AuditView {
                actor_name: name_of(a.actor_id()),
                action: *a.action(),
                details: a.details().map(str::to_string),
                created_at: *a.created_at(),
            })
            .collect();

        Ok(GroupView {
            id: group.id().clone(),
            name: group.name().to_string(),
            visibility: *group.visibility(),
            league: group.league().clone(),
            invite_code: access.can_modify().then(|| group.invite_code().to_string()),
            members,
            audit,
            access,
            overlay: access.is_owner().then(|| OverlayState {
                enabled: group.overlay_token_hash().is_some(),
                settings: *group.overlay_settings(),
            }),
        })
    }
}

#[async_trait]
impl ManageGroups for GroupUseCase {
    async fn create(
        &self,
        actor: &UserId,
        name: &str,
        league: Option<&str>,
    ) -> Result<GroupId, GroupServiceError> {
        let league = match league.map(str::trim).filter(|l| !l.is_empty()) {
            Some(name) => self.choosable_league(name, None).await?,
            None => self.leagues.default_league().await,
        };
        let group = Group::create(name, actor.clone(), league)?;
        self.groups.create(&group).await?;
        self.record(
            group.id(),
            actor,
            AuditAction::GroupCreated,
            Some(group.name().to_string()),
        )
        .await;
        info!(group_id = %group.id().as_uuid(), "group created");
        Ok(group.id().clone())
    }

    async fn join(&self, actor: &UserId, invite_code: &str) -> Result<GroupId, GroupServiceError> {
        let invited = self.find_by_code(invite_code).await?;
        let _guard = self.lock(invited.id()).await;
        // The code may have been replaced, or the group deleted, before the
        // lock was ours.
        let mut group = self
            .groups
            .find_by_id(invited.id())
            .await?
            .filter(|g| g.invite_code() == invited.invite_code())
            .ok_or(GroupServiceError::InvalidInviteCode)?;
        group.join(actor.clone())?;
        self.groups.save(&group).await?;
        self.record(group.id(), actor, AuditAction::MemberJoined, None)
            .await;
        self.events.publish(DomainEvent::MembersChanged {
            group_id: group.id().clone(),
        });
        info!(group_id = %group.id().as_uuid(), user_id = %actor.as_uuid(), "member joined");
        Ok(group.id().clone())
    }

    async fn leave(
        &self,
        actor: &UserId,
        group_id: &GroupId,
    ) -> Result<LeaveOutcome, GroupServiceError> {
        let (_guard, mut group) = self.begin(actor, group_id).await?;
        group.leave(actor)?;
        if group.is_empty() {
            self.delete_locked(group_id).await?;
            info!(group_id = %group_id.as_uuid(), "last member left; group deleted");
            return Ok(LeaveOutcome::GroupDeleted);
        }
        self.groups.save(&group).await?;
        self.record(group_id, actor, AuditAction::MemberLeft, None)
            .await;
        self.events.publish(DomainEvent::MembersChanged {
            group_id: group_id.clone(),
        });
        Ok(LeaveOutcome::Left)
    }

    async fn kick(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        target: &UserId,
    ) -> Result<(), GroupServiceError> {
        let (_guard, mut group) = self.begin(actor, group_id).await?;
        group.kick(actor, target)?;
        self.groups.save(&group).await?;
        let target_name = self.display_name(target).await;
        self.record(
            group_id,
            actor,
            AuditAction::MemberKicked,
            Some(target_name),
        )
        .await;
        self.events.publish(DomainEvent::MembersChanged {
            group_id: group_id.clone(),
        });
        Ok(())
    }

    async fn regenerate_invite_code(
        &self,
        actor: &UserId,
        group_id: &GroupId,
    ) -> Result<(), GroupServiceError> {
        let (_guard, mut group) = self.begin(actor, group_id).await?;
        group.regenerate_invite_code(actor)?;
        self.groups.save(&group).await?;
        self.record(group_id, actor, AuditAction::InviteCodeRegenerated, None)
            .await;
        self.events.publish(DomainEvent::GroupSettingsChanged {
            group_id: group_id.clone(),
        });
        Ok(())
    }

    async fn set_visibility(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        visibility: Visibility,
    ) -> Result<(), GroupServiceError> {
        let (_guard, mut group) = self.begin(actor, group_id).await?;
        let previous = *group.visibility();
        if group.set_visibility(actor, visibility)? {
            self.groups.save(&group).await?;
            self.record(
                group_id,
                actor,
                AuditAction::GroupVisibilityChanged,
                Some(format!("{previous} \u{2192} {visibility}")),
            )
            .await;
            self.events.publish(DomainEvent::GroupSettingsChanged {
                group_id: group_id.clone(),
            });
        }
        Ok(())
    }

    async fn set_league(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        league: &str,
    ) -> Result<(), GroupServiceError> {
        let (_guard, mut group) = self.begin(actor, group_id).await?;
        let league = self.choosable_league(league, Some(group.league())).await?;
        if let Some(previous) = group.set_league(actor, league.clone())? {
            self.groups.save(&group).await?;
            self.record(
                group_id,
                actor,
                AuditAction::GroupLeagueChanged,
                Some(format!("{previous} \u{2192} {league}")),
            )
            .await;
            self.events.publish(DomainEvent::GroupSettingsChanged {
                group_id: group_id.clone(),
            });
            info!(group_id = %group_id.as_uuid(), %league, "group league changed");
        }
        Ok(())
    }

    async fn enable_overlay(
        &self,
        actor: &UserId,
        group_id: &GroupId,
    ) -> Result<OverlayToken, GroupServiceError> {
        self.issue_overlay_token(actor, group_id, false).await
    }

    async fn regenerate_overlay_token(
        &self,
        actor: &UserId,
        group_id: &GroupId,
    ) -> Result<OverlayToken, GroupServiceError> {
        self.issue_overlay_token(actor, group_id, true).await
    }

    async fn disable_overlay(
        &self,
        actor: &UserId,
        group_id: &GroupId,
    ) -> Result<(), GroupServiceError> {
        let (_guard, mut group) = self.begin(actor, group_id).await?;
        if group.disable_overlay(actor)? {
            self.groups.save(&group).await?;
            self.record(group_id, actor, AuditAction::OverlayLinkDisabled, None)
                .await;
            self.events.publish(DomainEvent::GroupSettingsChanged {
                group_id: group_id.clone(),
            });
        }
        Ok(())
    }

    async fn set_overlay_settings(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        settings: OverlaySettings,
    ) -> Result<(), GroupServiceError> {
        let (_guard, mut group) = self.begin(actor, group_id).await?;
        if group.set_overlay_settings(actor, settings)? {
            self.groups.save(&group).await?;
            self.record(group_id, actor, AuditAction::OverlaySettingsChanged, None)
                .await;
            self.events.publish(DomainEvent::GroupSettingsChanged {
                group_id: group_id.clone(),
            });
        }
        Ok(())
    }

    async fn delete(&self, actor: &UserId, group_id: &GroupId) -> Result<(), GroupServiceError> {
        let (_guard, group) = self.begin(actor, group_id).await?;
        group.authorize_delete(actor)?;
        self.delete_locked(group_id).await?;
        info!(group_id = %group_id.as_uuid(), "group deleted");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use poe_queue_domain::group::value::Access;

    use super::*;
    use crate::port::outbound::events::RecordedEvents;
    use crate::port::outbound::league_repo::KnownLeague;
    use crate::testing::{MemAudit, MemDisplayNames, MemGroups, MemLeagues};
    use crate::usecase::league::LeagueUseCase;

    fn setup() -> (GroupUseCase, Arc<MemGroups>, Arc<RecordedEvents>) {
        let groups = Arc::new(MemGroups::default());
        let events = Arc::new(RecordedEvents::default());
        let known = ["Conquerors", "HC Conquerors", "Standard", "Runes of Aldur"]
            .iter()
            .map(|n| KnownLeague {
                league: League::new(n).unwrap(),
                is_current: n.contains("Conquerors"),
            })
            .collect();
        let leagues = Arc::new(MemLeagues {
            known: std::sync::Mutex::new(known),
            ..Default::default()
        });
        let uc = GroupUseCase::new(
            groups.clone(),
            Arc::new(MemDisplayNames::default()),
            Arc::new(MemAudit::default()),
            events.clone(),
            Arc::new(LeagueUseCase::new(leagues, None)),
        );
        (uc, groups, events)
    }

    #[tokio::test]
    async fn groups_get_a_league_and_owners_change_it() {
        let (uc, groups, events) = setup();
        let owner = UserId::new();
        let id = uc.create(&owner, "Raiders", None).await.unwrap();
        let league = |g: &Group| g.league().as_str().to_string();
        let load = || async { groups.find_by_id(&id).await.unwrap().unwrap() };
        assert_eq!(
            league(&load().await),
            "Conquerors",
            "default: current softcore"
        );

        let hc = uc
            .create(&owner, "HC", Some("HC Conquerors"))
            .await
            .unwrap();
        assert_eq!(
            groups
                .find_by_id(&hc)
                .await
                .unwrap()
                .unwrap()
                .league()
                .as_str(),
            "HC Conquerors"
        );
        for bad in ["Runes of Aldur", "Made Up", ""] {
            if bad.is_empty() {
                continue; // blank means default
            }
            assert!(
                matches!(
                    uc.create(&owner, "X", Some(bad)).await,
                    Err(GroupServiceError::UnknownLeague)
                ),
                "{bad}"
            );
        }

        events.take();
        uc.set_league(&owner, &id, "Standard").await.unwrap();
        assert_eq!(league(&load().await), "Standard");
        assert_eq!(
            events.take(),
            [DomainEvent::GroupSettingsChanged {
                group_id: id.clone()
            }]
        );
        uc.set_league(&owner, &id, "Standard").await.unwrap();
        assert!(events.take().is_empty(), "no change, no event");

        let member = UserId::new();
        let code = invite_code(&groups, &id).await;
        uc.join(&member, &code).await.unwrap();
        assert!(matches!(
            uc.set_league(&member, &id, "Conquerors").await,
            Err(GroupServiceError::Domain(
                GroupError::InsufficientPermission
            ))
        ));
        let view = uc.view(&id, Some(&owner)).await.unwrap();
        assert_eq!(view.league.as_str(), "Standard");
        assert!(
            view.audit
                .iter()
                .any(|a| a.action == AuditAction::GroupLeagueChanged
                    && a.details.as_deref() == Some("Conquerors \u{2192} Standard"))
        );
    }

    #[tokio::test]
    async fn an_ended_league_stays_valid_for_groups_already_in_it() {
        let (uc, groups, _) = setup();
        let owner = UserId::new();
        let id = uc.create(&owner, "Old", None).await.unwrap();
        // Simulate a group created while "Runes of Aldur" was running.
        let mut g = groups.find_by_id(&id).await.unwrap().unwrap();
        g.set_league(&owner, League::new("Runes of Aldur").unwrap())
            .unwrap();
        groups.save(&g).await.unwrap();
        uc.set_league(&owner, &id, "Runes of Aldur").await.unwrap();
        assert!(matches!(
            uc.set_league(&owner, &id, "Forbidden Rites").await,
            Err(GroupServiceError::UnknownLeague)
        ));
    }

    async fn invite_code(groups: &MemGroups, id: &GroupId) -> String {
        groups
            .find_by_id(id)
            .await
            .unwrap()
            .unwrap()
            .invite_code()
            .to_string()
    }

    #[tokio::test]
    async fn preview_invite_shows_the_group_and_membership() {
        let (uc, groups, _) = setup();
        let owner = UserId::new();
        let id = uc.create(&owner, "Raiders", None).await.unwrap();
        let code = invite_code(&groups, &id).await;

        let anon = uc.preview_invite(&code.to_uppercase(), None).await.unwrap();
        assert_eq!(anon.group_id, id);
        assert_eq!(anon.name, "Raiders");
        assert_eq!(anon.member_count, 1);
        assert!(!anon.already_member);
        assert!(
            !uc.preview_invite(&code, Some(&UserId::new()))
                .await
                .unwrap()
                .already_member
        );
        assert!(
            uc.preview_invite(&code, Some(&owner))
                .await
                .unwrap()
                .already_member
        );
        assert!(matches!(
            uc.preview_invite("nope1234", None).await,
            Err(GroupServiceError::InvalidInviteCode)
        ));
    }

    #[tokio::test]
    async fn create_join_and_view() {
        let (uc, groups, _) = setup();
        let owner = UserId::new();
        let member = UserId::new();
        let id = uc.create(&owner, "Raiders", None).await.unwrap();
        let code = invite_code(&groups, &id).await;

        let joined = uc
            .join(&member, &format!("  {}  ", code.to_uppercase()))
            .await
            .unwrap();
        assert_eq!(joined, id);

        let view = uc.view(&id, Some(&member)).await.unwrap();
        assert_eq!(view.access, Access::Member);
        assert_eq!(view.members.len(), 2);
        assert_eq!(view.members[0].user_id, owner);
        assert_eq!(view.invite_code.as_deref(), Some(code.as_str()));
        assert_eq!(view.audit[0].action, AuditAction::MemberJoined);
        assert_eq!(view.audit[1].action, AuditAction::GroupCreated);

        let summaries = uc.list_for_user(&member).await.unwrap();
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].member_count, 2);
    }

    #[tokio::test]
    async fn bad_invite_code() {
        let (uc, _, _) = setup();
        assert!(matches!(
            uc.join(&UserId::new(), "nope").await,
            Err(GroupServiceError::InvalidInviteCode)
        ));
    }

    #[tokio::test]
    async fn private_hidden_public_readonly() {
        let (uc, _, _) = setup();
        let owner = UserId::new();
        let stranger = UserId::new();
        let id = uc.create(&owner, "G", None).await.unwrap();

        assert!(matches!(
            uc.view(&id, None).await,
            Err(GroupServiceError::NotFound)
        ));
        assert!(matches!(
            uc.leave(&stranger, &id).await,
            Err(GroupServiceError::NotFound)
        ));

        uc.set_visibility(&owner, &id, Visibility::Public)
            .await
            .unwrap();
        let view = uc.view(&id, None).await.unwrap();
        assert_eq!(view.access, Access::Viewer);
        assert!(
            view.invite_code.is_none(),
            "invite code must not leak to non-members"
        );
        assert_eq!(
            view.audit[0].details.as_deref(),
            Some("private \u{2192} public")
        );

        assert!(matches!(
            uc.regenerate_invite_code(&stranger, &id).await,
            Err(GroupServiceError::Domain(GroupError::NotAMember))
        ));
    }

    #[tokio::test]
    async fn member_cannot_manage_owner_can() {
        let (uc, groups, _) = setup();
        let owner = UserId::new();
        let member = UserId::new();
        let id = uc.create(&owner, "G", None).await.unwrap();
        uc.join(&member, &invite_code(&groups, &id).await)
            .await
            .unwrap();

        for res in [
            uc.set_visibility(&member, &id, Visibility::Public).await,
            uc.regenerate_invite_code(&member, &id).await,
            uc.kick(&member, &id, &owner).await,
            uc.delete(&member, &id).await,
        ] {
            assert!(matches!(
                res,
                Err(GroupServiceError::Domain(
                    GroupError::InsufficientPermission
                ))
            ));
        }

        uc.kick(&owner, &id, &member).await.unwrap();
        assert!(uc.list_for_user(&member).await.unwrap().is_empty());
        uc.delete(&owner, &id).await.unwrap();
        assert!(matches!(
            uc.view(&id, Some(&owner)).await,
            Err(GroupServiceError::NotFound)
        ));
    }

    #[tokio::test]
    async fn only_the_owner_manages_the_overlay_and_the_token_opens_it() {
        use poe_queue_domain::group::overlay::{OverlayDepth, OverlayLayout};

        let (uc, groups, events) = setup();
        let (owner, member) = (UserId::new(), UserId::new());
        let id = uc.create(&owner, "Raiders", None).await.unwrap();
        let code = groups
            .find_by_id(&id)
            .await
            .unwrap()
            .unwrap()
            .invite_code()
            .to_string();
        uc.join(&member, &code).await.unwrap();

        let settings = OverlaySettings {
            depth: OverlayDepth::new(5).unwrap(),
            layout: OverlayLayout::Vertical,
            show_prices: false,
        };
        let refused = |r: Result<(), GroupServiceError>| {
            matches!(
                r,
                Err(GroupServiceError::Domain(
                    GroupError::InsufficientPermission
                ))
            )
        };
        assert!(matches!(
            uc.enable_overlay(&member, &id).await,
            Err(GroupServiceError::Domain(
                GroupError::InsufficientPermission
            ))
        ));
        assert!(matches!(
            uc.regenerate_overlay_token(&member, &id).await,
            Err(GroupServiceError::Domain(
                GroupError::InsufficientPermission
            ))
        ));
        assert!(refused(uc.disable_overlay(&member, &id).await));
        assert!(refused(
            uc.set_overlay_settings(&member, &id, settings).await
        ));
        assert!(
            uc.view(&id, Some(&member)).await.unwrap().overlay.is_none(),
            "members don't see the overlay section"
        );

        events.take();
        let first = uc.enable_overlay(&owner, &id).await.unwrap();
        assert_eq!(
            events.take(),
            [DomainEvent::GroupSettingsChanged {
                group_id: id.clone()
            }]
        );
        let opened = uc.overlay_for_token(first.as_str()).await.unwrap().unwrap();
        assert_eq!(opened.group_id, id);
        assert_eq!(opened.settings, OverlaySettings::default());
        assert!(
            matches!(
                uc.enable_overlay(&owner, &id).await,
                Err(GroupServiceError::Domain(GroupError::OverlayAlreadyEnabled))
            ),
            "a second enable must not cut off the link in use"
        );

        uc.set_overlay_settings(&owner, &id, settings)
            .await
            .unwrap();
        let state = uc.view(&id, Some(&owner)).await.unwrap().overlay.unwrap();
        assert!(state.enabled);
        assert_eq!(state.settings, settings);
        let opened = uc.overlay_for_token(first.as_str()).await.unwrap().unwrap();
        assert_eq!(opened.settings, settings);

        let second = uc.regenerate_overlay_token(&owner, &id).await.unwrap();
        assert!(
            uc.overlay_for_token(first.as_str())
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            uc.overlay_for_token(second.as_str())
                .await
                .unwrap()
                .is_some()
        );

        uc.disable_overlay(&owner, &id).await.unwrap();
        assert!(
            uc.overlay_for_token(second.as_str())
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            !uc.view(&id, Some(&owner))
                .await
                .unwrap()
                .overlay
                .unwrap()
                .enabled
        );
        assert!(uc.overlay_for_token("").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn last_member_leaving_deletes_group() {
        let (uc, groups, _) = setup();
        let owner = UserId::new();
        let member = UserId::new();
        let id = uc.create(&owner, "G", None).await.unwrap();
        uc.join(&member, &invite_code(&groups, &id).await)
            .await
            .unwrap();

        assert!(matches!(
            uc.leave(&owner, &id).await,
            Err(GroupServiceError::Domain(
                GroupError::OwnerCannotLeaveWithMembers
            ))
        ));
        assert_eq!(uc.leave(&member, &id).await.unwrap(), LeaveOutcome::Left);
        assert_eq!(
            uc.leave(&owner, &id).await.unwrap(),
            LeaveOutcome::GroupDeleted
        );
        assert!(groups.find_by_id(&id).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn changes_are_published_after_saving() {
        let (uc, groups, events) = setup();
        let owner = UserId::new();
        let member = UserId::new();
        let id = uc.create(&owner, "G", None).await.unwrap();
        // Nobody can be watching a group that didn't exist.
        assert_eq!(events.take(), Vec::new());

        let members = DomainEvent::MembersChanged {
            group_id: id.clone(),
        };
        let settings = DomainEvent::GroupSettingsChanged {
            group_id: id.clone(),
        };
        uc.join(&member, &invite_code(&groups, &id).await)
            .await
            .unwrap();
        uc.kick(&owner, &id, &member).await.unwrap();
        uc.join(&member, &invite_code(&groups, &id).await)
            .await
            .unwrap();
        uc.leave(&member, &id).await.unwrap();
        assert_eq!(
            events.take(),
            [members.clone(), members.clone(), members.clone(), members]
        );

        uc.set_visibility(&owner, &id, Visibility::Public)
            .await
            .unwrap();
        // Unchanged visibility is a no-op and publishes nothing.
        uc.set_visibility(&owner, &id, Visibility::Public)
            .await
            .unwrap();
        uc.regenerate_invite_code(&owner, &id).await.unwrap();
        assert_eq!(events.take(), [settings.clone(), settings]);

        // A rejected change publishes nothing.
        assert!(uc.delete(&member, &id).await.is_err());
        assert_eq!(events.take(), Vec::new());

        uc.delete(&owner, &id).await.unwrap();
        assert_eq!(events.take(), [DomainEvent::GroupDeleted { group_id: id }]);
    }

    #[tokio::test]
    async fn concurrent_joins_all_count() {
        let (uc, groups, _) = setup();
        let id = uc.create(&UserId::new(), "G", None).await.unwrap();
        let code = invite_code(&groups, &id).await;
        let users: Vec<UserId> = (0..3).map(|_| UserId::new()).collect();

        let (a, b, c) = tokio::join!(
            uc.join(&users[0], &code),
            uc.join(&users[1], &code),
            uc.join(&users[2], &code),
        );
        for joined in [a, b, c] {
            assert_eq!(joined.unwrap(), id);
        }
        let group = groups.find_by_id(&id).await.unwrap().unwrap();
        assert_eq!(group.members().len(), 4);
    }

    #[tokio::test]
    async fn concurrent_owner_changes_all_apply() {
        let (uc, groups, _) = setup();
        let (owner, kicked, left) = (UserId::new(), UserId::new(), UserId::new());
        let id = uc.create(&owner, "G", None).await.unwrap();
        let code = invite_code(&groups, &id).await;
        uc.join(&kicked, &code).await.unwrap();
        uc.join(&left, &code).await.unwrap();

        let (kick, leave, league, visibility, regenerate) = tokio::join!(
            uc.kick(&owner, &id, &kicked),
            uc.leave(&left, &id),
            uc.set_league(&owner, &id, "Standard"),
            uc.set_visibility(&owner, &id, Visibility::Public),
            uc.regenerate_invite_code(&owner, &id),
        );
        kick.unwrap();
        leave.unwrap();
        league.unwrap();
        visibility.unwrap();
        regenerate.unwrap();

        let group = groups.find_by_id(&id).await.unwrap().unwrap();
        assert_eq!(group.members().len(), 1);
        assert_eq!(group.league().as_str(), "Standard");
        assert!(group.is_public());
        assert_ne!(group.invite_code(), code);
    }

    #[tokio::test]
    async fn a_replaced_invite_code_stops_a_join_already_under_way() {
        let (uc, groups, _) = setup();
        let owner = UserId::new();
        let id = uc.create(&owner, "G", None).await.unwrap();
        let code = invite_code(&groups, &id).await;

        let guard = uc.lock(&id).await;
        let late = UserId::new();
        let (joined, ()) = tokio::join!(uc.join(&late, &code), async {
            let mut group = groups.find_by_id(&id).await.unwrap().unwrap();
            group.regenerate_invite_code(&owner).unwrap();
            groups.save(&group).await.unwrap();
            drop(guard);
        });
        assert!(matches!(joined, Err(GroupServiceError::InvalidInviteCode)));
        assert!(uc.list_for_user(&late).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_deleted_group_stays_deleted() {
        let (uc, groups, _) = setup();
        let owner = UserId::new();
        let id = uc.create(&owner, "G", None).await.unwrap();
        let code = invite_code(&groups, &id).await;
        let late = UserId::new();

        let (deleted, regenerated, joined) = tokio::join!(
            uc.delete(&owner, &id),
            uc.regenerate_invite_code(&owner, &id),
            uc.join(&late, &code),
        );
        deleted.unwrap();
        // Either may run before the delete; none may undo it.
        assert!(matches!(
            regenerated,
            Ok(()) | Err(GroupServiceError::NotFound)
        ));
        assert!(matches!(
            joined,
            Ok(_) | Err(GroupServiceError::InvalidInviteCode)
        ));
        assert!(groups.find_by_id(&id).await.unwrap().is_none());
    }
}
