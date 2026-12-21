use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum GroupError {
    #[error("user is already a member of this group")]
    AlreadyMember,
    #[error("user is not a member of this group")]
    NotAMember,
    #[error("owner cannot leave while other members remain")]
    OwnerCannotLeaveWithMembers,
    #[error("insufficient permission")]
    InsufficientPermission,
    #[error("group name must be 1-64 characters")]
    InvalidGroupName,
    #[error("you cannot kick yourself")]
    CannotKickSelf,
}
