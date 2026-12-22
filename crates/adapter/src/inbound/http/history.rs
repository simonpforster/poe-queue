//! Group history kept off the group page so it stays within the first
//! round trip (ADR 0004): the full purchased list, and the activity log,
//! which the group page loads after first paint.

use askama::Template;
use axum::extract::{Extension, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use uuid::Uuid;

use poe_queue_application::port::inbound::auth::AuthenticatedUser;
use poe_queue_application::port::inbound::group::QueryGroups;
use poe_queue_application::port::inbound::queue::{PurchasedShown, QueryQueue, QueueServiceError};
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::queue::error::QueueError;
use poe_queue_domain::queue::value::QueueItemId;

use super::error::AppError;
use super::is_fixi;
use super::pages::{AuditRow, RECENT_ACTIVITY, audit_rows, render_template};
use super::queue::{EntryRow, entry_row};
use crate::state::AppState;

#[derive(Template)]
#[template(path = "pages/purchased.html")]
pub struct PurchasedPage {
    pub user: Option<AuthenticatedUser>,
    pub id: String,
    pub name: String,
    pub purchased: Vec<EntryRow>,
}

#[derive(Template)]
#[template(path = "pages/activity.html")]
pub struct ActivityPage {
    pub user: Option<AuthenticatedUser>,
    pub id: String,
    pub name: String,
    pub audit: Vec<AuditRow>,
    pub activity_open: bool,
}

#[derive(Template)]
#[template(path = "pages/edit_entry.html")]
pub struct EditEntryPage {
    pub user: Option<AuthenticatedUser>,
    pub id: String,
    pub name: String,
    pub e: EntryRow,
}

#[derive(Template)]
#[template(path = "partials/edit_form.html")]
pub struct EditFormFragment {
    pub e: EntryRow,
}

#[derive(Template)]
#[template(path = "partials/activity.html")]
pub struct ActivityFragment {
    pub audit: Vec<AuditRow>,
    pub activity_open: bool,
}

/// `GET /groups/{id}/purchased`: every purchased entry, newest first.
///
/// # Errors
///
/// Returns an [`AppError`] when the viewer can't see the group or rendering fails.
pub async fn purchased_page(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let user = user.map(|Extension(u)| u);
    let viewer = user.as_ref().map(|u| &u.user_id);
    let group_id = GroupId::from_uuid(id);
    let view = state.groups.view(&group_id, viewer).await?;
    let board = state
        .queue
        .board(&group_id, viewer, PurchasedShown::All)
        .await?;
    let gid = id.to_string();
    let len = board.purchased_count;
    let purchased = board
        .purchased
        .into_iter()
        .enumerate()
        .map(|(i, e)| entry_row(&gid, e, i, len))
        .collect();
    Ok(render_template(&PurchasedPage {
        user,
        id: gid,
        name: view.name,
        purchased,
    }))
}

/// `GET /groups/{id}/entries/{entry}/edit`: the edit form, loaded when a
/// member opens Edit (a fragment for JS, its own page without).
///
/// # Errors
///
/// Returns an [`AppError`] when the entry isn't found, can't be edited by the viewer, or rendering fails.
pub async fn edit_form(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    headers: HeaderMap,
    Path((id, entry)): Path<(Uuid, Uuid)>,
) -> Result<Response, AppError> {
    let group_id = GroupId::from_uuid(id);
    let gid = id.to_string();
    let e = state
        .queue
        .editable_entry(&user.user_id, &group_id, &QueueItemId::from_uuid(entry))
        .await
        .map_err(|e| match e {
            QueueServiceError::Queue(QueueError::NotFound) => {
                AppError(StatusCode::NOT_FOUND, "entry not found".into())
            }
            e => e.into(),
        })?;
    let e = entry_row(&gid, e, 0, 1);
    if is_fixi(&headers) {
        return Ok(render_template(&EditFormFragment { e }));
    }
    let view = state.groups.view(&group_id, Some(&user.user_id)).await?;
    Ok(render_template(&EditEntryPage {
        user: Some(user),
        id: gid,
        name: view.name,
        e,
    }))
}

/// `GET /groups/{id}/activity`: the activity card for fixi (the group page
/// loads it after first paint), or a page of its own without JavaScript.
///
/// # Errors
///
/// Returns an [`AppError`] when the viewer can't see the group or rendering fails.
pub async fn activity(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let user = user.map(|Extension(u)| u);
    let viewer = user.as_ref().map(|u| &u.user_id);
    let view = state.groups.view(&GroupId::from_uuid(id), viewer).await?;
    let audit = audit_rows(view.audit);
    if is_fixi(&headers) {
        return Ok(render_template(&ActivityFragment {
            audit,
            activity_open: false,
        }));
    }
    Ok(render_template(&ActivityPage {
        user,
        id: id.to_string(),
        name: view.name,
        audit,
        activity_open: true,
    })
    .into_response())
}
