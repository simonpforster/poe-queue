use axum::extract::State;
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use tower_sessions::Session;

use crate::state::AppState;
use super::middleware::{clear_session, set_session_user};
use poe_queue_application::port::inbound::auth::{
    AuthenticateUser, LoginRequest, RegisterRequest, RegisterUser,
};

#[derive(serde::Deserialize)]
pub struct LoginForm {
    pub email: String,
    pub password: String,
}

#[derive(serde::Deserialize)]
pub struct RegisterForm {
    pub email: String,
    pub password: String,
    pub display_name: String,
}

pub async fn handle_login(
    State(state): State<AppState>,
    session: Session,
    Form(form): Form<LoginForm>,
) -> Response {
    let req = LoginRequest {
        email: form.email,
        password: form.password,
    };

    match state.auth.authenticate(req).await {
        Ok(user) => {
            set_session_user(&session, &user).await;
            Redirect::to("/dashboard").into_response()
        }
        Err(e) => {
            let template = super::pages::LoginPage {
                error: Some(e.to_string()),
            };
            template.into_response()
        }
    }
}

pub async fn handle_register(
    State(state): State<AppState>,
    session: Session,
    Form(form): Form<RegisterForm>,
) -> Response {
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
            set_session_user(&session, &authenticated).await;
            Redirect::to("/dashboard").into_response()
        }
        Err(e) => {
            let template = super::pages::RegisterPage {
                error: Some(e.to_string()),
            };
            template.into_response()
        }
    }
}

pub async fn handle_logout(session: Session) -> Redirect {
    clear_session(&session).await;
    Redirect::to("/login")
}
