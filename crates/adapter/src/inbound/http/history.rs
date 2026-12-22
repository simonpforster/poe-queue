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
use poe_queue_application::port::inbound::queue::{QueryQueue, QueueServiceError};
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::queue::error::QueueError;
use poe_queue_domain::queue::value::QueueItemId;

use super::error::AppError;
use super::is_fixi;
use super::pages::{audit_rows, render_template, AuditRow, RECENT_ACTIVITY};
use super::queue::{entry_row, EntryRow};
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
pub async fn purchased_page(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    Path(id): Path<Uuid>,
) -> Result<Response, AppError> {
    let user = user.map(|Extension(u)| u);
    let viewer = user.as_ref().map(|u| &u.user_id);
    let group_id = GroupId::from_uuid(id);
    let view = state.groups.view(&group_id, viewer).await?;
    let board = state.queue.board(&group_id, viewer).await?;
    let gid = id.to_string();
    let len = board.purchased.len();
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
pub async fn edit_form(
    State(state): State<AppState>,
    Extension(user): Extension<AuthenticatedUser>,
    headers: HeaderMap,
    Path((id, entry)): Path<(Uuid, Uuid)>,
) -> Result<Response, AppError> {
    let group_id = GroupId::from_uuid(id);
    let board = state.queue.board(&group_id, Some(&user.user_id)).await?;
    if !board.can_modify {
        return Err(AppError(
            StatusCode::FORBIDDEN,
            "only members can edit entries".into(),
        ));
    }
    let gid = id.to_string();
    let entry = QueueItemId::from_uuid(entry);
    if board.purchased.iter().any(|e| e.id == entry) {
        return Err(QueueServiceError::from(QueueError::EditPurchased).into());
    }
    let e = board
        .queued
        .into_iter()
        .chain(board.staged)
        .find(|e| e.id == entry)
        .map(|e| entry_row(&gid, e, 0, 1))
        .ok_or_else(|| AppError(StatusCode::NOT_FOUND, "entry not found".into()))?;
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
