use async_trait::async_trait;
use poe_queue_domain::league::League;

/// Which leagues people can choose. Never fails: without data from the price
/// source it falls back to the configured league, then Standard.
#[async_trait]
pub trait QueryLeagues: Send + Sync {
    /// New groups and price check start here: the configured league, else the
    /// current softcore league.
    async fn default_league(&self) -> League;
    /// The default when it's actually known (configured, or from the source's
    /// league list), rather than the Standard fallback.
    async fn known_default(&self) -> Option<League>;
    /// The running softcore and hardcore leagues, then Standard and Hardcore.
    /// Ended challenge leagues are left out: nobody trades there any more.
    async fn selectable(&self) -> Vec<League>;
}
