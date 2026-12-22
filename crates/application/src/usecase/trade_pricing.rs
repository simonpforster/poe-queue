//! What the gem (ADR 0011) and trade link (ADR 0012) prices share: turning
//! listings into exalted, freshness, and refreshing what queues need.

use std::collections::HashSet;
use std::fmt::Display;
use std::hash::Hash;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use futures_util::{StreamExt, stream};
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

/// Asking prices in exalted, from the catalogue's prices in `league`, each
/// with the listing it came from. Listings in a currency it doesn't price
/// are skipped.
pub(crate) async fn priced_listings(
    items: &dyn ItemRepository,
    league: &League,
    listings: &[TradeListing],
) -> Result<Vec<(f64, TradeListing)>, RepoError> {
    let mut currencies: Vec<String> = listings
        .iter()
        .map(|l| l.currency.clone())
        .filter(|c| c != EXALTED)
        .collect();
    currencies.sort();
    currencies.dedup();
    let rates = items.find_by_api_ids(league, &currencies).await?;
    let mut priced = Vec::with_capacity(listings.len());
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
            priced.push((l.amount * rate, l.clone()));
        } else {
            warn!(currency = %l.currency, "skipping a listing in an unpriced currency");
        }
    }
    Ok(priced)
}

/// Asking prices in exalted; see [`priced_listings`].
pub(crate) async fn asking_exalted(
    items: &dyn ItemRepository,
    league: &League,
    listings: &[TradeListing],
) -> Result<Vec<f64>, RepoError> {
    Ok(priced_listings(items, league, listings)
        .await?
        .into_iter()
        .map(|(exalted, _)| exalted)
        .collect())
}

/// The league's divine in exalted, when the catalogue prices it.
pub(crate) async fn divine_rate(
    items: &dyn ItemRepository,
    league: &League,
) -> Result<Option<f64>, RepoError> {
    let found = items
        .find_by_api_ids(league, &["divine".to_string()])
        .await?;
    Ok(found
        .get("divine")
        .and_then(|i| i.current_price().map(|p| p.amount))
        .filter(|r| r.is_finite() && *r > 0.0))
}

/// How many searches of one pass wait in the trade queue at once: enough to
/// keep it busy, few enough to leave its background room to others.
const SWEEP_IN_QUEUE: usize = 16;

/// Something whose trade searches are cached and refreshed.
#[async_trait]
pub(crate) trait CachedSearch: Sync {
    type Key: Send + Sync;
    /// What makes two keys the same search.
    type Id: Eq + Hash + Send;

    fn id(key: &Self::Key) -> Self::Id;
    fn describe(key: &Self::Key) -> impl Display;
    /// How long a search is reused.
    fn cache_for(&self) -> Duration;
    /// When the cached search was made, if there is one.
    async fn fetched_at(&self, key: &Self::Key) -> Result<Option<Timestamp>, RepoError>;
    /// Search and store the outcome.
    async fn search_and_store(
        &self,
        key: &Self::Key,
        priority: TradePriority,
    ) -> Result<Result<(), TradeError>, RepoError>;
    /// Tell open boards that a price has landed.
    fn announce(&self);
}

async fn is_cached<S: CachedSearch>(cache: &S, key: &S::Key) -> Result<bool, RepoError> {
    Ok(cache
        .fetched_at(key)
        .await?
        .is_some_and(|at| is_fresh(at, cache.cache_for())))
}

/// Search if the cached search is stale. Returns whether it searched.
pub(crate) async fn refresh_one<S: CachedSearch>(
    cache: &S,
    key: &S::Key,
    priority: TradePriority,
) -> Result<bool, RepoError> {
    if is_cached(cache, key).await? {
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

/// Search the stale ones of `keys` once, the longest unsearched first and at
/// most `limit` of them; the rest wait for the next pass. Searches go to the
/// trade queue's background lane a few at a time, and each finished one is
/// announced. A rate limit the queue could not wait out (a penalty of
/// minutes) or a full queue ends the pass, as the searches left would be
/// refused too. Returns how many it searched.
pub(crate) async fn refresh_stale<S: CachedSearch>(
    cache: &S,
    keys: impl IntoIterator<Item = S::Key> + Send,
    limit: usize,
) -> Result<usize, RepoError> {
    let mut seen = HashSet::new();
    let mut stale = Vec::new();
    for key in keys {
        if !seen.insert(S::id(&key)) {
            continue;
        }
        let fetched = cache.fetched_at(&key).await?;
        if !fetched.is_some_and(|at| is_fresh(at, cache.cache_for())) {
            stale.push((fetched, key));
        }
    }
    stale.sort_by_key(|(fetched, _)| *fetched);
    if stale.len() > limit {
        info!(
            stale = stale.len(),
            limit, "more trade searches are stale than one pass takes; the newest wait"
        );
        stale.truncate(limit);
    }
    let stopped = AtomicBool::new(false);
    let results: Vec<Result<bool, RepoError>> = stream::iter(stale)
        .map(|(_, key)| {
            let stopped = &stopped;
            async move {
                if stopped.load(Ordering::SeqCst) {
                    return Ok(false);
                }
                match cache.search_and_store(&key, TradePriority::Background).await? {
                    Ok(()) => {
                        cache.announce();
                        Ok(true)
                    }
                    Err(e @ (TradeError::RateLimited { .. } | TradeError::QueueFull)) => {
                        if !stopped.swap(true, Ordering::SeqCst) {
                            info!(error = %e, "trade requests are being held back; the rest wait for the next pass");
                        }
                        Ok(false)
                    }
                    Err(e) => {
                        warn!(search = %S::describe(&key), error = %e, "trade search failed");
                        Ok(false)
                    }
                }
            }
        })
        .buffer_unordered(SWEEP_IN_QUEUE)
        .collect()
        .await;
    let mut searched = 0;
    for result in results {
        searched += usize::from(result?);
    }
    Ok(searched)
}
