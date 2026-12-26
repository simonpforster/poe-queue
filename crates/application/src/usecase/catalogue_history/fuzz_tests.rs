//! The catalogue history cache under many askers at once: one read in flight
//! per key, stale points kept through a failure, no key's answer given to
//! another. Run longer with
//! `PROPTEST_CASES=5000 cargo test -p poe-queue-application --release catalogue_history::fuzz_tests`.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration as StdDuration;

use async_trait::async_trait;
use proptest::prelude::*;

use poe_queue_domain::league::League;
use poe_queue_domain::time::{Duration, Timestamp, now};

use super::{CachedCatalogueHistory, LIMIT};
use crate::port::inbound::price_history::HistoryRange;
use crate::port::outbound::catalogue_history::{CatalogueHistory, CataloguePoint};
use crate::port::outbound::pricing::PricingError;

/// Answers with the item's id as its price, so a mix-up shows. Counts the reads
/// under way per item, and fails when told to.
#[derive(Default)]
struct Source {
    in_flight: Mutex<HashMap<(i64, String, Timestamp), usize>>,
    most_in_flight: AtomicUsize,
    calls: AtomicUsize,
    failing: Mutex<bool>,
}

#[async_trait]
impl CatalogueHistory for Source {
    async fn history(
        &self,
        league: &League,
        id: i64,
        since: Timestamp,
    ) -> Result<Vec<CataloguePoint>, PricingError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        {
            let mut open = self.in_flight.lock().unwrap();
            let n = open
                .entry((id, league.as_str().to_string(), since))
                .or_default();
            *n += 1;
            self.most_in_flight.fetch_max(*n, Ordering::SeqCst);
        }
        for _ in 0..3 {
            tokio::task::yield_now().await;
        }
        *self
            .in_flight
            .lock()
            .unwrap()
            .get_mut(&(id, league.as_str().to_string(), since))
            .unwrap() -= 1;
        if *self.failing.lock().unwrap() {
            return Err(PricingError::Unavailable("down".into()));
        }
        Ok(vec![CataloguePoint {
            at: since,
            price_exalted: f64::from(i32::try_from(id).unwrap()),
        }])
    }
}

fn run<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

fn range(n: bool) -> HistoryRange {
    if n {
        HistoryRange::Week
    } else {
        HistoryRange::All
    }
}

proptest! {

    #[test]
    fn askers_share_one_read_and_never_get_another_items_points(
        asks in prop::collection::vec((0..6i64, any::<bool>(), any::<bool>()), 1..60),
        fresh_ms in prop::sample::select(vec![0u64, 1, 5, 100_000]),
    ) {
        run(async {
            let source = Arc::new(Source::default());
            let cache = Arc::new(CachedCatalogueHistory::with_lifetimes(
                source.clone(),
                StdDuration::from_millis(fresh_ms),
                StdDuration::from_millis(fresh_ms),
            ));
            let base = now();
            let mut jobs = tokio::task::JoinSet::new();
            for (id, week, hardcore) in asks {
                let cache = cache.clone();
                let league = League::new(if hardcore { "Hardcore" } else { "Standard" }).unwrap();
                jobs.spawn(async move {
                    let got = cache.read(&league, id, range(week), base - Duration::days(if week { 8 } else { 120 })).await;
                    (id, got)
                });
            }
            while let Some(done) = jobs.join_next().await {
                let (id, got) = done.unwrap();
                let got = got.expect("the source works");
                prop_assert_eq!(got.len(), 1);
                prop_assert!((got[0].price_exalted - f64::from(i32::try_from(id).unwrap())).abs() < f64::EPSILON, "item {id} got {:?}", got[0]);
            }
            // One read at a time per league, item and range (each range has its own `since`).
            prop_assert!(source.most_in_flight.load(Ordering::SeqCst) <= 1, "{}", source.most_in_flight.load(Ordering::SeqCst));
            Ok(())
        })?;
    }

    #[test]
    fn one_key_is_read_one_at_a_time_and_a_failure_keeps_the_old_points(askers in 1usize..40) {
        run(async {
            let source = Arc::new(Source::default());
            let cache = Arc::new(CachedCatalogueHistory::with_lifetimes(source.clone(), StdDuration::ZERO, StdDuration::ZERO));
            let league = League::standard();
            let since = now() - Duration::days(8);
            assert!(cache.read(&league, 7, HistoryRange::Week, since).await.is_some());
            *source.failing.lock().unwrap() = true;
            let mut jobs = tokio::task::JoinSet::new();
            for _ in 0..askers {
                let (cache, league) = (cache.clone(), league.clone());
                jobs.spawn(async move { cache.read(&league, 7, HistoryRange::Week, since).await });
            }
            while let Some(done) = jobs.join_next().await {
                prop_assert!(done.unwrap().is_some(), "a failed read must serve the points from before");
            }
            prop_assert_eq!(source.most_in_flight.load(Ordering::SeqCst), 1);
            Ok(())
        })?;
    }
}

/// With more keys in use at once than the cache keeps, every asker still gets
/// its own item's answer, and the cache stays bounded.
#[test]
fn more_keys_than_the_cache_holds_are_still_answered_correctly() {
    run(async {
        let source = Arc::new(Source::default());
        let cache = Arc::new(CachedCatalogueHistory::new(source.clone()));
        let mut jobs = tokio::task::JoinSet::new();
        for id in 0..i64::try_from(LIMIT * 3).unwrap() {
            let cache = cache.clone();
            jobs.spawn(async move {
                let got = cache
                    .read(&League::standard(), id, HistoryRange::Week, now())
                    .await;
                (id, got)
            });
        }
        while let Some(done) = jobs.join_next().await {
            let (id, got) = done.unwrap();
            assert!(
                (got.unwrap()[0].price_exalted - f64::from(i32::try_from(id).unwrap())).abs()
                    < f64::EPSILON
            );
        }
        assert!(cache.slots.lock().unwrap().len() <= LIMIT);
    });
}
