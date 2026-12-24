use async_trait::async_trait;
use poe_queue_domain::audit::value::AuditAction;
use poe_queue_domain::group::error::GroupError;
use poe_queue_domain::group::overlay::{OverlaySettings, OverlayToken};
use poe_queue_domain::group::value::{Access, GroupId, Role, Visibility};
use poe_queue_domain::league::League;
use poe_queue_domain::time::Timestamp;
use poe_queue_domain::user::value::UserId;

#[derive(Debug, thiserror::Error)]
pub enum GroupServiceError {
    /// Also returned for private groups the caller cannot see, so their
    /// existence is not leaked.
    #[error("group not found")]
    NotFound,
    #[error("invalid invite code")]
    InvalidInviteCode,
    #[error("that league isn't available")]
    UnknownLeague,
    #[error(transparent)]
    Domain(#[from] GroupError),
    #[error("internal error: {0}")]
    Internal(String),
}

#[derive(Debug, Clone)]
pub struct GroupSummary {
    pub id: GroupId,
    pub name: String,
    pub member_count: usize,
    pub role: Role,
    pub visibility: Visibility,
    pub league: League,
}

#[derive(Debug, Clone)]
pub struct MemberView {
    pub user_id: UserId,
    pub display_name: String,
    pub role: Role,
    pub joined_at: Timestamp,
}

#[derive(Debug, Clone)]
pub struct AuditView {
    pub actor_name: String,
    pub action: AuditAction,
    pub details: Option<String>,
    pub created_at: Timestamp,
}

/// The stream overlay as the owner sees it in settings.
#[derive(Debug, Clone, Copy)]
pub struct OverlayState {
    /// Whether a link exists. The link itself can't be shown again.
    pub enabled: bool,
    pub settings: OverlaySettings,
}

/// What an overlay link leads to.
#[derive(Debug, Clone)]
pub struct OverlayView {
    pub group_id: GroupId,
    /// The league the overlay's prices are in.
    pub league: League,
    /// Whose board views the overlay's renders count as.
    pub owner: UserId,
    pub settings: OverlaySettings,
}

#[derive(Debug, Clone)]
pub struct GroupView {
    pub id: GroupId,
    pub name: String,
    pub visibility: Visibility,
    pub league: League,
    /// Only present for members.
    pub invite_code: Option<String>,
    pub members: Vec<MemberView>,
    pub audit: Vec<AuditView>,
    pub access: Access,
    /// Only present for the owner.
    pub overlay: Option<OverlayState>,
}

/// What an invite link shows before joining. Holding the code is enough to
/// join, so it may also reveal the group's name, even for a private group.
#[derive(Debug, Clone)]
pub struct InvitePreview {
    pub group_id: GroupId,
    pub name: String,
    pub member_count: usize,
    pub already_member: bool,
}

/// Outcome of a member leaving: the group is removed when its last member leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeaveOutcome {
    Left,
    GroupDeleted,
}

#[async_trait]
pub trait QueryGroups: Send + Sync {
    async fn list_for_user(&self, user_id: &UserId)
    -> Result<Vec<GroupSummary>, GroupServiceError>;
    async fn view(
        &self,
        group_id: &GroupId,
        viewer: Option<&UserId>,
    ) -> Result<GroupView, GroupServiceError>;
    /// The group an invite code leads to, for the invite link page.
    async fn preview_invite(
        &self,
        invite_code: &str,
        viewer: Option<&UserId>,
    ) -> Result<InvitePreview, GroupServiceError>;
    /// The overlay a link token opens, or `None` for an unknown or revoked
    /// token. Holding the token is the whole credential.
    async fn overlay_for_token(
        &self,
        token: &str,
    ) -> Result<Option<OverlayView>, GroupServiceError>;
}

#[async_trait]
pub trait ManageGroups: Send + Sync {
    /// `league` is a league name; `None` uses the default league.
    async fn create(
        &self,
        actor: &UserId,
        name: &str,
        league: Option<&str>,
    ) -> Result<GroupId, GroupServiceError>;
    async fn join(&self, actor: &UserId, invite_code: &str) -> Result<GroupId, GroupServiceError>;
    async fn leave(
        &self,
        actor: &UserId,
        group_id: &GroupId,
    ) -> Result<LeaveOutcome, GroupServiceError>;
    async fn kick(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        target: &UserId,
    ) -> Result<(), GroupServiceError>;
    async fn regenerate_invite_code(
        &self,
        actor: &UserId,
        group_id: &GroupId,
    ) -> Result<(), GroupServiceError>;
    async fn set_visibility(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        visibility: Visibility,
    ) -> Result<(), GroupServiceError>;
    /// Owner only. The league must be selectable (or already the group's).
    async fn set_league(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        league: &str,
    ) -> Result<(), GroupServiceError>;
    /// Owner only. Makes the overlay link; the token comes back once and is
    /// never stored in the clear.
    async fn enable_overlay(
        &self,
        actor: &UserId,
        group_id: &GroupId,
    ) -> Result<OverlayToken, GroupServiceError>;
    /// Owner only. Replaces the token, which stops the old link working.
    async fn regenerate_overlay_token(
        &self,
        actor: &UserId,
        group_id: &GroupId,
    ) -> Result<OverlayToken, GroupServiceError>;
    /// Owner only. Removes the link.
    async fn disable_overlay(
        &self,
        actor: &UserId,
        group_id: &GroupId,
    ) -> Result<(), GroupServiceError>;
    /// Owner only.
    async fn set_overlay_settings(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        settings: OverlaySettings,
    ) -> Result<(), GroupServiceError>;
    async fn delete(&self, actor: &UserId, group_id: &GroupId) -> Result<(), GroupServiceError>;
}
