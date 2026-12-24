use askama::Template;
use axum::extract::{Extension, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};

use poe_queue_application::port::inbound::auth::AuthenticatedUser;
use poe_queue_application::port::inbound::group::{
    AuditView, GroupView, MemberView, OverlayState, QueryGroups,
};
use poe_queue_application::port::inbound::league::QueryLeagues;
use poe_queue_domain::audit::value::AuditAction;
use poe_queue_domain::group::overlay::OverlayLayout;
use poe_queue_domain::group::value::{Role, Visibility};
use poe_queue_domain::league::League;
use poe_queue_domain::time::{to_db_string, to_display_string};
use poe_queue_domain::user::value::UserId;

use super::error::AppError;
use super::queue::{AddResultRow, BoardRows};
use crate::state::AppState;
use poe_queue_application::port::inbound::item::MIN_QUERY_LEN;

pub fn render_template(template: &impl Template) -> Response {
    match template.render() {
        Ok(html) => Html(html).into_response(),
        Err(e) => {
            tracing::error!("template render error: {}", e);
            (StatusCode::INTERNAL_SERVER_ERROR, "render error").into_response()
        }
    }
}

#[derive(Template)]
#[template(path = "pages/login.html")]
pub struct LoginPage {
    pub error: Option<String>,
    /// Where to go after success, already checked by `safe_next`.
    pub next: Option<String>,
}

impl IntoResponse for LoginPage {
    fn into_response(self) -> Response {
        render_template(&self)
    }
}

#[derive(Template)]
#[template(path = "pages/register.html")]
pub struct RegisterPage {
    pub error: Option<String>,
    /// Where to go after success, already checked by `safe_next`.
    pub next: Option<String>,
}

impl IntoResponse for RegisterPage {
    fn into_response(self) -> Response {
        render_template(&self)
    }
}

#[derive(Template)]
#[template(path = "pages/dashboard.html")]
pub struct DashboardPage {
    pub user: AuthenticatedUser,
    pub groups: Vec<GroupSummary>,
    pub error: Option<String>,
    /// For the create form: the leagues on offer, the default selected.
    pub leagues: Vec<League>,
    pub default_league: League,
}

impl IntoResponse for DashboardPage {
    fn into_response(self) -> Response {
        render_template(&self)
    }
}

pub struct GroupSummary {
    pub id: String,
    pub name: String,
    pub member_count: usize,
    pub is_owner: bool,
    pub is_public: bool,
    pub league: League,
}

#[derive(serde::Deserialize, Default)]
pub struct NextParam {
    pub next: Option<String>,
}

/// Accept `next` only as an invite path (`/invite/<letters and digits>`), so
/// it can never send anyone to another site or anywhere unexpected.
#[must_use]
pub fn safe_next(next: Option<&str>) -> Option<String> {
    let code = next?.strip_prefix("/invite/")?;
    let valid =
        !code.is_empty() && code.len() <= 32 && code.chars().all(|c| c.is_ascii_alphanumeric());
    valid.then(|| format!("/invite/{code}"))
}

pub async fn login_page(Query(q): Query<NextParam>) -> LoginPage {
    LoginPage {
        error: None,
        next: safe_next(q.next.as_deref()),
    }
}

pub async fn register_page(Query(q): Query<NextParam>) -> RegisterPage {
    RegisterPage {
        error: None,
        next: safe_next(q.next.as_deref()),
    }
}

/// Gathers the dashboard for `user`.
///
/// # Errors
///
/// Returns an [`AppError`] when the group list can't be loaded.
pub async fn build_dashboard(
    state: &AppState,
    user: AuthenticatedUser,
    error: Option<String>,
) -> Result<DashboardPage, AppError> {
    let groups = state
        .groups
        .list_for_user(&user.user_id)
        .await?
        .into_iter()
        .map(|g| GroupSummary {
            id: g.id.as_uuid().to_string(),
            name: g.name,
            member_count: g.member_count,
            is_owner: g.role == Role::Owner,
            is_public: g.visibility == Visibility::Public,
            league: g.league,
        })
        .collect();
    Ok(DashboardPage {
        user,
        groups,
        error,
        leagues: state.leagues.selectable().await,
        default_league: state.leagues.default_league().await,
    })
}

/// Renders the dashboard.
///
/// # Errors
///
/// Returns an [`AppError`] when it can't be built or rendered.
pub async fn dashboard_page(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
) -> Result<DashboardPage, AppError> {
    build_dashboard(&state, user, None).await
}

// ---------------------------------------------------------------------------
// Group page
// ---------------------------------------------------------------------------

#[derive(Template)]
#[template(path = "pages/group.html")]
pub struct GroupPage {
    pub user: Option<AuthenticatedUser>,
    pub id: String,
    pub name: String,
    pub is_public: bool,
    /// Prices on the page are in this league.
    pub league: League,
    /// For the owner's settings; empty for everyone else.
    pub leagues: Vec<League>,
    pub invite_code: Option<String>,
    /// Prefix for the invite link; empty means the browser's address.
    pub invite_base: String,
    pub can_modify: bool,
    pub is_owner: bool,
    /// Owner only: the stream overlay's settings.
    pub overlay: Option<OverlayPanel>,
    pub members: Vec<MemberRow>,
    pub error: Option<String>,
    pub board: BoardRows,
    pub add_query: String,
    pub add_results: Vec<AddResultRow>,
    pub min_query_len: usize,
}

impl IntoResponse for GroupPage {
    fn into_response(self) -> Response {
        render_template(&self)
    }
}

pub struct MemberRow {
    pub user_id: String,
    pub display_name: String,
    pub is_owner: bool,
    pub is_self: bool,
}

pub struct AuditRow {
    pub actor_name: String,
    pub label: &'static str,
    pub details: Option<String>,
    /// RFC 3339, for the `<time datetime>` attribute.
    pub timestamp: String,
    /// Human-readable UTC time.
    pub display_time: String,
}

impl GroupPage {
    #[must_use]
    pub fn from_view(
        view: GroupView,
        user: Option<AuthenticatedUser>,
        error: Option<String>,
        board: BoardRows,
        add_query: String,
        add_results: Vec<AddResultRow>,
    ) -> Self {
        let self_id = user.as_ref().map(|u| u.user_id.clone());
        Self {
            id: view.id.as_uuid().to_string(),
            is_public: view.visibility == Visibility::Public,
            can_modify: view.access.can_modify(),
            is_owner: view.access.is_owner(),
            overlay: view.overlay.map(OverlayPanel::new),
            members: member_rows(view.members, self_id.as_ref()),
            name: view.name,
            league: view.league,
            leagues: vec![],
            invite_code: view.invite_code,
            invite_base: String::new(),
            user,
            error,
            board,
            add_query,
            add_results,
            min_query_len: MIN_QUERY_LEN,
        }
    }
}

/// The owner's overlay settings card.
pub struct OverlayPanel {
    pub state: OverlayState,
    /// The link made by the request being answered; never stored.
    pub link: Option<String>,
    /// On the page itself, rather than loaded after first paint.
    pub open: bool,
    /// The overlay as it is now, for the owner to check the settings.
    pub preview: Option<OverlayPreview>,
}

pub struct OverlayPreview {
    pub html: String,
    pub empty: bool,
}

impl OverlayPanel {
    #[must_use]
    pub fn new(state: OverlayState) -> Self {
        Self {
            state,
            link: None,
            open: false,
            preview: None,
        }
    }
}

/// The overlay settings card, loaded after first paint.
#[derive(Template)]
#[template(path = "partials/overlay.html")]
pub struct OverlayFragment {
    pub id: String,
    pub overlay: Option<OverlayPanel>,
}

/// Activity entries shown before "Show N older".
pub const RECENT_ACTIVITY: usize = 5;

/// The parts of the group page that change while it is open, pushed to
/// viewers over the WebSocket. Field names match `GroupPage` because both
/// render the same partials.
#[derive(Template)]
#[template(path = "partials/live.html")]
pub struct GroupLive {
    pub id: String,
    pub invite_code: Option<String>,
    /// Prefix for the invite link; empty means the browser's address.
    pub invite_base: String,
    pub is_owner: bool,
    pub members: Vec<MemberRow>,
    pub audit: Vec<AuditRow>,
    /// Whether older activity starts expanded (only on its own page).
    pub activity_open: bool,
    pub board: BoardRows,
}

impl GroupLive {
    #[must_use]
    pub fn from_view(view: GroupView, viewer: Option<&UserId>, board: BoardRows) -> Self {
        Self {
            id: view.id.as_uuid().to_string(),
            is_owner: view.access.is_owner(),
            members: member_rows(view.members, viewer),
            audit: audit_rows(view.audit),
            activity_open: false,
            invite_code: view.invite_code,
            invite_base: String::new(),
            board,
        }
    }
}

fn member_rows(members: Vec<MemberView>, viewer: Option<&UserId>) -> Vec<MemberRow> {
    members
        .into_iter()
        .map(|m| MemberRow {
            is_self: viewer == Some(&m.user_id),
            user_id: m.user_id.as_uuid().to_string(),
            display_name: m.display_name,
            is_owner: m.role == Role::Owner,
        })
        .collect()
}

pub(crate) fn audit_rows(audit: Vec<AuditView>) -> Vec<AuditRow> {
    audit
        .into_iter()
        .map(|a| AuditRow {
            actor_name: a.actor_name,
            label: audit_label(a.action),
            details: a.details,
            timestamp: to_db_string(a.created_at),
            display_time: to_display_string(a.created_at),
        })
        .collect()
}

fn audit_label(action: AuditAction) -> &'static str {
    match action {
        AuditAction::ItemAddedToQueue => "added an item to the queue",
        AuditAction::ItemRemovedFromQueue => "removed an item from the queue",
        AuditAction::ItemAddedToStaging => "added an item to staging",
        AuditAction::ItemRemovedFromStaging => "removed an item from staging",
        AuditAction::ItemPromotedToQueue => "promoted an item to the queue",
        AuditAction::ItemDemotedToStaging => "moved an item back to staging",
        AuditAction::ItemMarkedPurchased => "marked an item purchased",
        AuditAction::ItemUpdated => "updated an item",
        AuditAction::QueueReordered => "reordered the queue",
        AuditAction::MemberJoined => "joined the group",
        AuditAction::MemberLeft => "left the group",
        AuditAction::MemberKicked => "removed a member",
        AuditAction::GroupCreated => "created the group",
        AuditAction::GroupVisibilityChanged => "changed visibility",
        AuditAction::InviteCodeRegenerated => "regenerated the invite code",
        AuditAction::GroupLeagueChanged => "changed the league",
        AuditAction::OverlayLinkCreated => "made a new stream overlay link",
        AuditAction::OverlayLinkDisabled => "turned off the stream overlay",
        AuditAction::OverlaySettingsChanged => "changed the stream overlay settings",
    }
}

#[cfg(test)]
mod next_tests {
    use super::safe_next;

    #[test]
    fn only_invite_paths_are_accepted() {
        assert_eq!(
            safe_next(Some("/invite/ab12cd34")).as_deref(),
            Some("/invite/ab12cd34")
        );
        for bad in [
            "https://evil.example/invite/ab12",
            "//evil.example",
            "/invite/",
            "/invite/ab/../../logout",
            "/invite/ab?x=1",
            "/dashboard",
            "/invite/ab%2F",
        ] {
            assert_eq!(safe_next(Some(bad)), None, "{bad}");
        }
        assert_eq!(safe_next(None), None);
    }
}
