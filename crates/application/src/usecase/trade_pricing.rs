//! What the gem (ADR 0011) and trade link (ADR 0012) prices share: turning
//! listings into exalted, freshness, and refreshing what queues need.

use std::collections::HashSet;
use std::fmt::Display;
use std::hash::Hash;

use async_trait::async_trait;
use poe_queue_domain::league::League;
use poe_queue_domain::time::{Duration, Timestamp, now};
use tracing::{info, warn};

use crate::port::outbound::RepoError;
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::trade::{TradeError, TradeListing, TradePriority};

/// Trade prices in exalted need no conversion.
pub(crate) const EXALTED: &str = "exalted";

pub(crate) fn is_fresh(fetched_at: Timestamp, cache_for: Duration) -> bool {
    now() - fetched_at <= cache_for
}

/// Asking prices in exalted, from the catalogue's prices in `league`.
/// Listings in a currency it doesn't price are skipped.
pub(crate) async fn asking_exalted(
    items: &dyn ItemRepository,
    league: &League,
    listings: &[TradeListing],
) -> Result<Vec<f64>, RepoError> {
    let mut currencies: Vec<String> = listings
        .iter()
        .map(|l| l.currency.clone())
        .filter(|c| c != EXALTED)
        .collect();
    currencies.sort();
    currencies.dedup();
    let rates = items.find_by_api_ids(league, &currencies).await?;
    let mut asking = Vec::with_capacity(listings.len());
    for l in listings {
        let rate = if l.currency == EXALTED {
            Some(1.0)
        } else {
            rates
                .get(&l.currency)
                .and_then(|i| i.current_price().map(|p| p.amount))
                .filter(|r| *r > 0.0)
        };
        if let Some(rate) = rate {
            asking.push(l.amount * rate);
        } else {
            warn!(currency = %l.currency, "skipping a listing in an unpriced currency");
        }
    }
    Ok(asking)
}

/// Something whose trade searches are cached and refreshed.
#[async_trait]
pub(crate) trait CachedSearch: Sync {
    type Key: Send + Sync;
    /// What makes two keys the same search.
    type Id: Eq + Hash + Send;

    fn id(key: &Self::Key) -> Self::Id;
    fn describe(key: &Self::Key) -> impl Display;
    async fn is_fresh(&self, key: &Self::Key) -> Result<bool, RepoError>;
    /// Search and store the outcome.
    async fn search_and_store(
        &self,
        key: &Self::Key,
        priority: TradePriority,
    ) -> Result<Result<(), TradeError>, RepoError>;
}

/// Search if the cached search is stale. Returns whether it searched.
pub(crate) async fn refresh_one<S: CachedSearch>(
    cache: &S,
    key: &S::Key,
    priority: TradePriority,
) -> Result<bool, RepoError> {
    if cache.is_fresh(key).await? {
        return Ok(false);
    }
    match cache.search_and_store(key, priority).await? {
        Ok(()) => Ok(true),
        // The queue has logged why.
        Err(TradeError::QueueFull) => Ok(false),
        Err(e) => {
            warn!(search = %S::describe(key), error = %e, "trade search failed");
            Ok(false)
        }
    }
}

/// Search each stale one of `keys` once, stopping at the rate limit. Returns
/// how many it searched.
pub(crate) async fn refresh_stale<S: CachedSearch>(
    cache: &S,
    keys: impl IntoIterator<Item = S::Key> + Send,
) -> Result<usize, RepoError> {
    let mut seen = HashSet::new();
    let mut searched = 0;
    for key in keys {
        if !seen.insert(S::id(&key)) || cache.is_fresh(&key).await? {
            continue;
        }
        match cache
            .search_and_store(&key, TradePriority::Background)
            .await?
        {
            Ok(()) => searched += 1,
            Err(TradeError::RateLimited { retry_after_secs }) => {
                info!(
                    retry_after_secs,
                    "trade rate limit reached; the rest wait for the next refresh"
                );
                break;
            }
            Err(TradeError::QueueFull) => {
                info!("trade request queue is full; the rest wait for the next refresh");
                break;
            }
            Err(e) => warn!(search = %S::describe(&key), error = %e, "trade search failed"),
        }
    }
    Ok(searched)
}
