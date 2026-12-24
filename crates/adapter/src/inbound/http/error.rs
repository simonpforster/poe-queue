use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use poe_queue_application::port::inbound::group::GroupServiceError;
use poe_queue_domain::group::error::GroupError;

pub struct AppError(pub StatusCode, pub String);

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        (self.0, self.1).into_response()
    }
}

#[must_use]
pub fn group_error_status(err: &GroupServiceError) -> StatusCode {
    match err {
        GroupServiceError::NotFound => StatusCode::NOT_FOUND,
        GroupServiceError::InvalidInviteCode | GroupServiceError::UnknownLeague => {
            StatusCode::BAD_REQUEST
        }
        GroupServiceError::Domain(e) => match e {
            GroupError::InsufficientPermission | GroupError::NotAMember => StatusCode::FORBIDDEN,
            GroupError::AlreadyMember
            | GroupError::OwnerCannotLeaveWithMembers
            | GroupError::OverlayAlreadyEnabled
            | GroupError::OverlayNotEnabled => StatusCode::CONFLICT,
            GroupError::InvalidGroupName
            | GroupError::CannotKickSelf
            | GroupError::InvalidOverlayDepth => StatusCode::BAD_REQUEST,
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
