//! Reads of a catalogue item's price history, reused for a while (ADR 0020).
//! Nothing is stored: a restart starts the cache empty.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration as StdDuration, Instant};

use poe_queue_domain::league::League;
use poe_queue_domain::time::Timestamp;

use crate::port::inbound::price_history::HistoryRange;
use crate::port::outbound::catalogue_history::{CatalogueHistory, CataloguePoint};

/// The data is hourly and the catalogue refreshes every 30 minutes.
const FRESH_FOR: StdDuration = StdDuration::from_mins(30);
/// A failure is kept briefly, so an outage isn't asked about by every card.
const FAILURE_FOR: StdDuration = StdDuration::from_mins(2);
/// A read that takes longer is given up on: the page shows a note instead.
/// The client spaces its requests 500 ms apart and times each one out after
/// 30 s, so this has to cover a queue of them as well: it is only the backstop
/// for a source that never answers.
const READ_TIMEOUT: StdDuration = StdDuration::from_secs(60);
const LIMIT: usize = 256;

type Key = (League, i64, HistoryRange);
/// What the last read of a key gave, and when. A failed read keeps the points
/// of the one before it, which are stale but better than none.
struct Last {
    when: Instant,
    ok: bool,
    points: Option<Arc<[CataloguePoint]>>,
}
/// One read of a key, held across the request so a second asker waits for it.
type Slot = Arc<tokio::sync::Mutex<Option<Last>>>;

pub struct CachedCatalogueHistory {
    source: Arc<dyn CatalogueHistory>,
    slots: Mutex<HashMap<Key, Slot>>,
    fresh_for: StdDuration,
    failure_for: StdDuration,
}

impl CachedCatalogueHistory {
    #[must_use]
    pub fn new(source: Arc<dyn CatalogueHistory>) -> Self {
        Self::with_lifetimes(source, FRESH_FOR, FAILURE_FOR)
    }

    #[must_use]
    pub fn with_lifetimes(
        source: Arc<dyn CatalogueHistory>,
        fresh_for: StdDuration,
        failure_for: StdDuration,
    ) -> Self {
        Self {
            source,
            slots: Mutex::new(HashMap::new()),
            fresh_for,
            failure_for,
        }
    }

    /// The item's prices since `since`, oldest first, from the cache while it
    /// is fresh; one request at a time per league, item and range. `None` when
    /// the source failed or took too long.
    pub async fn read(
        &self,
        league: &League,
        catalogue_id: i64,
        range: HistoryRange,
        since: Timestamp,
    ) -> Option<Arc<[CataloguePoint]>> {
        let slot = self.slot((league.clone(), catalogue_id, range));
        let mut held = slot.lock().await;
        if let Some(last) = held.as_ref() {
            let lifetime = if last.ok {
                self.fresh_for
            } else {
                self.failure_for
            };
            if last.when.elapsed() < lifetime {
                return last.points.clone();
            }
        }
        let read = match tokio::time::timeout(
            READ_TIMEOUT,
            self.source.history(league, catalogue_id, since),
        )
        .await
        {
            Ok(Ok(points)) => Some(Arc::from(points)),
            Ok(Err(e)) => {
                tracing::debug!(error = %e, "no catalogue price history");
                None
            }
            Err(_) => {
                tracing::debug!("catalogue price history timed out");
                None
            }
        };
        let ok = read.is_some();
        let points = read.or_else(|| held.take().and_then(|last| last.points));
        *held = Some(Last {
            when: Instant::now(),
            ok,
            points: points.clone(),
        });
        points
    }

    fn slot(&self, key: Key) -> Slot {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        if slots.len() >= LIMIT && !slots.contains_key(&key) {
            // A slot someone holds is in use; the rest are only memory.
            slots.retain(|_, slot| Arc::strong_count(slot) > 1);
            if slots.len() >= LIMIT {
                // Every slot is in use: this key reads without being kept, so
                // one request at a time per key doesn't hold for it.
                return Slot::default();
            }
        }
        slots.entry(key).or_default().clone()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use poe_queue_domain::time::{Duration, now};

    use super::*;
    use crate::port::outbound::pricing::PricingError;

    struct Source {
        calls: AtomicUsize,
        fail: bool,
    }

    impl Source {
        fn new(fail: bool) -> Arc<Self> {
            Arc::new(Self {
                calls: AtomicUsize::new(0),
                fail,
            })
        }

        fn calls(&self) -> usize {
            self.calls.load(Ordering::SeqCst)
        }
    }

    #[async_trait]
    impl CatalogueHistory for Source {
        async fn history(
            &self,
            _: &League,
            _: i64,
            since: Timestamp,
        ) -> Result<Vec<CataloguePoint>, PricingError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            // Another asker has time to arrive while the read is out.
            tokio::task::yield_now().await;
            if self.fail {
                return Err(PricingError::Unavailable("down".into()));
            }
            Ok(vec![CataloguePoint {
                at: since,
                price_exalted: 1.0,
            }])
        }
    }

    fn league() -> League {
        League::new("Standard").unwrap()
    }

    async fn read(cache: &CachedCatalogueHistory, id: i64, range: HistoryRange) -> bool {
        cache
            .read(&league(), id, range, now() - Duration::days(8))
            .await
            .is_some()
    }

    #[tokio::test]
    async fn a_fresh_read_is_reused_per_league_item_and_range() {
        let source = Source::new(false);
        let cache = CachedCatalogueHistory::new(source.clone());
        assert!(read(&cache, 1, HistoryRange::Week).await);
        assert!(read(&cache, 1, HistoryRange::Week).await);
        assert_eq!(source.calls(), 1);
        assert!(read(&cache, 2, HistoryRange::Week).await);
        assert!(read(&cache, 1, HistoryRange::All).await);
        let other = League::new("Hardcore").unwrap();
        let since = now() - Duration::days(8);
        assert!(
            cache
                .read(&other, 1, HistoryRange::Week, since)
                .await
                .is_some()
        );
        assert_eq!(source.calls(), 4);
    }

    #[tokio::test]
    async fn askers_at_once_share_one_request() {
        let source = Source::new(false);
        let cache = CachedCatalogueHistory::new(source.clone());
        let (a, b, c) = tokio::join!(
            read(&cache, 1, HistoryRange::Week),
            read(&cache, 1, HistoryRange::Week),
            read(&cache, 1, HistoryRange::Week)
        );
        assert!(a && b && c);
        assert_eq!(source.calls(), 1);
    }

    #[tokio::test]
    async fn a_failure_is_kept_for_a_while_and_then_asked_again() {
        let source = Source::new(true);
        let cache = CachedCatalogueHistory::new(source.clone());
        assert!(!read(&cache, 1, HistoryRange::Week).await);
        assert!(!read(&cache, 1, HistoryRange::Week).await);
        assert_eq!(
            source.calls(),
            1,
            "not asked again within the failure's life"
        );

        let source = Source::new(true);
        let cache =
            CachedCatalogueHistory::with_lifetimes(source.clone(), FRESH_FOR, StdDuration::ZERO);
        assert!(!read(&cache, 1, HistoryRange::Week).await);
        assert!(!read(&cache, 1, HistoryRange::Week).await);
        assert_eq!(source.calls(), 2);
    }

    #[tokio::test]
    async fn a_failed_refresh_keeps_the_points_it_had() {
        struct Flaky(AtomicUsize);
        #[async_trait]
        impl CatalogueHistory for Flaky {
            async fn history(
                &self,
                _: &League,
                _: i64,
                since: Timestamp,
            ) -> Result<Vec<CataloguePoint>, PricingError> {
                if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                    Ok(vec![CataloguePoint {
                        at: since,
                        price_exalted: 1.0,
                    }])
                } else {
                    Err(PricingError::Unavailable("down".into()))
                }
            }
        }
        let cache = CachedCatalogueHistory::with_lifetimes(
            Arc::new(Flaky(AtomicUsize::new(0))),
            StdDuration::ZERO,
            FAILURE_FOR,
        );
        assert!(read(&cache, 1, HistoryRange::Week).await);
        assert!(
            read(&cache, 1, HistoryRange::Week).await,
            "the refresh failed; the old points stand in"
        );
    }

    #[tokio::test]
    async fn a_stale_read_is_asked_again() {
        let source = Source::new(false);
        let cache =
            CachedCatalogueHistory::with_lifetimes(source.clone(), StdDuration::ZERO, FAILURE_FOR);
        assert!(read(&cache, 1, HistoryRange::Week).await);
        assert!(read(&cache, 1, HistoryRange::Week).await);
        assert_eq!(source.calls(), 2);
    }

    fn key(id: i64) -> Key {
        (league(), id, HistoryRange::Week)
    }

    /// One slot that stays held, and `idle` that nobody holds.
    fn fill(cache: &CachedCatalogueHistory, idle: usize) -> Slot {
        let held = cache.slot(key(0));
        for id in 1..=i64::try_from(idle).unwrap() {
            cache.slot(key(1000 + id));
        }
        held
    }

    fn kept(cache: &CachedCatalogueHistory) -> Vec<Key> {
        cache.slots.lock().unwrap().keys().cloned().collect()
    }

    #[tokio::test]
    async fn a_full_cache_drops_idle_slots_but_not_ones_in_use() {
        let cache = CachedCatalogueHistory::new(Source::new(false));
        let _held = fill(&cache, LIMIT - 1);
        assert_eq!(kept(&cache).len(), LIMIT);
        assert!(read(&cache, 1, HistoryRange::Week).await);
        let mut now_kept = kept(&cache);
        now_kept.sort_by_key(|k| k.1);
        assert_eq!(now_kept, [key(0), key(1)]);
    }

    #[tokio::test]
    async fn a_key_already_kept_is_not_evicted_by_a_full_cache() {
        let source = Source::new(false);
        let cache = CachedCatalogueHistory::new(source.clone());
        fill(&cache, LIMIT - 2);
        assert!(read(&cache, 1, HistoryRange::Week).await);
        assert_eq!(kept(&cache).len(), LIMIT);
        assert!(read(&cache, 1, HistoryRange::Week).await);
        assert_eq!(source.calls(), 1, "its read was kept");
    }

    #[tokio::test]
    async fn when_every_slot_is_in_use_a_new_key_is_read_without_being_kept() {
        let source = Source::new(false);
        let cache = CachedCatalogueHistory::new(source.clone());
        let _held: Vec<Slot> = (0..i64::try_from(LIMIT).unwrap())
            .map(|id| cache.slot(key(id)))
            .collect();
        assert!(read(&cache, 1000, HistoryRange::Week).await);
        assert_eq!(kept(&cache).len(), LIMIT);
        assert!(!kept(&cache).contains(&key(1000)));
    }
}

#[cfg(test)]
mod fuzz_tests;
