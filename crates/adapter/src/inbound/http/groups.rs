use super::group_url;
use axum::Form;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use uuid::Uuid;

use poe_queue_application::port::inbound::auth::AuthenticatedUser;
use poe_queue_application::port::inbound::group::{GroupServiceError, LeaveOutcome, ManageGroups};
use poe_queue_application::port::inbound::item::RefreshPrices;
use poe_queue_domain::group::error::GroupError;
use poe_queue_domain::group::overlay::{
    OverlayDepth, OverlayLayout, OverlaySettings, OverlayToken,
};
use poe_queue_domain::group::value::{GroupId, Visibility};
use poe_queue_domain::league::League;
use poe_queue_domain::user::value::UserId;

use super::error::{AppError, group_error_status};
use super::pages::build_dashboard;
use super::queue::{PageErrors, group_error_page, render_group_page};
use crate::state::AppState;

#[derive(serde::Deserialize)]
pub struct CreateGroupForm {
    pub name: String,
    /// Blank or missing means the default league.
    #[serde(default)]
    pub league: Option<String>,
}

#[derive(serde::Deserialize)]
pub struct LeagueForm {
    pub league: String,
}

#[derive(serde::Deserialize)]
pub struct JoinGroupForm {
    pub invite_code: String,
}

#[derive(serde::Deserialize)]
pub struct VisibilityForm {
    pub visibility: String,
}

/// Dashboard forms (create/join) re-render the dashboard with the error.
async fn dashboard_error(
    state: &AppState,
    user: AuthenticatedUser,
    err: GroupServiceError,
) -> Response {
    let status = group_error_status(&err);
    if matches!(err, GroupServiceError::Internal(_)) {
        return AppError::from(err).into_response();
    }
    match build_dashboard(state, user, Some(err.to_string())).await {
        Ok(page) => (status, page).into_response(),
        Err(e) => e.into_response(),
    }
}

/// Group-page forms redirect back on success, or re-render the page with the
/// error when the user can still see the group.
async fn group_result(
    state: &AppState,
    user: AuthenticatedUser,
    group_id: GroupId,
    result: Result<(), GroupServiceError>,
) -> Response {
    match result {
        Ok(()) => Redirect::to(&group_url(&group_id)).into_response(),
        Err(e) => group_error_page(state, &group_id, user, e).await,
    }
}

pub async fn create_group(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Form(form): Form<CreateGroupForm>,
) -> Response {
    match state
        .groups
        .create(&user.user_id, &form.name, form.league.as_deref())
        .await
    {
        Ok(id) => {
            if let Some(league) = form.league.as_deref().and_then(|l| League::new(l).ok()) {
                fetch_prices_in_background(&state, league);
            }
            Redirect::to(&group_url(&id)).into_response()
        }
        Err(e) => dashboard_error(&state, user, e).await,
    }
}

/// Only the default league and the groups' are refreshed on a schedule, so a
/// group's new league may have no prices yet. Viewers update when they land.
fn fetch_prices_in_background(state: &AppState, league: League) {
    let items = state.items.clone();
    tokio::spawn(async move {
        if let Err(e) = items.ensure_prices(&league).await {
            tracing::warn!(%league, error = %e, "could not fetch prices for league");
        }
    });
}

pub async fn join_group(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Form(form): Form<JoinGroupForm>,
) -> Response {
    match state.groups.join(&user.user_id, &form.invite_code).await {
        Ok(id) => Redirect::to(&group_url(&id)).into_response(),
        Err(e) => dashboard_error(&state, user, e).await,
    }
}

pub async fn leave_group(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<Uuid>,
) -> Response {
    let group_id = GroupId::from_uuid(id);
    match state.groups.leave(&user.user_id, &group_id).await {
        Ok(LeaveOutcome::Left | LeaveOutcome::GroupDeleted) => {
            Redirect::to("/dashboard").into_response()
        }
        Err(e) => group_result(&state, user, group_id, Err(e)).await,
    }
}

pub async fn kick_member(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path((id, target)): Path<(Uuid, Uuid)>,
) -> Response {
    let group_id = GroupId::from_uuid(id);
    let result = state
        .groups
        .kick(&user.user_id, &group_id, &UserId::from_uuid(target))
        .await;
    group_result(&state, user, group_id, result).await
}

pub async fn regenerate_invite(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<Uuid>,
) -> Response {
    let group_id = GroupId::from_uuid(id);
    let result = state
        .groups
        .regenerate_invite_code(&user.user_id, &group_id)
        .await;
    group_result(&state, user, group_id, result).await
}

pub async fn set_visibility(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<Uuid>,
    Form(form): Form<VisibilityForm>,
) -> Response {
    let Ok(visibility) = form.visibility.parse::<Visibility>() else {
        return AppError(
            axum::http::StatusCode::BAD_REQUEST,
            "invalid visibility".into(),
        )
        .into_response();
    };
    let group_id = GroupId::from_uuid(id);
    let result = state
        .groups
        .set_visibility(&user.user_id, &group_id, visibility)
        .await;
    group_result(&state, user, group_id, result).await
}

pub async fn set_league(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<Uuid>,
    Form(form): Form<LeagueForm>,
) -> Response {
    let group_id = GroupId::from_uuid(id);
    let result = state
        .groups
        .set_league(&user.user_id, &group_id, &form.league)
        .await;
    if result.is_ok()
        && let Ok(league) = League::new(&form.league)
    {
        fetch_prices_in_background(&state, league);
    }
    group_result(&state, user, group_id, result).await
}

#[derive(serde::Deserialize)]
pub struct OverlayForm {
    pub depth: String,
    pub layout: String,
    /// A checkbox: present only when ticked.
    #[serde(default)]
    pub show_prices: Option<String>,
}

/// Back to the overlay settings on success.
async fn overlay_result(
    state: &AppState,
    user: AuthenticatedUser,
    group_id: GroupId,
    result: Result<(), GroupServiceError>,
) -> Response {
    match result {
        Ok(()) => Redirect::to(&format!("{}/overlay", group_url(&group_id))).into_response(),
        Err(e) => group_error_page(state, &group_id, user, e).await,
    }
}

/// The one place the link can be seen: the answer to the request that made
/// it, not a redirect, so the secret is never kept anywhere to fetch again.
async fn overlay_link_result(
    state: &AppState,
    user: AuthenticatedUser,
    group_id: GroupId,
    result: Result<OverlayToken, GroupServiceError>,
) -> Response {
    match result {
        Ok(token) => {
            let errors = PageErrors {
                overlay_link: Some(token.as_str().to_string()),
                ..PageErrors::default()
            };
            render_group_page(
                state,
                &group_id,
                Some(user),
                StatusCode::OK,
                errors,
                String::new(),
            )
            .await
        }
        Err(e) => group_result(state, user, group_id, Err(e)).await,
    }
}

pub async fn enable_overlay(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<Uuid>,
) -> Response {
    let group_id = GroupId::from_uuid(id);
    let result = state.groups.enable_overlay(&user.user_id, &group_id).await;
    overlay_link_result(&state, user, group_id, result).await
}

pub async fn regenerate_overlay(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<Uuid>,
) -> Response {
    let group_id = GroupId::from_uuid(id);
    let result = state
        .groups
        .regenerate_overlay_token(&user.user_id, &group_id)
        .await;
    overlay_link_result(&state, user, group_id, result).await
}

pub async fn disable_overlay(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<Uuid>,
) -> Response {
    let group_id = GroupId::from_uuid(id);
    let result = state.groups.disable_overlay(&user.user_id, &group_id).await;
    overlay_result(&state, user, group_id, result).await
}

pub async fn set_overlay_settings(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<Uuid>,
    Form(form): Form<OverlayForm>,
) -> Response {
    let Ok(layout) = form.layout.parse::<OverlayLayout>() else {
        return AppError(
            axum::http::StatusCode::BAD_REQUEST,
            "invalid overlay layout".into(),
        )
        .into_response();
    };
    let group_id = GroupId::from_uuid(id);
    let depth = form
        .depth
        .trim()
        .parse::<u8>()
        .map_err(|_| GroupError::InvalidOverlayDepth)
        .and_then(OverlayDepth::new);
    let result = match depth {
        Ok(depth) => {
            let settings = OverlaySettings {
                depth,
                layout,
                show_prices: form.show_prices.is_some(),
            };
            state
                .groups
                .set_overlay_settings(&user.user_id, &group_id, settings)
                .await
        }
        Err(e) => Err(e.into()),
    };
    overlay_result(&state, user, group_id, result).await
}

pub async fn delete_group(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(id): Path<Uuid>,
) -> Response {
    let group_id = GroupId::from_uuid(id);
    match state.groups.delete(&user.user_id, &group_id).await {
        Ok(()) => Redirect::to("/dashboard").into_response(),
        Err(e) => group_result(&state, user, group_id, Err(e)).await,
    }
}
