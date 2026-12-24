use std::sync::LazyLock;

use axum::extract::{Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};
use tower_sessions::Session;

use super::error::AppError;
use super::is_fixi;
use poe_queue_application::port::inbound::auth::AuthenticatedUser;
use poe_queue_domain::user::value::UserId;

const USER_ID_KEY: &str = "user_id";
const DISPLAY_NAME_KEY: &str = "display_name";

/// The hash of the one inline script in `templates/base.html`. A test fails
/// and prints the new hash when that script changes.
const INLINE_SCRIPTS: &str = "'sha256-bYvQAzPkckZI4kSOGpy7JqtSG6obC7Yn1A5NCNLNhow='";

/// Item images come from the game's image server.
static CONTENT_SECURITY_POLICY: LazyLock<HeaderValue> = LazyLock::new(|| {
    let policy = [
        "default-src 'self'",
        &format!("script-src 'self' {INLINE_SCRIPTS}"),
        "style-src 'self' 'unsafe-inline'",
        "img-src 'self' https://web.poecdn.com",
        "connect-src 'self'",
        "object-src 'none'",
        "base-uri 'none'",
        "form-action 'self'",
        "frame-ancestors 'none'",
    ]
    .join("; ");
    HeaderValue::from_str(&policy).expect("the policy is ASCII")
});

const PERMISSIONS_POLICY: &str = "camera=(), microphone=(), geolocation=(), payment=(), usb=()";

/// `hsts` is for deployments served over HTTPS only: browsers would otherwise
/// refuse plain HTTP for the whole host, which breaks local development.
pub async fn security_headers(State(hsts): State<bool>, req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        CONTENT_SECURITY_POLICY.clone(),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    // Not no-referrer: browsers would then send `Origin: null` with forms,
    // which `reject_cross_origin` refuses. Overlay responses set their own.
    headers
        .entry(header::REFERRER_POLICY)
        .or_insert(HeaderValue::from_static("strict-origin-when-cross-origin"));
    headers.insert(
        header::HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static(PERMISSIONS_POLICY),
    );
    if hsts {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        );
    }
    res
}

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
    if is_fixi(req.headers()) {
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

/// Log `user` in. On an error nobody is logged in, and the response must say so.
///
/// # Errors
///
/// Returns an [`AppError`] when the session can't be rotated or saved.
pub async fn set_session_user(session: &Session, user: &AuthenticatedUser) -> Result<(), AppError> {
    let store_user = async {
        // Rotate the session id on login to prevent session fixation.
        session.cycle_id().await?;
        session
            .insert(USER_ID_KEY, user.user_id.as_uuid().to_string())
            .await?;
        session.insert(DISPLAY_NAME_KEY, &user.display_name).await
    };
    store_user.await.map_err(|e| {
        tracing::error!(error = %e, "could not store the session");
        AppError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Something went wrong on our side. Please try logging in again.".to_string(),
        )
    })
}

pub async fn clear_session(session: &Session) {
    session.flush().await.ok();
}
