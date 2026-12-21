use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use tower_sessions::Session;

use poe_queue_application::port::inbound::auth::AuthenticatedUser;
use poe_queue_domain::user::value::UserId;

const USER_ID_KEY: &str = "user_id";
const DISPLAY_NAME_KEY: &str = "display_name";

/// Read the logged-in user from the session, if any.
pub async fn session_user(session: &Session) -> Option<AuthenticatedUser> {
    let id: String = session.get(USER_ID_KEY).await.ok().flatten()?;
    let display_name: String = session.get(DISPLAY_NAME_KEY).await.ok().flatten()?;
    let uuid = uuid::Uuid::parse_str(&id).ok()?;
    Some(AuthenticatedUser {
        user_id: UserId::from_uuid(uuid),
        display_name,
    })
}

/// Requires a logged-in user; inserts `AuthenticatedUser` into request extensions.
pub async fn auth_required(session: Session, mut req: Request, next: Next) -> Response {
    if let Some(user) = session_user(&session).await {
        req.extensions_mut().insert(user);
        return next.run(req).await;
    }
    let is_ajax = req
        .headers()
        .get("hx-request")
        .or_else(|| req.headers().get("fx-request"))
        .is_some();
    if is_ajax {
        StatusCode::UNAUTHORIZED.into_response()
    } else {
        Redirect::to("/login").into_response()
    }
}

/// Inserts `AuthenticatedUser` into request extensions when logged in, but lets
/// anonymous requests through (e.g. read-only views of public groups).
pub async fn auth_optional(session: Session, mut req: Request, next: Next) -> Response {
    if let Some(user) = session_user(&session).await {
        req.extensions_mut().insert(user);
    }
    next.run(req).await
}

pub async fn set_session_user(session: &Session, user: &AuthenticatedUser) {
    // Rotate the session id on login to prevent session fixation.
    let _ = session.cycle_id().await;
    let _ = session
        .insert(USER_ID_KEY, user.user_id.as_uuid().to_string())
        .await;
    let _ = session.insert(DISPLAY_NAME_KEY, &user.display_name).await;
}

pub async fn clear_session(session: &Session) {
    session.flush().await.ok();
}
