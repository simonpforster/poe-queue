use async_trait::async_trait;
use poe_queue_domain::league::League;

use super::RepoError;

/// A league as last reported by the price source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownLeague {
    pub league: League,
    /// The source marks the running challenge leagues (softcore and hardcore).
    pub is_current: bool,
}

#[async_trait]
pub trait LeagueRepository: Send + Sync {
    /// Replace the stored list with the source's, keeping its order.
    async fn replace_all(&self, leagues: &[KnownLeague]) -> Result<(), RepoError>;
    async fn list(&self) -> Result<Vec<KnownLeague>, RepoError>;
    /// Leagues that at least one group prices its items in.
    async fn in_use(&self) -> Result<Vec<League>, RepoError>;
    /// Whether groups or prices from before leagues existed still lack one.
    async fn has_unassigned(&self) -> Result<bool, RepoError>;
    /// Give those groups and prices `league`; returns how many rows changed.
    async fn assign_unassigned(&self, league: &League) -> Result<u64, RepoError>;
}
