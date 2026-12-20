use thiserror::Error;

#[derive(Debug, Error)]
pub enum GroupError {
    #[error("user is already a member of this group")]
    AlreadyMember,
    #[error("user is not a member of this group")]
    NotAMember,
    #[error("owner cannot leave while other members remain")]
    OwnerCannotLeaveWithMembers,
    #[error("insufficient permission")]
    InsufficientPermission,
    #[error("invalid group name")]
    InvalidGroupName,
}
