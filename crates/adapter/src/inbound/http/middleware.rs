use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use tower_sessions::Session;

use poe_queue_application::port::inbound::auth::AuthenticatedUser;
use poe_queue_domain::user::value::UserId;

const USER_ID_KEY: &str = "user_id";
const DISPLAY_NAME_KEY: &str = "display_name";

pub async fn auth_required(session: Session, mut req: Request, next: Next) -> Response {
    let user_id: Option<String> = session.get(USER_ID_KEY).await.unwrap_or(None);
    let display_name: Option<String> = session.get(DISPLAY_NAME_KEY).await.unwrap_or(None);

    match (user_id, display_name) {
        (Some(id), Some(name)) => {
            let uid = uuid::Uuid::parse_str(&id);
            match uid {
                Ok(uuid) => {
                    let user = AuthenticatedUser {
                        user_id: UserId::from_uuid(uuid),
                        display_name: name,
                    };
                    req.extensions_mut().insert(user);
                    next.run(req).await
                }
                Err(_) => Redirect::to("/login").into_response(),
            }
        }
        _ => {
            let is_htmx = req
                .headers()
                .get("hx-request")
                .or_else(|| req.headers().get("fx-request"))
                .is_some();
            if is_htmx {
                StatusCode::UNAUTHORIZED.into_response()
            } else {
                Redirect::to("/login").into_response()
            }
        }
    }
}

pub async fn set_session_user(session: &Session, user: &AuthenticatedUser) {
    let _ = session
        .insert(USER_ID_KEY, user.user_id.as_uuid().to_string())
        .await;
    let _ = session
        .insert(DISPLAY_NAME_KEY, &user.display_name)
        .await;
}

pub async fn clear_session(session: &Session) {
    session.flush().await.ok();
}
