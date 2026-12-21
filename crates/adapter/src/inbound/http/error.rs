use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use poe_queue_application::port::inbound::auth::AuthError;
use poe_queue_application::port::inbound::group::GroupServiceError;
use poe_queue_domain::group::error::GroupError;

pub struct AppError(pub StatusCode, pub String);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (self.0, self.1).into_response()
    }
}

impl From<AuthError> for AppError {
    fn from(err: AuthError) -> Self {
        match &err {
            AuthError::InvalidCredentials => AppError(StatusCode::UNAUTHORIZED, err.to_string()),
            AuthError::EmailAlreadyExists => AppError(StatusCode::CONFLICT, err.to_string()),
            AuthError::InvalidEmail | AuthError::WeakPassword | AuthError::InvalidDisplayName => {
                AppError(StatusCode::BAD_REQUEST, err.to_string())
            }
            AuthError::Internal(_) => AppError(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal error".to_string(),
            ),
        }
    }
}

pub fn group_error_status(err: &GroupServiceError) -> StatusCode {
    match err {
        GroupServiceError::NotFound => StatusCode::NOT_FOUND,
        GroupServiceError::InvalidInviteCode | GroupServiceError::UnknownLeague => {
            StatusCode::BAD_REQUEST
        }
        GroupServiceError::Domain(e) => match e {
            GroupError::InsufficientPermission | GroupError::NotAMember => StatusCode::FORBIDDEN,
            GroupError::AlreadyMember | GroupError::OwnerCannotLeaveWithMembers => {
                StatusCode::CONFLICT
            }
            GroupError::InvalidGroupName | GroupError::CannotKickSelf => StatusCode::BAD_REQUEST,
        },
        GroupServiceError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

impl From<GroupServiceError> for AppError {
    fn from(err: GroupServiceError) -> Self {
        let status = group_error_status(&err);
        if let GroupServiceError::Internal(msg) = &err {
            tracing::error!("group service error: {msg}");
            return AppError(status, "internal error".to_string());
        }
        AppError(status, err.to_string())
    }
}
