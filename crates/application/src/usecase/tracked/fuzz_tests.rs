//! The pricing engine's state against a tracker that answers at random:
//! ids it was never asked about, prices of every age and currency, every
//! error, batches of the wrong length. Run longer with
//! `PROPTEST_CASES=20000 cargo test -p poe-queue-application --release tracked::fuzz_tests`.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use proptest::prelude::*;

use poe_queue_domain::time::{Duration, Timestamp, now};

use super::{MAX_PRICE_AGE, Pacing, RegistrationGate, Standing, Tracked};
use crate::port::outbound::events::RecordedEvents;
use crate::port::outbound::tracked_search_repo::{SearchKey, SearchKind};
use crate::port::outbound::tracker::{
    BatchOutcome, ClientKey, History, LatestItem, LatestPrices, PriceTracker, PriceUnit,
    Resolution, TrackedOutcome, TrackedPrice, TrackedSearch, TrackedState, TrackerError, TrackerId,
    TrackerQuery, TrackerStatus, ViewReport,
};
use crate::testing::MemTrackedSearches;

fn id_of(n: u8) -> TrackerId {
    TrackerId::parse(&format!("{:032x}", n % 6)).unwrap()
}

/// Draws its answers from a tape of bytes, so a failing case replays.
struct Wild {
    tape: Mutex<Vec<u8>>,
    /// Answers `latest_many` with ids it was never asked about too.
    strays: bool,
}

impl Wild {
    fn byte(&self) -> u8 {
        self.tape.lock().unwrap().pop().unwrap_or(0)
    }

    fn price(&self) -> Option<TrackedPrice> {
        if self.byte().is_multiple_of(4) {
            return None;
        }
        let age = [0, 60, 3600, 47 * 3600, 49 * 3600, 400 * 3600][usize::from(self.byte() % 6)];
        Some(TrackedPrice {
            taken_at: now() - Duration::seconds(age),
            outcome: [
                TrackedOutcome::Priced,
                TrackedOutcome::NoListings,
                TrackedOutcome::Unknown,
            ][usize::from(self.byte() % 3)],
            median: [Some(1.0), None, Some(0.0), Some(1e12)][usize::from(self.byte() % 4)],
            cheapest: Some(0.5),
            total: u32::from(self.byte()),
            currency: ["exalted", "divine", "", "chaos"][usize::from(self.byte() % 4)].into(),
            cheapest_item: None,
        })
    }

    fn state(&self) -> TrackedState {
        use TrackedState::{Active, Dormant, Ended, Expired, Pending, Unknown};
        [Pending, Active, Dormant, Expired, Ended, Unknown][usize::from(self.byte() % 6)]
    }

    fn error(&self) -> TrackerError {
        match self.byte() % 7 {
            0 => TrackerError::Unavailable("down".into()),
            1 => TrackerError::InvalidResponse("junk".into()),
            2 => TrackerError::RateLimited {
                retry_after_secs: u64::from(self.byte()),
            },
            3 => TrackerError::Rejected("no".into()),
            4 => TrackerError::NotFound,
            5 => TrackerError::Unsupported,
            _ => TrackerError::Unauthorized,
        }
    }
}

#[async_trait]
impl PriceTracker for Wild {
    async fn register(
        &self,
        _: &TrackerQuery,
        _: Option<&ClientKey>,
    ) -> Result<TrackedSearch, TrackerError> {
        if self.byte().is_multiple_of(3) {
            return Err(self.error());
        }
        Ok(TrackedSearch {
            id: id_of(self.byte()),
            state: self.state(),
            latest: self.price(),
            next_refresh_at: None,
        })
    }

    async fn register_batch(
        &self,
        queries: &[TrackerQuery],
    ) -> Result<Vec<BatchOutcome>, TrackerError> {
        if self.byte().is_multiple_of(4) {
            return Err(self.error());
        }
        // Not necessarily one answer per search.
        let n = (queries.len() + usize::from(self.byte() % 3)).saturating_sub(1);
        Ok((0..n)
            .map(|_| match self.byte() % 3 {
                0 => BatchOutcome::Taken {
                    id: id_of(self.byte()),
                    state: self.state(),
                },
                1 => BatchOutcome::Invalid("no".into()),
                _ => BatchOutcome::Unknown,
            })
            .collect())
    }

    async fn latest_many(
        &self,
        ids: &[TrackerId],
        _: PriceUnit,
    ) -> Result<LatestPrices, TrackerError> {
        if self.byte().is_multiple_of(4) {
            return Err(self.error());
        }
        let mut all = LatestPrices::default();
        for id in ids {
            match self.byte() % 4 {
                0 => all.not_found.push(id.clone()),
                1 => {}
                _ => all.items.push(LatestItem {
                    id: id.clone(),
                    state: self.state(),
                    latest: self.price(),
                }),
            }
        }
        if self.strays {
            for n in 0..40u8 {
                all.items.push(LatestItem {
                    id: TrackerId::parse(&format!("{:032x}", 1000 + u32::from(n))).unwrap(),
                    state: TrackedState::Active,
                    latest: None,
                });
            }
        }
        Ok(all)
    }

    async fn history(
        &self,
        _: &TrackerId,
        _: Timestamp,
        _: Timestamp,
        _: Resolution,
        _: PriceUnit,
    ) -> Result<History, TrackerError> {
        Err(TrackerError::Unsupported)
    }

    async fn status(&self) -> Result<TrackerStatus, TrackerError> {
        Err(TrackerError::Unsupported)
    }

    async fn report_views(&self, _: &[ViewReport]) -> Result<u32, TrackerError> {
        Err(TrackerError::Unsupported)
    }

    async fn report_keepalives(&self, _: &[ViewReport]) -> Result<u32, TrackerError> {
        Err(TrackerError::Unsupported)
    }
}

#[derive(Debug, Clone)]
enum Op {
    RegisterNew { key: u8, retry_silent: bool },
    RegisterForPage { key: u8 },
    ReadPass { wanted: Vec<u8>, stale_mark: bool },
    RegisterPass { wanted: Vec<u8> },
    Age { hours: u8 },
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        3 => (0..8u8, any::<bool>()).prop_map(|(key, retry_silent)| Op::RegisterNew { key, retry_silent }),
        2 => (0..8u8).prop_map(|key| Op::RegisterForPage { key }),
        4 => (prop::collection::vec(0..8u8, 0..8), any::<bool>()).prop_map(|(wanted, stale_mark)| Op::ReadPass { wanted, stale_mark }),
        3 => prop::collection::vec(0..8u8, 0..8).prop_map(|wanted| Op::RegisterPass { wanted }),
        1 => (0..100u8).prop_map(|hours| Op::Age { hours }),
    ]
}

fn key(n: u8) -> SearchKey {
    ("Standard".to_string(), format!("subject{n}"))
}

fn wanted(keys: &[u8]) -> Vec<(SearchKey, Option<TrackerQuery>)> {
    keys.iter()
        .map(|n| (key(*n), Some(TrackerQuery::Link(format!("subject{n}")))))
        .collect()
}

fn engine(tracker: Arc<Wild>, repo: Arc<MemTrackedSearches>, kind: SearchKind) -> Tracked {
    Tracked::new(
        kind,
        tracker,
        repo,
        Arc::new(RecordedEvents::default()),
        Pacing {
            register_limit: 5,
            fresh_for: Duration::minutes(15),
            gate: RegistrationGate::new(),
        },
    )
}

fn run<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

proptest! {

    #[test]
    fn whatever_the_tracker_says_the_engine_stays_consistent(
        ops in prop::collection::vec(op(), 1..25),
        tape in prop::collection::vec(any::<u8>(), 0..400),
        gem in any::<bool>(),
    ) {
        run(async {
            let tracker = Arc::new(Wild { tape: Mutex::new(tape), strays: false });
            let repo = Arc::new(MemTrackedSearches::default());
            let kind = if gem { SearchKind::Gem } else { SearchKind::Link };
            let engine = engine(tracker, repo.clone(), kind);
            for op in ops {
                match op {
                    Op::RegisterNew { key: k, retry_silent } => {
                        engine.register_new(&key(k), &TrackerQuery::Link(format!("subject{k}")), retry_silent).await;
                    }
                    Op::RegisterForPage { key: k } => {
                        engine.register_for_page(&key(k), &TrackerQuery::Link(format!("subject{k}"))).await;
                    }
                    Op::ReadPass { wanted: w, stale_mark } => {
                        let mark = if stale_mark { 0 } else { engine.mark() };
                        engine.read_pass(mark, &wanted(&w)).await.unwrap();
                    }
                    Op::RegisterPass { wanted: w } => {
                        engine.register_pass(&wanted(&w)).await.unwrap();
                    }
                    Op::Age { hours } => engine.age(Duration::hours(i64::from(hours))),
                }
                // What is remembered is what is stored, and the reverse.
                let remembered: HashSet<SearchKey> = engine.memory().ids.keys().cloned().collect();
                let stored: HashSet<SearchKey> = repo.0.lock().unwrap().keys().filter(|(k, _)| *k == kind).map(|(_, key)| key.clone()).collect();
                prop_assert_eq!(&remembered, &stored, "memory and store disagree");
                // A price is shown only while it is usable.
                for n in 0..8 {
                    if let Standing::Latest(price) = engine.standing(&key(n)) {
                        prop_assert_eq!(price.currency.as_str(), "exalted");
                        prop_assert!(now() - price.taken_at < MAX_PRICE_AGE);
                    }
                }
            }
            Ok(())
        })?;
    }
}

/// The tracker answers about searches that were never asked for: they must
/// not pile up in memory, whatever a misbehaving tracker sends.
#[test]
#[ignore = "finding: a /latest read keeps the price of every id the tracker answers with, asked for or not"]
fn prices_of_ids_nobody_asked_about_are_not_kept() {
    run(async {
        // Every byte 1: the read succeeds and says nothing about the asked id.
        let tracker = Arc::new(Wild {
            tape: Mutex::new(vec![1; 8]),
            strays: true,
        });
        let repo = Arc::new(MemTrackedSearches::default());
        let engine = engine(tracker, repo, SearchKind::Link);
        engine.ensure_loaded().await.unwrap();
        engine
            .keep(&key(1), id_of(1), TrackedState::Active, None)
            .await;
        engine
            .read_pass(engine.mark(), &wanted(&[1]))
            .await
            .unwrap();
        assert!(
            engine.memory().prices.len() <= 1,
            "{} prices kept",
            engine.memory().prices.len()
        );
    });
}
