use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

pub struct AppError(pub StatusCode, pub String);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (self.0, self.1).into_response()
    }
}

impl From<poe_queue_application::port::inbound::auth::AuthError> for AppError {
    fn from(err: poe_queue_application::port::inbound::auth::AuthError) -> Self {
        use poe_queue_application::port::inbound::auth::AuthError;
        match &err {
            AuthError::InvalidCredentials => {
                AppError(StatusCode::UNAUTHORIZED, err.to_string())
            }
            AuthError::EmailAlreadyExists => {
                AppError(StatusCode::CONFLICT, err.to_string())
            }
            AuthError::InvalidEmail
            | AuthError::WeakPassword
            | AuthError::InvalidDisplayName => {
                AppError(StatusCode::BAD_REQUEST, err.to_string())
            }
            AuthError::Internal(_) => {
                AppError(StatusCode::INTERNAL_SERVER_ERROR, "internal error".to_string())
            }
        }
    }
}
