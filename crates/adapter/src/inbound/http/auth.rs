use std::time::Duration;

use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use tower_sessions::Session;

use super::middleware::{clear_session, set_session_user};
use super::pages::{safe_next, LoginPage, RegisterPage};
use super::rate_limit::{retry_message, ClientIp};
use crate::state::AppState;
use poe_queue_application::port::inbound::auth::{
    AuthError, AuthenticateUser, LoginRequest, RegisterRequest, RegisterUser,
};

/// 429 with `Retry-After`, showing the form again with the reason.
fn too_many(page: impl IntoResponse, wait: Duration) -> Response {
    let secs = wait.as_secs().max(1).to_string();
    (
        StatusCode::TOO_MANY_REQUESTS,
        [(header::RETRY_AFTER, secs)],
        page,
    )
        .into_response()
}

/// What the form shows for a failed login or registration. Internal errors are
/// logged and replaced with a generic message, so database or hashing details
/// never reach the page.
fn form_error(action: &str, err: AuthError) -> (StatusCode, String) {
    match err {
        AuthError::Internal(detail) => {
            tracing::error!("{action} failed: {detail}");
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Something went wrong on our side. Please try again.".to_string(),
            )
        }
        other => (StatusCode::OK, other.to_string()),
    }
}

#[derive(serde::Deserialize)]
pub struct LoginForm {
    pub email: String,
    pub password: String,
    #[serde(default)]
    pub next: Option<String>,
}

#[derive(serde::Deserialize)]
pub struct RegisterForm {
    pub email: String,
    pub password: String,
    pub display_name: String,
    #[serde(default)]
    pub next: Option<String>,
}

pub async fn handle_login(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    session: Session,
    Form(form): Form<LoginForm>,
) -> Response {
    let next = safe_next(form.next.as_deref());
    // Checked before the password hash, which is deliberately expensive.
    let limits = &state.limits;
    let ip_key = ip.to_string();
    let email_key = form.email.trim().to_ascii_lowercase();
    let wait = [
        limits.login_per_ip.check(&ip_key),
        limits.login_per_email.check(&email_key),
    ]
    .into_iter()
    .filter_map(Result::err)
    .max();
    if let Some(wait) = wait {
        tracing::warn!(%ip, "login rate limited");
        let page = LoginPage {
            error: Some(retry_message(wait)),
            next,
        };
        return too_many(page, wait);
    }

    let req = LoginRequest {
        email: form.email,
        password: form.password,
    };
    match state.auth.authenticate(req).await {
        Ok(user) => {
            limits.login_per_email.clear(&email_key);
            if let Err(e) = set_session_user(&session, &user).await {
                return e.into_response();
            }
            Redirect::to(next.as_deref().unwrap_or("/dashboard")).into_response()
        }
        Err(e) => {
            if matches!(e, AuthError::InvalidCredentials) {
                limits.login_per_ip.record(&ip_key);
                limits.login_per_email.record(&email_key);
            }
            let (status, message) = form_error("login", e);
            let page = LoginPage {
                error: Some(message),
                next,
            };
            (status, page).into_response()
        }
    }
}

pub async fn handle_register(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    session: Session,
    Form(form): Form<RegisterForm>,
) -> Response {
    let next = safe_next(form.next.as_deref());
    let ip_key = ip.to_string();
    if let Err(wait) = state.limits.register_per_ip.check(&ip_key) {
        tracing::warn!(%ip, "registration rate limited");
        let page = RegisterPage {
            error: Some(retry_message(wait)),
            next,
        };
        return too_many(page, wait);
    }
    state.limits.register_per_ip.record(&ip_key);

    let req = RegisterRequest {
        email: form.email,
        password: form.password,
        display_name: form.display_name,
    };

    match state.auth.register(req).await {
        Ok(user) => {
            let authenticated = poe_queue_application::port::inbound::auth::AuthenticatedUser {
                user_id: user.id().clone(),
                display_name: user.display_name().to_string(),
            };
            if let Err(e) = set_session_user(&session, &authenticated).await {
                return e.into_response();
            }
            Redirect::to(next.as_deref().unwrap_or("/dashboard")).into_response()
        }
        Err(e) => {
            let (status, message) = form_error("registration", e);
            let page = RegisterPage {
                error: Some(message),
                next,
            };
            (status, page).into_response()
        }
    }
}

pub async fn handle_logout(session: Session) -> Redirect {
    clear_session(&session).await;
    Redirect::to("/login")
}
