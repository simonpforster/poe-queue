pub mod audit_repo;
pub mod events;
pub mod gem_kind_repo;
pub mod group_repo;
pub mod item_repo;
pub mod league_repo;
pub mod password_hasher;
pub mod price_history_repo;
pub mod pricing;
pub mod queue_repo;
pub mod spirit_gems;
pub mod tracked_search_repo;
pub mod tracker;
pub mod trade;
pub mod trade_link_price_repo;
pub mod user_repo;

pub use user_repo::RepoError;

/// `From<RepoError>` for a service error whose only reaction to a repository
/// failure is `Internal`.
macro_rules! internal_from_repo {
    ($error:ty) => {
        impl From<$crate::port::outbound::RepoError> for $error {
            fn from(e: $crate::port::outbound::RepoError) -> Self {
                Self::Internal(e.to_string())
            }
        }
    };
}
pub(crate) use internal_from_repo;
