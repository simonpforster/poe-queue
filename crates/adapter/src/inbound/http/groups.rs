use axum::extract::{Extension, Path, State};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use uuid::Uuid;

use poe_queue_application::port::inbound::auth::AuthenticatedUser;
use poe_queue_application::port::inbound::group::{
    GroupServiceError, LeaveOutcome, ManageGroups, QueryGroups,
};
use poe_queue_domain::group::value::{GroupId, Visibility};
use poe_queue_domain::user::value::UserId;

use super::error::{group_error_status, AppError};
use super::pages::{build_dashboard, GroupPage};
use crate::state::AppState;

#[derive(serde::Deserialize)]
pub struct CreateGroupForm {
    pub name: String,
}

#[derive(serde::Deserialize)]
pub struct JoinGroupForm {
    pub invite_code: String,
}

#[derive(serde::Deserialize)]
pub struct VisibilityForm {
    pub visibility: String,
}

fn group_url(id: &GroupId) -> String {
    format!("/groups/{}", id.as_uuid())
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
    let err = match result {
        Ok(()) => return Redirect::to(&group_url(&group_id)).into_response(),
        Err(e) => e,
    };
    if matches!(
        err,
        GroupServiceError::NotFound | GroupServiceError::Internal(_)
    ) {
        return AppError::from(err).into_response();
    }
    let status = group_error_status(&err);
    match state.groups.view(&group_id, Some(&user.user_id)).await {
        Ok(view) => (
            status,
            GroupPage::from_view(view, Some(user), Some(err.to_string())),
        )
            .into_response(),
        Err(e) => AppError::from(e).into_response(),
    }
}

pub async fn view_group(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Path(id): Path<Uuid>,
) -> Result<GroupPage, AppError> {
    let user = user.map(|Extension(u)| u);
    let view = state
        .groups
        .view(&GroupId::from_uuid(id), user.as_ref().map(|u| &u.user_id))
        .await?;
    Ok(GroupPage::from_view(view, user, None))
}

pub async fn create_group(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Form(form): Form<CreateGroupForm>,
) -> Response {
    match state.groups.create(&user.user_id, &form.name).await {
        Ok(id) => Redirect::to(&group_url(&id)).into_response(),
        Err(e) => dashboard_error(&state, user, e).await,
    }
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
