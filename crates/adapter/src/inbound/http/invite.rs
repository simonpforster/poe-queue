//! Invite links: `/invite/{code}` shows the group and a join button, or asks
//! anonymous visitors to log in or register and then brings them back here.

use askama::Template;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};

use poe_queue_application::port::inbound::auth::AuthenticatedUser;
use poe_queue_application::port::inbound::group::{
    GroupServiceError, InvitePreview, ManageGroups, QueryGroups,
};
use poe_queue_domain::group::error::GroupError;
use poe_queue_domain::group::value::GroupId;

use super::pages::render_template;
use crate::state::AppState;

#[derive(Template)]
#[template(path = "pages/invite.html")]
pub struct InvitePage {
    pub user: Option<AuthenticatedUser>,
    /// `None` when the code doesn't lead to a group.
    pub group: Option<InviteGroup>,
    /// The page's own path, passed to login and register as `next`.
    pub path: String,
    pub error: Option<String>,
}

pub struct InviteGroup {
    pub name: String,
    pub member_count: usize,
}

impl IntoResponse for InvitePage {
    fn into_response(self) -> Response {
        let status = if self.group.is_some() {
            StatusCode::OK
        } else {
            StatusCode::NOT_FOUND
        };
        (status, render_template(&self)).into_response()
    }
}

/// Invite paths are the only `next` targets for login and register, so the
/// code is kept to the characters real codes use.
fn invite_path(code: &str) -> String {
    let code: String = code
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(32)
        .collect();
    format!("/invite/{}", code.to_ascii_lowercase())
}

fn group_url(id: &GroupId) -> String {
    format!("/groups/{}", id.as_uuid())
}

fn page(
    user: Option<AuthenticatedUser>,
    code: &str,
    preview: Option<InvitePreview>,
    error: Option<String>,
) -> InvitePage {
    InvitePage {
        user,
        group: preview.map(|p| InviteGroup {
            name: p.name,
            member_count: p.member_count,
        }),
        path: invite_path(code),
        error,
    }
}

async fn preview(
    state: &AppState,
    code: &str,
    user: Option<&AuthenticatedUser>,
) -> Result<Option<InvitePreview>, Response> {
    match state
        .groups
        .preview_invite(code, user.map(|u| &u.user_id))
        .await
    {
        Ok(p) => Ok(Some(p)),
        Err(GroupServiceError::InvalidInviteCode) => Ok(None),
        Err(e) => {
            tracing::error!("invite preview failed: {e}");
            Err(StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
    }
}

pub async fn view_invite(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Path(code): Path<String>,
) -> Response {
    let user = user.map(|Extension(u)| u);
    let preview = match preview(&state, &code, user.as_ref()).await {
        Ok(p) => p,
        Err(res) => return res,
    };
    if let Some(p) = preview.as_ref().filter(|p| p.already_member) {
        return Redirect::to(&group_url(&p.group_id)).into_response();
    }
    page(user, &code, preview, None).into_response()
}

pub async fn accept_invite(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    Path(code): Path<String>,
) -> Response {
    match state.groups.join(&user.user_id, &code).await {
        Ok(id) => Redirect::to(&group_url(&id)).into_response(),
        Err(GroupServiceError::Domain(GroupError::AlreadyMember)) => {
            match preview(&state, &code, Some(&user)).await {
                Ok(Some(p)) => Redirect::to(&group_url(&p.group_id)).into_response(),
                Ok(None) => page(Some(user), &code, None, None).into_response(),
                Err(res) => res,
            }
        }
        Err(GroupServiceError::InvalidInviteCode) => {
            page(Some(user), &code, None, None).into_response()
        }
        Err(e) => {
            tracing::error!("joining by invite link failed: {e}");
            let preview = preview(&state, &code, Some(&user)).await.ok().flatten();
            let msg = "Something went wrong on our side. Please try again.".to_string();
            let mut res = page(Some(user), &code, preview, Some(msg)).into_response();
            *res.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
            res
        }
    }
}

#[cfg(test)]
mod tests {
    use super::invite_path;

    #[test]
    fn invite_path_keeps_only_code_characters() {
        assert_eq!(invite_path("AB12cd34"), "/invite/ab12cd34");
        assert_eq!(invite_path("x/../\"<y>"), "/invite/xy");
    }
}
