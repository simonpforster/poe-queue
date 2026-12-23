//! What trade link and gem prices share when they come from
//! poe-trade-tracker (ADR 0018): registering searches one at a time, keeping
//! their ids (never prices), reading the latest prices into memory, and saying
//! whether a price is usable. Nothing falls back to another source.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::time::{Duration, Timestamp, now};
use tracing::{info, warn};

use crate::port::outbound::RepoError;
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::tracked_search_repo::{SearchKey, SearchKind, TrackedSearchRepository};
use crate::port::outbound::tracker::{
    PriceTracker, PriceUnit, TrackedPrice, TrackedState, TrackerError, TrackerId, TrackerQuery,
};

/// How long a search the tracker refused is left alone.
const REJECTED_FOR: Duration = Duration::hours(1);
/// How long before a dormant search is registered again, which wakes it.
const WAKE_EVERY: Duration = Duration::hours(24);
/// The tracker's slowest tier is a day; a price older than two is not shown.
const MAX_PRICE_AGE: Duration = Duration::hours(48);

/// What the tracker last said about a search.
#[derive(Debug, Clone)]
struct Seen {
    state: TrackedState,
    latest: Option<TrackedPrice>,
    /// When the tracker last answered about it.
    confirmed_at: Timestamp,
    /// When it was last registered.
    registered_at: Timestamp,
}

impl Seen {
    fn same_as(&self, other: &Seen) -> bool {
        self.state == other.state && self.latest == other.latest
    }
}

#[derive(Default)]
struct Memory {
    /// Whether the stored ids have been read.
    loaded: bool,
    ids: HashMap<SearchKey, TrackerId>,
    prices: HashMap<TrackerId, Seen>,
    /// When each stored search was registered, as read from storage.
    registered: HashMap<TrackerId, Timestamp>,
    /// Searches the tracker refused, and when; they are not offered again at once.
    rejected: HashMap<SearchKey, Timestamp>,
    /// Whether the tracker's last answer was an outage.
    down: bool,
    /// How many prices were fresh at the last pass.
    fresh_seen: usize,
}

impl Memory {
    fn seen(&self, key: &SearchKey) -> Option<&Seen> {
        self.ids.get(key).and_then(|id| self.prices.get(id))
    }

    fn rejected(&self, key: &SearchKey, at: Timestamp) -> bool {
        self.rejected
            .get(key)
            .is_some_and(|since| at - *since < REJECTED_FOR)
    }
}

/// What the tracker says about a search right now.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Standing {
    /// The tracker refused it.
    Refused,
    /// Never answered about it, and the tracker is out.
    TrackerDown,
    /// Registered or about to be, without a snapshot yet.
    Pending,
    Dormant,
    Ended,
    /// The tracker hasn't answered about it lately.
    Silent,
    OtherCurrency,
    /// The newest snapshot is days old.
    TooOld,
    /// A snapshot that can be shown.
    Latest(TrackedPrice),
}

/// Whether an error says the tracker as a whole isn't taking requests, so
/// trying the next search would only wait for the same answer.
fn tracker_is_out(e: &TrackerError) -> bool {
    !matches!(e, TrackerError::Rejected(_) | TrackerError::NotFound)
}

/// One kind of search (links, or gems) registered with the tracker.
pub(crate) struct Tracked {
    kind: SearchKind,
    tracker: Arc<dyn PriceTracker>,
    searches: Arc<dyn TrackedSearchRepository>,
    events: Arc<dyn EventPublisher>,
    /// Most registrations in one pass; the rest wait for the next.
    register_limit: usize,
    /// How long a price read from the tracker is shown without a new answer.
    fresh_for: Duration,
    memory: Mutex<Memory>,
    pass: tokio::sync::Mutex<()>,
}

impl Tracked {
    pub(crate) fn new(
        kind: SearchKind,
        tracker: Arc<dyn PriceTracker>,
        searches: Arc<dyn TrackedSearchRepository>,
        events: Arc<dyn EventPublisher>,
        register_limit: usize,
        fresh_for: Duration,
    ) -> Self {
        Self {
            kind,
            tracker,
            searches,
            events,
            register_limit,
            fresh_for,
            memory: Mutex::new(Memory::default()),
            pass: tokio::sync::Mutex::new(()),
        }
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) async fn ensure_loaded(&self) -> Result<(), RepoError> {
        if self.memory().loaded {
            return Ok(());
        }
        let stored = self.searches.all(self.kind).await?;
        let mut memory = self.memory();
        if !memory.loaded {
            for (key, id, at) in stored {
                memory.registered.insert(id.clone(), at);
                memory.ids.insert(key, id);
            }
            memory.loaded = true;
        }
        Ok(())
    }

    /// Whether the tracker has been asked about `key`, or refused it lately.
    pub(crate) fn is_known(&self, key: &SearchKey) -> bool {
        let memory = self.memory();
        memory.ids.contains_key(key) || memory.rejected(key, now())
    }

    /// Register a search the tracker hasn't been asked about yet, or hasn't
    /// answered about lately. With `wait` false it gives up when a pass is
    /// busy. Whether it registered.
    pub(crate) async fn register_new(
        &self,
        key: &SearchKey,
        query: &TrackerQuery,
        wait: bool,
    ) -> bool {
        // Not while a pass registers or forgets the same searches.
        let _pass = if wait {
            self.pass.lock().await
        } else {
            let Ok(pass) = self.pass.try_lock() else {
                return false;
            };
            pass
        };
        if self.ensure_loaded().await.is_err() {
            return false;
        }
        // One the tracker hasn't answered about lately is asked again.
        if self.is_known(key) && self.standing(key) != Standing::Silent {
            return false;
        }
        match self.register(key, query).await {
            Ok(changed) => {
                if changed {
                    self.events.publish(DomainEvent::PricesRefreshed);
                }
                true
            }
            Err(e) => {
                self.note_failure(key, &e);
                false
            }
        }
    }

    fn note_failure(&self, key: &SearchKey, e: &TrackerError) {
        warn!(kind = self.kind.as_str(), subject = %key.1, error = %e, "tracker did not take the search");
        let mut memory = self.memory();
        if tracker_is_out(e) {
            memory.down = true;
        } else {
            memory.rejected.insert(key.clone(), now());
        }
    }

    /// Register a search with the tracker and keep what it answers. Whether
    /// the picture changed.
    async fn register(&self, key: &SearchKey, query: &TrackerQuery) -> Result<bool, TrackerError> {
        let found = self.tracker.register(query, None).await?;
        self.memory().down = false;
        let at = now();
        if let Err(e) = self.searches.save(self.kind, key, &found.id, at).await {
            warn!(kind = self.kind.as_str(), subject = %key.1, error = %e, "tracker search id not stored");
        }
        let seen = Seen {
            state: found.state,
            latest: found.latest,
            confirmed_at: at,
            registered_at: at,
        };
        let mut memory = self.memory();
        memory.ids.insert(key.clone(), found.id.clone());
        memory.rejected.remove(key);
        let changed = memory
            .prices
            .get(&found.id)
            .is_none_or(|old| !old.same_as(&seen));
        memory.prices.insert(found.id, seen);
        Ok(changed)
    }

    /// Read the latest price of `ids` into memory; whether anything changed.
    async fn sync(&self, ids: Vec<TrackerId>) -> Result<bool, TrackerError> {
        let latest = self.tracker.latest_many(&ids, PriceUnit::Base).await?;
        self.memory().down = false;
        let at = now();
        let mut changed = false;
        let lost: Vec<SearchKey>;
        {
            let mut memory = self.memory();
            for item in latest.items {
                let registered_at = memory
                    .prices
                    .get(&item.id)
                    .map(|s| s.registered_at)
                    .or_else(|| memory.registered.get(&item.id).copied())
                    .unwrap_or(at);
                let seen = Seen {
                    state: item.state,
                    latest: item.latest,
                    confirmed_at: at,
                    registered_at,
                };
                changed |= memory.prices.get(&item.id).is_none_or(|old| {
                    !old.same_as(&seen) || at - old.confirmed_at >= self.fresh_for
                });
                memory.prices.insert(item.id, seen);
            }
            let gone: HashSet<&TrackerId> = latest.not_found.iter().collect();
            lost = memory
                .ids
                .iter()
                .filter(|(_, id)| gone.contains(id))
                .map(|(k, _)| k.clone())
                .collect();
            memory.ids.retain(|_, id| !gone.contains(id));
            for id in &latest.not_found {
                memory.prices.remove(id);
            }
        }
        if !lost.is_empty() {
            info!(
                kind = self.kind.as_str(),
                count = lost.len(),
                "the tracker lost searches; they are registered again"
            );
            if let Err(e) = self.searches.forget(self.kind, &lost).await {
                warn!(error = %e, "forgotten tracker searches not removed");
            }
        }
        Ok(changed)
    }

    /// Forget the searches nothing open wants any more (a bought or removed
    /// entry), and the refusals that have run out.
    async fn prune(&self, wanted: &HashSet<SearchKey>) {
        let dropped: Vec<SearchKey> = {
            let mut memory = self.memory();
            let at = now();
            memory
                .rejected
                .retain(|k, since| wanted.contains(k) && at - *since < REJECTED_FOR);
            let gone: Vec<(SearchKey, TrackerId)> = memory
                .ids
                .iter()
                .filter(|(k, _)| !wanted.contains(*k))
                .map(|(k, id)| (k.clone(), id.clone()))
                .collect();
            for (k, id) in &gone {
                memory.ids.remove(k);
                // Another subject may stand for the same search.
                if !memory.ids.values().any(|other| other == id) {
                    memory.prices.remove(id);
                    memory.registered.remove(id);
                }
            }
            gone.into_iter().map(|(k, _)| k).collect()
        };
        if !dropped.is_empty()
            && let Err(e) = self.searches.forget(self.kind, &dropped).await
        {
            warn!(error = %e, "searches nothing wants any more not forgotten");
        }
    }

    /// What the tracker says about `key`: its price while it is usable (the
    /// search awake, the snapshot recent, in exalted, and the tracker heard
    /// from lately), else why there is none.
    pub(crate) fn standing(&self, key: &SearchKey) -> Standing {
        let memory = self.memory();
        let at = now();
        match memory.seen(key) {
            None if memory.rejected(key, at) => Standing::Refused,
            None if memory.down => Standing::TrackerDown,
            None | Some(Seen { latest: None, .. }) => Standing::Pending,
            Some(seen) if seen.state == TrackedState::Dormant => Standing::Dormant,
            Some(seen) if seen.state == TrackedState::Ended => Standing::Ended,
            Some(seen) if at - seen.confirmed_at >= self.fresh_for => Standing::Silent,
            Some(Seen {
                latest: Some(latest),
                ..
            }) if latest.currency != "exalted" => Standing::OtherCurrency,
            Some(Seen {
                latest: Some(latest),
                ..
            }) if at - latest.taken_at >= MAX_PRICE_AGE => Standing::TooOld,
            Some(Seen {
                latest: Some(latest),
                ..
            }) => Standing::Latest(latest.clone()),
        }
    }

    /// One pass over what is wanted, in order of need: read the latest price
    /// of every known search, then register the new ones (and wake dormant
    /// ones), each in turn, within a fraction of the freshness window so the
    /// reads aren't starved. Returns how many were registered.
    pub(crate) async fn pass(
        &self,
        wanted: Vec<(SearchKey, Option<TrackerQuery>)>,
    ) -> Result<usize, RepoError> {
        // The startup pass and a slow one can meet.
        let _pass = self.pass.lock().await;
        self.ensure_loaded().await?;
        let keys: HashSet<SearchKey> = wanted.iter().map(|(k, _)| k.clone()).collect();
        self.prune(&keys).await;
        let down_before = self.memory().down;
        let mut changed = false;
        let ids: Vec<TrackerId> = {
            let memory = self.memory();
            let mut ids: Vec<TrackerId> = wanted
                .iter()
                .filter_map(|(k, _)| memory.ids.get(k).cloned())
                .collect();
            ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
            ids.dedup();
            ids
        };
        if !ids.is_empty() {
            match self.sync(ids).await {
                Ok(c) => changed |= c,
                Err(e) => {
                    if tracker_is_out(&e) {
                        self.memory().down = true;
                    }
                    warn!(error = %e, "tracker prices not read");
                }
            }
        }
        let due: Vec<(&SearchKey, &TrackerQuery)> = {
            let memory = self.memory();
            let at = now();
            let mut seen = HashSet::new();
            wanted
                .iter()
                .filter_map(|(k, q)| Some((k, q.as_ref()?)))
                .filter(|(k, _)| seen.insert((*k).clone()))
                .filter(|(k, _)| match memory.seen(k) {
                    Some(s) => {
                        s.state == TrackedState::Dormant
                            && at - s.registered_at >= WAKE_EVERY
                            && !memory.rejected(k, at)
                    }
                    None => !memory.ids.contains_key(k) && !memory.rejected(k, at),
                })
                .take(self.register_limit)
                .collect()
        };
        let started = Instant::now();
        let budget = self.fresh_for.unsigned_abs() / 3;
        let mut registered = 0;
        for (key, query) in due {
            if started.elapsed() >= budget {
                break;
            }
            match self.register(key, query).await {
                Ok(c) => {
                    changed |= c;
                    registered += 1;
                }
                Err(e) => {
                    self.note_failure(key, &e);
                    if tracker_is_out(&e) {
                        break;
                    }
                }
            }
        }
        // Boards work a price's age out when they render, so a pass says when
        // prices went stale or came back, or the tracker went or came back.
        {
            let mut memory = self.memory();
            let at = now();
            let fresh = memory
                .prices
                .values()
                .filter(|s| at - s.confirmed_at < self.fresh_for)
                .count();
            changed |= fresh != memory.fresh_seen || down_before != memory.down;
            memory.fresh_seen = fresh;
        }
        if changed {
            self.events.publish(DomainEvent::PricesRefreshed);
        }
        Ok(registered)
    }

    /// As if the tracker was last heard from `by` ago.
    #[cfg(test)]
    pub(crate) fn age(&self, by: Duration) {
        for seen in self.memory().prices.values_mut() {
            seen.confirmed_at -= by;
            seen.registered_at -= by;
        }
    }
}
