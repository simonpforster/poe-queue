//! The view reporter under random sequences of looks, board loads and
//! flushes against a tracker that fails in every way it can. Run longer with
//! `PROPTEST_CASES=20000 cargo test -p poe-queue-application --release view_reporter::fuzz_tests`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use proptest::prelude::*;

use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::league::League;
use poe_queue_domain::time::{Timestamp, from_unix_seconds};
use poe_queue_domain::user::value::UserId;

use super::{MOST_PENDING, PER_CALL, ViewReporter};
use crate::port::outbound::RepoError;
use crate::port::outbound::tracked_search_repo::{SearchKey, SearchKind, TrackedSearchRepository};
use crate::port::outbound::tracker::{
    BatchOutcome, ClientKey, History, LatestPrices, PriceTracker, PriceUnit, Resolution,
    TrackedSearch, TrackerError, TrackerId, TrackerQuery, TrackerStatus, ViewReport,
};

const SECRET: &str = "0123456789abcdef-secret";

fn id_of(n: usize) -> TrackerId {
    TrackerId::parse(&format!("{n:032x}")).unwrap()
}

/// Answers each call as scripted, then well; keeps what it accepted.
#[derive(Default)]
struct Tracker {
    script: Mutex<Vec<Result<(), TrackerError>>>,
    accepted_views: Mutex<Vec<Vec<ViewReport>>>,
    accepted_keepalives: Mutex<Vec<Vec<ViewReport>>>,
    calls: Mutex<usize>,
    /// Runs inside the first views call, as a user looking at a page would.
    during_first: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Tracker {
    fn next(&self) -> Result<(), TrackerError> {
        *self.calls.lock().unwrap() += 1;
        let mut script = self.script.lock().unwrap();
        if script.is_empty() {
            Ok(())
        } else {
            script.remove(0)
        }
    }
}

#[async_trait]
impl PriceTracker for Tracker {
    async fn register(
        &self,
        _: &TrackerQuery,
        _: Option<&ClientKey>,
    ) -> Result<TrackedSearch, TrackerError> {
        Err(TrackerError::Unsupported)
    }
    async fn register_batch(&self, _: &[TrackerQuery]) -> Result<Vec<BatchOutcome>, TrackerError> {
        Err(TrackerError::Unsupported)
    }
    async fn latest_many(
        &self,
        _: &[TrackerId],
        _: PriceUnit,
    ) -> Result<LatestPrices, TrackerError> {
        Err(TrackerError::Unsupported)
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
    async fn report_views(&self, v: &[ViewReport]) -> Result<u32, TrackerError> {
        if let Some(hook) = self.during_first.lock().unwrap().take() {
            hook();
        }
        self.next()?;
        self.accepted_views.lock().unwrap().push(v.to_vec());
        Ok(u32::try_from(v.len()).unwrap())
    }
    async fn report_keepalives(&self, v: &[ViewReport]) -> Result<u32, TrackerError> {
        self.next()?;
        self.accepted_keepalives.lock().unwrap().push(v.to_vec());
        Ok(u32::try_from(v.len()).unwrap())
    }
}

/// Knows a fixed set of searches, as the database would.
struct Known(HashMap<(SearchKind, SearchKey), TrackerId>);

#[async_trait]
impl TrackedSearchRepository for Known {
    async fn all(
        &self,
        kind: SearchKind,
    ) -> Result<Vec<(SearchKey, TrackerId, Timestamp)>, RepoError> {
        Ok(self
            .0
            .iter()
            .filter(|((k, _), _)| *k == kind)
            .map(|((_, key), id)| (key.clone(), id.clone(), from_unix_seconds(0).unwrap()))
            .collect())
    }
    async fn save(
        &self,
        _: SearchKind,
        _: &SearchKey,
        _: &TrackerId,
        _: Timestamp,
    ) -> Result<(), RepoError> {
        Ok(())
    }
    async fn forget(&self, _: SearchKind, _: &[SearchKey]) -> Result<(), RepoError> {
        Ok(())
    }
}

const LINKS: [&str; 4] = [
    "https://www.pathofexile.com/trade2/search/poe2/Standard/known1",
    "https://www.pathofexile.com/trade2/search/poe2/Standard/known2",
    "https://www.pathofexile.com/trade2/search/poe2/Standard/unknown",
    "not a link <zq>",
];
const GEMS: [&str; 3] = ["Spark", "Herald of Ice", "Unknown Gem"];

fn known() -> Known {
    let mut map = HashMap::new();
    for (n, search) in ["known1", "known2"].into_iter().enumerate() {
        map.insert(
            (
                SearchKind::Link,
                ("Standard".to_string(), search.to_string()),
            ),
            id_of(n + 1),
        );
    }
    for (n, gem) in ["spark", "herald of ice"].into_iter().enumerate() {
        map.insert(
            (SearchKind::Gem, ("Standard".to_string(), gem.to_string())),
            id_of(n + 100),
        );
    }
    Known(map)
}

fn reporter(tracker: &Arc<Tracker>) -> ViewReporter {
    ViewReporter::new(tracker.clone(), Arc::new(known()), SECRET)
}

#[derive(Debug, Clone)]
enum Op {
    View {
        user: usize,
        search: usize,
    },
    Board {
        user: usize,
        links: Vec<usize>,
        gems: Vec<usize>,
    },
    Flush,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        4 => (0..3usize, 0..4usize).prop_map(|(user, search)| Op::View { user, search }),
        4 => (0..3usize, prop::collection::vec(0..LINKS.len(), 0..5), prop::collection::vec(0..GEMS.len(), 0..4))
            .prop_map(|(user, links, gems)| Op::Board { user, links, gems }),
        3 => Just(Op::Flush),
    ]
}

fn failure() -> impl Strategy<Value = Result<(), TrackerError>> {
    prop_oneof![
        6 => Just(Ok(())),
        2 => Just(Err(TrackerError::Unavailable("down".into()))),
        1 => Just(Err(TrackerError::InvalidResponse("junk".into()))),
        // No wait, so a later flush isn't held back by the quiet.
        1 => Just(Err(TrackerError::RateLimited { retry_after_secs: 0 })),
        1 => Just(Err(TrackerError::Rejected("no".into()))),
        1 => Just(Err(TrackerError::Unauthorized)),
    ]
}

fn run<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(f)
}

fn unique_pairs(calls: &[Vec<ViewReport>]) -> (usize, usize) {
    let all: Vec<_> = calls
        .iter()
        .flatten()
        .map(|r| (r.client.as_str().to_string(), r.id.as_str().to_string()))
        .collect();
    (all.len(), all.iter().collect::<HashSet<_>>().len())
}

proptest! {

    /// A user's look at a search is accepted by the tracker once a day, whatever
    /// the tracker does between; calls stay within the size it takes; and a
    /// refused token ends all reporting.
    #[test]
    fn a_look_is_reported_once_a_day_and_a_refusal_ends_it(
        ops in prop::collection::vec(op(), 1..40),
        script in prop::collection::vec(failure(), 0..12),
    ) {
        run(async {
            let tracker = Arc::new(Tracker::default());
            *tracker.script.lock().unwrap() = script;
            let r = reporter(&tracker);
            let users: Vec<UserId> = (0..3).map(|_| UserId::new()).collect();
            let league = League::standard();
            let mut refused_at = None;
            for op in ops.clone() {
                match op {
                    Op::View { user, search } => {
                        let key = ("Standard".to_string(), format!("known{}", search % 2 + 1));
                        r.viewed(&users[user], &key, &id_of(search % 2 + 1));
                    }
                    Op::Board { user, links, gems } => {
                        let links: Vec<String> = links.iter().map(|i| LINKS[*i].to_string()).collect();
                        let gems: Vec<GemTarget> = gems.iter().map(|i| GemTarget::new(GEMS[*i]).unwrap()).collect();
                        r.board_loaded(&users[user], &league, &links, &gems).await;
                    }
                    Op::Flush => {
                        r.flush().await;
                        if refused_at.is_none() && r.queue().refused {
                            refused_at = Some(*tracker.calls.lock().unwrap());
                        }
                    }
                }
            }
            r.flush().await;
            r.flush().await;
            // Liveness: a failure may drop reports, and a later look sends them
            // again, so with the tracker well, looking again and flushing
            // delivers every look that was made.
            if !r.queue().refused {
                tracker.script.lock().unwrap().clear();
                for op in &ops {
                    match op {
                        Op::View { user, search } => {
                            let key = ("Standard".to_string(), format!("known{}", search % 2 + 1));
                            r.viewed(&users[*user], &key, &id_of(search % 2 + 1));
                        }
                        Op::Board { user, links, gems } => {
                            let links: Vec<String> = links.iter().map(|i| LINKS[*i].to_string()).collect();
                            let gems: Vec<GemTarget> = gems.iter().map(|i| GemTarget::new(GEMS[*i]).unwrap()).collect();
                            r.board_loaded(&users[*user], &league, &links, &gems).await;
                        }
                        Op::Flush => {}
                    }
                }
                for _ in 0..3 {
                    r.flush().await;
                }
                let sent = |calls: &Mutex<Vec<Vec<ViewReport>>>| -> HashSet<(String, String)> {
                    calls.lock().unwrap().iter().flatten()
                        .map(|v| (v.client.as_str().to_string(), v.id.as_str().to_string()))
                        .collect()
                };
                let (views_sent, alive_sent) = (sent(&tracker.accepted_views), sent(&tracker.accepted_keepalives));
                for op in &ops {
                    match op {
                        Op::View { user, search } => {
                            let pair = (r.client_key(&users[*user]).as_str().to_string(), id_of(search % 2 + 1).as_str().to_string());
                            prop_assert!(views_sent.contains(&pair), "a look was never reported");
                        }
                        Op::Board { user, links, gems } => {
                            let client = r.client_key(&users[*user]).as_str().to_string();
                            let known = links.iter().filter(|i| **i < 2).map(|i| id_of(*i + 1))
                                .chain(gems.iter().filter(|i| **i < 2).map(|i| id_of(*i + 100)));
                            for id in known {
                                prop_assert!(alive_sent.contains(&(client.clone(), id.as_str().to_string())), "a board load was never kept alive");
                            }
                        }
                        Op::Flush => {}
                    }
                }
            }
            let views = tracker.accepted_views.lock().unwrap().clone();
            let alive = tracker.accepted_keepalives.lock().unwrap().clone();
            for calls in [&views, &alive] {
                prop_assert!(calls.iter().all(|c| !c.is_empty() && c.len() <= PER_CALL));
                let (total, unique) = unique_pairs(calls);
                prop_assert_eq!(total, unique, "a pair was accepted twice in a day");
            }
            let keys: HashSet<String> = users.iter().map(|u| r.client_key(u).as_str().to_string()).collect();
            for report in views.iter().chain(&alive).flatten() {
                prop_assert!(keys.contains(report.client.as_str()), "a report of nobody we know");
                prop_assert_eq!(report.client.as_str().len(), 32);
            }
            if let Some(calls) = refused_at {
                prop_assert_eq!(*tracker.calls.lock().unwrap(), calls, "reported after the token was refused");
            }
            Ok(())
        })?;
    }

    #[test]
    fn client_keys_are_stable_distinct_and_depend_on_the_secret(a in any::<u128>(), b in any::<u128>(), s in "[ -~]{16,40}") {
        let tracker = Arc::new(Tracker::default());
        let r = reporter(&tracker);
        let (ua, ub) = (UserId::from_uuid(uuid::Uuid::from_u128(a)), UserId::from_uuid(uuid::Uuid::from_u128(b)));
        prop_assert_eq!(r.client_key(&ua), r.client_key(&ua));
        prop_assert_eq!(a == b, r.client_key(&ua) == r.client_key(&ub));
        let other = ViewReporter::new(tracker, Arc::new(known()), &s);
        prop_assume!(s != SECRET);
        prop_assert!(r.client_key(&ua) != other.client_key(&ua));
        let shown = format!("{:?}", r.client_key(&ua));
        prop_assert!(!shown.contains(r.client_key(&ua).as_str()));
    }
}

/// Past the cap new looks are dropped, not queued, and are taken again once
/// there is room.
#[test]
fn the_queue_stops_at_its_cap_and_takes_the_dropped_looks_later() {
    run(async {
        let tracker = Arc::new(Tracker::default());
        let r = reporter(&tracker);
        let users: Vec<UserId> = (0..MOST_PENDING + 5).map(|_| UserId::new()).collect();
        let key = ("Standard".to_string(), "known1".to_string());
        for u in &users {
            r.viewed(u, &key, &id_of(1));
        }
        r.flush().await;
        assert_eq!(
            unique_pairs(&tracker.accepted_views.lock().unwrap()).0,
            MOST_PENDING
        );
        for u in &users[MOST_PENDING..] {
            r.viewed(u, &key, &id_of(1));
        }
        r.flush().await;
        assert_eq!(
            unique_pairs(&tracker.accepted_views.lock().unwrap()).0,
            MOST_PENDING + 5
        );
    });
}

/// A "slow down" that arrives while the queue is nearly full must not cost
/// the looks that came in meanwhile their day's report.
#[test]
#[ignore = "finding: a rate-limited flush truncates the newest queued views but keeps their day marks"]
fn looks_made_during_a_rate_limited_flush_are_not_lost() {
    run(async {
        let tracker = Arc::new(Tracker::default());
        let r = Arc::new(reporter(&tracker));
        let key = ("Standard".to_string(), "known1".to_string());
        for _ in 0..MOST_PENDING {
            r.viewed(&UserId::new(), &key, &id_of(1));
        }
        let late: Vec<UserId> = (0..10).map(|_| UserId::new()).collect();
        let hook = {
            let (r, late, key) = (r.clone(), late.clone(), key.clone());
            move || late.iter().for_each(|u| r.viewed(u, &key, &id_of(1)))
        };
        *tracker.during_first.lock().unwrap() = Some(Box::new(hook));
        tracker
            .script
            .lock()
            .unwrap()
            .push(Err(TrackerError::RateLimited {
                retry_after_secs: 0,
            }));
        r.flush().await;
        for _ in 0..50 {
            r.flush().await;
        }
        let delivered: HashSet<String> = tracker
            .accepted_views
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .map(|v| v.client.as_str().to_string())
            .collect();
        for u in &late {
            assert!(
                delivered.contains(r.client_key(u).as_str()),
                "a look made during the flush was never reported"
            );
        }
    });
}

/// A new day forgets the day's marks: the same look is reported again.
#[test]
fn a_look_is_reported_again_the_next_day_and_not_twice_in_one() {
    run(async {
        let tracker = Arc::new(Tracker::default());
        let r = reporter(&tracker);
        let user = UserId::new();
        let key = ("Standard".to_string(), "known1".to_string());
        let reported = || unique_pairs(&tracker.accepted_views.lock().unwrap()).0;
        r.viewed(&user, &key, &id_of(1));
        r.flush().await;
        r.viewed(&user, &key, &id_of(1));
        r.flush().await;
        assert_eq!(reported(), 1, "twice in one day");
        // The day counter is the only clock the reporter keeps: move it back.
        r.queue().day -= 1;
        r.viewed(&user, &key, &id_of(1));
        r.flush().await;
        assert_eq!(reported(), 2, "not again the next day");
    });
}
