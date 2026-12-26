//! What trade link and gem prices share when they come from
//! poe-trade-tracker (ADR 0018): registering searches one at a time, keeping
//! their ids (never prices), reading the latest prices into memory, and saying
//! whether a price is usable. Nothing falls back to another source.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::time::{Duration, Timestamp, now};
use tracing::{info, warn};

use crate::port::outbound::RepoError;
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::tracked_search_repo::{SearchKey, SearchKind, TrackedSearchRepository};
use crate::port::outbound::tracker::{
    BatchOutcome, PriceTracker, PriceUnit, TrackedPrice, TrackedState, TrackerError, TrackerId,
    TrackerQuery,
};

/// How long a search the tracker refused is left alone.
const REJECTED_FOR: Duration = Duration::hours(1);
/// How long before a dormant search is registered again, which wakes it.
const WAKE_EVERY: Duration = Duration::hours(24);
/// The tracker's slowest tier is a day; a price older than two is not shown.
const MAX_PRICE_AGE: Duration = Duration::hours(48);

/// Registrations a visitor's page lookups may start in an hour, for all gems.
const PANEL_REGISTRATIONS_PER_HOUR: usize = 20;
/// The longest a tracker's "slow down" is obeyed.
const LONGEST_BACKOFF_SECS: u64 = 3600;
/// The most searches the tracker takes in one batch registration.
const BATCH_SIZE: usize = 200;

/// How a kind of search is paced: how many it registers in a pass, how long
/// a price is shown without a new answer, and the gate every registration
/// passes.
#[derive(Clone)]
pub struct Pacing {
    /// Most registrations in one pass; the rest wait for the next.
    pub register_limit: usize,
    pub fresh_for: Duration,
    pub gate: Arc<RegistrationGate>,
}

/// What every registration with the tracker goes through, for links and gems
/// alike: the tracker wants them strictly one at a time, and slowed down when
/// it says so.
#[derive(Default)]
pub struct RegistrationGate {
    one_at_a_time: tokio::sync::Mutex<()>,
    back_off_until: Mutex<Option<Instant>>,
    panel: Mutex<VecDeque<Instant>>,
}

impl RegistrationGate {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// How many seconds the tracker asked us to wait, if it still does.
    fn backing_off(&self) -> Option<u64> {
        let until = (*self
            .back_off_until
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner))?;
        let left = until.checked_duration_since(Instant::now())?;
        Some(left.as_secs().max(1))
    }

    fn back_off(&self, secs: u64) {
        let wait = std::time::Duration::from_secs(secs.clamp(1, LONGEST_BACKOFF_SECS));
        *self
            .back_off_until
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now() + wait);
    }

    /// Whether a page lookup may start another registration this hour.
    pub(crate) fn take_panel_slot(&self) -> bool {
        let mut used = self
            .panel
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let hour = std::time::Duration::from_secs(3600);
        while used.front().is_some_and(|t| t.elapsed() >= hour) {
            used.pop_front();
        }
        if used.len() >= PANEL_REGISTRATIONS_PER_HOUR {
            return false;
        }
        used.push_back(Instant::now());
        true
    }
}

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
    /// Counts registrations, so a pass can tell which ones are newer than
    /// the list of what is wanted that it works from.
    epoch: u64,
    born: HashMap<SearchKey, u64>,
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
    /// The tracker's state for it isn't one this client knows.
    Unrecognised,
    /// A snapshot that can be shown.
    Latest(Box<TrackedPrice>),
}

/// Whether an error says the tracker as a whole isn't taking requests, so
/// trying the next search would only wait for the same answer.
fn tracker_is_out(e: &TrackerError) -> bool {
    !matches!(
        e,
        TrackerError::Rejected(_) | TrackerError::NotFound | TrackerError::RateLimited { .. }
    )
}

/// Whether to stop registering for now: the tracker is out or says slow down.
fn stops_registering(e: &TrackerError) -> bool {
    tracker_is_out(e) || matches!(e, TrackerError::RateLimited { .. })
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
    gate: Arc<RegistrationGate>,
    memory: Mutex<Memory>,
    pass: tokio::sync::Mutex<()>,
}

impl Tracked {
    pub(crate) fn new(
        kind: SearchKind,
        tracker: Arc<dyn PriceTracker>,
        searches: Arc<dyn TrackedSearchRepository>,
        events: Arc<dyn EventPublisher>,
        pacing: Pacing,
    ) -> Self {
        Self {
            kind,
            tracker,
            searches,
            events,
            register_limit: pacing.register_limit,
            fresh_for: pacing.fresh_for,
            gate: pacing.gate,
            memory: Mutex::new(Memory::default()),
            pass: tokio::sync::Mutex::new(()),
        }
    }

    fn memory(&self) -> MutexGuard<'_, Memory> {
        self.memory
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn announce(&self) {
        self.events.publish(DomainEvent::PricesRefreshed);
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

    fn wants_registration(&self, key: &SearchKey, retry_silent: bool) -> bool {
        !self.is_known(key) || (retry_silent && self.standing(key) == Standing::Silent)
    }

    /// Register a search the tracker hasn't been asked about yet. With
    /// `retry_silent` one it hasn't answered about lately is asked again too.
    /// It waits its turn behind every other registration. Whether it
    /// registered.
    pub(crate) async fn register_new(
        &self,
        key: &SearchKey,
        query: &TrackerQuery,
        retry_silent: bool,
    ) -> bool {
        if self.ensure_loaded().await.is_err() || !self.wants_registration(key, retry_silent) {
            return false;
        }
        self.register_in_turn(key, query, retry_silent, false).await
    }

    /// As `register_new` for a page lookup, which anyone can start: only a
    /// few an hour, and never one already asked about, silent or not.
    pub(crate) async fn register_for_page(&self, key: &SearchKey, query: &TrackerQuery) -> bool {
        if self.ensure_loaded().await.is_err() || !self.wants_registration(key, false) {
            return false;
        }
        self.register_in_turn(key, query, false, true).await
    }

    async fn register_in_turn(
        &self,
        key: &SearchKey,
        query: &TrackerQuery,
        retry_silent: bool,
        by_page: bool,
    ) -> bool {
        let _turn = self.gate.one_at_a_time.lock().await;
        // Another registration may have taken it while this one waited.
        if !self.wants_registration(key, retry_silent) {
            return false;
        }
        // Only a registration that goes ahead spends one of a page's few.
        if by_page && (self.gate.backing_off().is_some() || !self.gate.take_panel_slot()) {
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
        } else if !matches!(e, TrackerError::RateLimited { .. }) {
            memory.rejected.insert(key.clone(), now());
        }
    }

    /// Register a search with the tracker and keep what it answers. Whether
    /// the picture changed.
    async fn register(&self, key: &SearchKey, query: &TrackerQuery) -> Result<bool, TrackerError> {
        if let Some(retry_after_secs) = self.gate.backing_off() {
            return Err(TrackerError::RateLimited { retry_after_secs });
        }
        let found = match self.tracker.register(query, None).await {
            Ok(found) => found,
            Err(e) => {
                if let TrackerError::RateLimited { retry_after_secs } = e {
                    self.gate.back_off(retry_after_secs);
                }
                return Err(e);
            }
        };
        Ok(self.keep(key, found.id, found.state, found.latest).await)
    }

    /// Remember what the tracker said when it took a search. Whether the
    /// picture changed.
    async fn keep(
        &self,
        key: &SearchKey,
        id: TrackerId,
        state: TrackedState,
        latest: Option<TrackedPrice>,
    ) -> bool {
        self.memory().down = false;
        let at = now();
        if let Err(e) = self.searches.save(self.kind, key, &id, at).await {
            warn!(kind = self.kind.as_str(), subject = %key.1, error = %e, "tracker search id not stored");
        }
        let seen = Seen {
            state,
            latest,
            confirmed_at: at,
            registered_at: at,
        };
        let mut memory = self.memory();
        memory.ids.insert(key.clone(), id.clone());
        memory.rejected.remove(key);
        memory.epoch += 1;
        let born = memory.epoch;
        memory.born.insert(key.clone(), born);
        let changed = memory.prices.get(&id).is_none_or(|old| !old.same_as(&seen));
        memory.prices.insert(id, seen);
        changed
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
            let asked: HashSet<&TrackerId> = ids.iter().collect();
            for item in latest.items.into_iter().filter(|i| asked.contains(&i.id)) {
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
            for k in &lost {
                memory.born.remove(k);
            }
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
    async fn prune(&self, wanted: &HashSet<SearchKey>, mark: u64) {
        let dropped: Vec<SearchKey> = {
            let mut memory = self.memory();
            let at = now();
            memory
                .rejected
                .retain(|k, since| wanted.contains(k) && at - *since < REJECTED_FOR);
            // A search registered since `mark` can't be in what is wanted yet.
            let gone: Vec<(SearchKey, TrackerId)> = memory
                .ids
                .iter()
                .filter(|(k, _)| {
                    !wanted.contains(*k) && memory.born.get(*k).is_none_or(|b| *b <= mark)
                })
                .map(|(k, id)| (k.clone(), id.clone()))
                .collect();
            for (k, id) in &gone {
                memory.ids.remove(k);
                memory.born.remove(k);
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
            Some(seen) if seen.state == TrackedState::Dormant => Standing::Dormant,
            Some(seen) if seen.state == TrackedState::Ended => Standing::Ended,
            Some(seen) if at - seen.confirmed_at >= self.fresh_for => Standing::Silent,
            Some(seen) if seen.state == TrackedState::Unknown => Standing::Unrecognised,
            None | Some(Seen { latest: None, .. }) => Standing::Pending,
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
            }) => Standing::Latest(Box::new(latest.clone())),
        }
    }

    /// Where registrations stand now: take it before working out what is
    /// wanted, and a search registered meanwhile isn't forgotten as unwanted.
    pub(crate) fn mark(&self) -> u64 {
        self.memory().epoch
    }

    /// The reading half of a pass: forget what nothing wants, then read the
    /// latest price of every known search wanted, and tell boards what
    /// changed. Done for every kind before any registering, so a backlog of
    /// registrations can't push a read toward the freshness window.
    pub(crate) async fn read_pass(
        &self,
        mark: u64,
        wanted: &[(SearchKey, Option<TrackerQuery>)],
    ) -> Result<(), RepoError> {
        // The startup pass and a slow one can meet.
        let _pass = self.pass.lock().await;
        self.ensure_loaded().await?;
        let keys: HashSet<SearchKey> = wanted.iter().map(|(k, _)| k.clone()).collect();
        self.prune(&keys, mark).await;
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
        Ok(())
    }

    fn due(&self, key: &SearchKey) -> bool {
        let memory = self.memory();
        let at = now();
        match memory.seen(key) {
            Some(s) => {
                s.state == TrackedState::Dormant
                    && at - s.registered_at >= WAKE_EVERY
                    && !memory.rejected(key, at)
            }
            None => !memory.ids.contains_key(key) && !memory.rejected(key, at),
        }
    }

    /// The registering half of a pass: the searches wanted that the tracker
    /// hasn't been asked about (and dormant ones, which it wakes), each in
    /// turn behind the other kinds' registrations, within a fraction of the
    /// freshness window. Returns how many were registered.
    pub(crate) async fn register_pass(
        &self,
        wanted: &[(SearchKey, Option<TrackerQuery>)],
    ) -> Result<usize, RepoError> {
        let _pass = self.pass.lock().await;
        self.ensure_loaded().await?;
        let due: Vec<(&SearchKey, &TrackerQuery)> = {
            let mut seen = HashSet::new();
            wanted
                .iter()
                .filter_map(|(k, q)| Some((k, q.as_ref()?)))
                .filter(|(k, _)| seen.insert((*k).clone()))
                .filter(|(k, _)| self.due(k))
                .take(self.register_limit)
                .collect()
        };
        let started = Instant::now();
        let budget = self.fresh_for.unsigned_abs() / 3;
        let mut registered = 0;
        let down_before = self.memory().down;
        let mut changed = false;
        // A dormant search is woken by a registration of its own; a batch
        // wakes nothing, and takes no snapshot, which a new search gets later.
        let (wake, new): (Vec<_>, Vec<_>) = due
            .into_iter()
            .partition(|(k, _)| self.memory().seen(k).is_some());
        let mut singles = wake;
        let mut batching = true;
        let mut stopped = false;
        for chunk in new.chunks(BATCH_SIZE) {
            if started.elapsed() >= budget || stopped {
                break;
            }
            if !batching {
                singles.extend_from_slice(chunk);
                continue;
            }
            let _turn = self.gate.one_at_a_time.lock().await;
            // A page may have registered some while this waited.
            let chunk: Vec<_> = chunk.iter().filter(|(k, _)| self.due(k)).collect();
            if chunk.is_empty() {
                continue;
            }
            if let Some(retry_after_secs) = self.gate.backing_off() {
                warn!(retry_after_secs, "tracker asked for time: not registering");
                stopped = true;
                continue;
            }
            let queries: Vec<TrackerQuery> = chunk.iter().map(|(_, q)| (*q).clone()).collect();
            match self.tracker.register_batch(&queries).await {
                Ok(outcomes) => {
                    for ((key, _), outcome) in chunk.iter().zip(outcomes) {
                        match outcome {
                            BatchOutcome::Taken { id, state } => {
                                changed |= self.keep(key, id, state, None).await;
                                registered += 1;
                            }
                            BatchOutcome::Invalid(why) => {
                                self.note_failure(key, &TrackerError::Rejected(why));
                            }
                            BatchOutcome::Unknown => {}
                        }
                    }
                }
                Err(TrackerError::Unsupported) => {
                    batching = false;
                    singles.extend(chunk.iter().map(|&&(k, q)| (k, q)));
                }
                Err(e) => {
                    if let TrackerError::RateLimited { retry_after_secs } = e {
                        self.gate.back_off(retry_after_secs);
                    }
                    // Every search of a chunk the tracker won't take is marked, so
                    // one bad chunk can't take a pass per search.
                    for (key, _) in &chunk {
                        self.note_failure(key, &e);
                    }
                    stopped = stops_registering(&e);
                }
            }
        }
        for (key, query) in singles {
            if started.elapsed() >= budget || stopped {
                break;
            }
            let _turn = self.gate.one_at_a_time.lock().await;
            if !self.due(key) {
                continue;
            }
            match self.register(key, query).await {
                Ok(c) => {
                    changed |= c;
                    registered += 1;
                }
                Err(e) => {
                    self.note_failure(key, &e);
                    if stops_registering(&e) {
                        break;
                    }
                }
            }
        }
        if changed || down_before != self.memory().down {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::outbound::events::RecordedEvents;
    use crate::port::outbound::tracker::TrackedSearch;
    use crate::testing::{FakeTracker, MemTrackedSearches};
    use async_trait::async_trait;

    fn pacing(gate: &Arc<RegistrationGate>) -> Pacing {
        Pacing {
            register_limit: 10,
            fresh_for: Duration::minutes(15),
            gate: gate.clone(),
        }
    }

    #[tokio::test]
    async fn links_and_gems_register_one_at_a_time_between_them() {
        let tracker = Arc::new(FakeTracker::default());
        *tracker.register_delay.lock().unwrap() = Some(std::time::Duration::from_millis(30));
        let gate = RegistrationGate::new();
        let kinds = [SearchKind::Link, SearchKind::Gem].map(|kind| {
            Arc::new(Tracked::new(
                kind,
                tracker.clone(),
                Arc::new(MemTrackedSearches::default()),
                Arc::new(RecordedEvents::default()),
                pacing(&gate),
            ))
        });
        let mut jobs = Vec::new();
        for (n, tracked) in kinds.iter().cycle().take(6).enumerate() {
            let link = format!("link {n}");
            tracker.registers.lock().unwrap().insert(
                link.clone(),
                Ok(TrackedSearch {
                    id: TrackerId::parse(&format!("{n:032x}")).unwrap(),
                    state: TrackedState::Pending,
                    latest: None,
                    next_refresh_at: None,
                }),
            );
            let one = tracked.clone();
            jobs.push(tokio::spawn(async move {
                one.register_new(
                    &("Standard".to_string(), link.clone()),
                    &TrackerQuery::Link(link),
                    true,
                )
                .await
            }));
        }
        for job in jobs {
            assert!(job.await.unwrap());
        }
        assert_eq!(
            tracker
                .most_registering
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
    }

    #[tokio::test]
    async fn page_lookups_may_register_only_a_few_an_hour() {
        let gate = RegistrationGate::new();
        let taken = (0..30).filter(|_| gate.take_panel_slot()).count();
        assert_eq!(taken, PANEL_REGISTRATIONS_PER_HOUR);
    }

    #[tokio::test]
    async fn a_back_off_does_not_burn_a_pages_registrations() {
        let tracker = Arc::new(FakeTracker::default());
        let gate = RegistrationGate::new();
        let search = Tracked::new(
            SearchKind::Gem,
            tracker.clone(),
            Arc::new(MemTrackedSearches::default()),
            Arc::new(RecordedEvents::default()),
            pacing(&gate),
        );
        tracker.registers.lock().unwrap().insert(
            "q0".into(),
            Err(TrackerError::RateLimited {
                retry_after_secs: 600,
            }),
        );
        for n in 0..30 {
            let q = format!("q{n}");
            search
                .register_for_page(&("Standard".to_string(), q.clone()), &TrackerQuery::Link(q))
                .await;
        }
        assert_eq!(tracker.register_calls.lock().unwrap().len(), 1);
        let left = (0..30).filter(|_| gate.take_panel_slot()).count();
        assert_eq!(left, PANEL_REGISTRATIONS_PER_HOUR - 1);
    }

    const ID_A: &str = "1e78fd4b61b6b51320a9c4d1aa774b54";
    const ID_B: &str = "512cd477ca5774eef3ddcbcafa922aef";

    fn search(id: &str, latest: Option<TrackedPrice>) -> TrackedSearch {
        TrackedSearch {
            id: TrackerId::parse(id).unwrap(),
            state: TrackedState::Active,
            latest,
            next_refresh_at: None,
        }
    }

    fn price() -> TrackedPrice {
        TrackedPrice {
            taken_at: now(),
            outcome: crate::port::outbound::tracker::TrackedOutcome::Priced,
            median: Some(4.5),
            cheapest: Some(4.5),
            total: 3,
            currency: "exalted".into(),
            cheapest_item: None,
        }
    }

    fn key(s: &str) -> SearchKey {
        ("Standard".to_string(), s.to_string())
    }

    struct Rig {
        tracked: Tracked,
        tracker: Arc<FakeTracker>,
        events: Arc<RecordedEvents>,
    }

    fn rig_with(searches: Arc<dyn TrackedSearchRepository>, fresh_for: Duration) -> Rig {
        let tracker = Arc::new(FakeTracker::default());
        let events = Arc::new(RecordedEvents::default());
        let engine = Tracked::new(
            SearchKind::Link,
            tracker.clone(),
            searches,
            events.clone(),
            Pacing {
                register_limit: 1000,
                fresh_for,
                gate: RegistrationGate::new(),
            },
        );
        Rig {
            tracked: engine,
            tracker,
            events,
        }
    }

    fn rig() -> Rig {
        rig_with(
            Arc::new(MemTrackedSearches::default()),
            Duration::minutes(15),
        )
    }

    impl Rig {
        fn answers(&self, name: &str, answer: Result<TrackedSearch, TrackerError>) {
            self.tracker
                .registers
                .lock()
                .unwrap()
                .insert(name.to_string(), answer);
        }

        async fn register(&self, name: &str) -> bool {
            self.tracked
                .register_new(&key(name), &TrackerQuery::Link(name.into()), true)
                .await
        }

        fn calls(&self) -> usize {
            self.tracker.register_calls.lock().unwrap().len()
        }
    }

    #[test]
    fn the_tracker_being_out_or_asking_for_time_stops_registering_but_a_refusal_does_not() {
        let rate = TrackerError::RateLimited {
            retry_after_secs: 5,
        };
        let out = [
            TrackerError::Unavailable("x".into()),
            TrackerError::InvalidResponse("x".into()),
            TrackerError::Unsupported,
            TrackerError::Unauthorized,
        ];
        for e in &out {
            assert!(tracker_is_out(e), "{e:?}");
            assert!(stops_registering(e), "{e:?}");
        }
        assert!(!tracker_is_out(&rate));
        assert!(stops_registering(&rate));
        for e in [TrackerError::Rejected("x".into()), TrackerError::NotFound] {
            assert!(!tracker_is_out(&e), "{e:?}");
            assert!(!stops_registering(&e), "{e:?}");
        }
    }

    #[test]
    fn announcing_tells_boards_prices_changed() {
        let r = rig();
        r.tracked.announce();
        assert_eq!(r.events.take(), [DomainEvent::PricesRefreshed]);
    }

    struct BrokenStore;

    #[async_trait]
    impl TrackedSearchRepository for BrokenStore {
        async fn all(
            &self,
            _: SearchKind,
        ) -> Result<Vec<(SearchKey, TrackerId, Timestamp)>, RepoError> {
            Err(RepoError::Database("down".into()))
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

    #[tokio::test]
    async fn nothing_is_registered_while_the_stored_ids_cannot_be_read() {
        let r = rig_with(Arc::new(BrokenStore), Duration::minutes(15));
        r.answers("a", Ok(search(ID_A, None)));
        assert!(!r.register("a").await);
        assert!(
            !r.tracked
                .register_for_page(&key("a"), &TrackerQuery::Link("a".into()))
                .await
        );
        assert_eq!(r.calls(), 0);
    }

    #[tokio::test]
    async fn registering_again_with_the_same_answer_changes_nothing() {
        let r = rig();
        r.answers("a", Ok(search(ID_A, Some(price()))));
        assert!(r.register("a").await);
        assert_eq!(r.events.take(), [DomainEvent::PricesRefreshed]);
        r.tracked.age(Duration::hours(1));
        assert!(r.register("a").await);
        assert_eq!(r.calls(), 2);
        assert_eq!(r.events.take(), [], "the same answer is nothing new");
        let mut other = price();
        other.median = Some(5.0);
        r.answers("a", Ok(search(ID_A, Some(other))));
        r.tracked.age(Duration::hours(1));
        assert!(r.register("a").await);
        assert_eq!(r.events.take(), [DomainEvent::PricesRefreshed]);
    }

    #[tokio::test]
    async fn refusals_nothing_wants_are_forgotten_and_expired_ones_run_out() {
        let r = rig();
        r.answers("bad", Err(TrackerError::Rejected("no".into())));
        r.answers("old", Err(TrackerError::Rejected("no".into())));
        assert!(!r.register("bad").await);
        assert!(!r.register("old").await);
        r.tracked
            .memory()
            .rejected
            .insert(key("old"), now() - Duration::hours(2));
        assert!(r.tracked.is_known(&key("bad")));
        let wanted = [(key("bad"), None), (key("old"), None)];
        *r.tracker.latest.lock().unwrap() = None;
        r.tracked
            .read_pass(r.tracked.mark(), &wanted)
            .await
            .unwrap();
        assert!(r.tracked.is_known(&key("bad")), "wanted and recent");
        assert!(!r.tracked.is_known(&key("old")), "wanted but run out");
        r.tracked.read_pass(r.tracked.mark(), &[]).await.unwrap();
        assert!(!r.tracked.is_known(&key("bad")), "no longer wanted");
    }

    #[tokio::test]
    async fn a_price_shared_by_two_searches_is_kept_until_the_last_one_goes() {
        let r = rig();
        for name in ["a", "b"] {
            r.answers(name, Ok(search(ID_A, Some(price()))));
            r.register(name).await;
        }
        r.answers("c", Ok(search(ID_B, Some(price()))));
        r.register("c").await;
        let id_a = TrackerId::parse(ID_A).unwrap();
        let has_price = |r: &Rig| r.tracked.memory().prices.contains_key(&id_a);
        *r.tracker.latest.lock().unwrap() = None;
        let wanted = |names: &[&str]| -> Vec<_> { names.iter().map(|n| (key(n), None)).collect() };
        r.tracked
            .read_pass(r.tracked.mark(), &wanted(&["b", "c"]))
            .await
            .unwrap();
        assert!(has_price(&r), "b still stands for it");
        r.tracked
            .read_pass(r.tracked.mark(), &wanted(&["c"]))
            .await
            .unwrap();
        assert!(!has_price(&r), "nothing stands for it now");
        assert!(
            r.tracked
                .memory()
                .prices
                .contains_key(&TrackerId::parse(ID_B).unwrap())
        );
    }

    #[tokio::test]
    async fn dropping_a_stale_price_is_not_news_but_prices_going_stale_is() {
        let r = rig();
        for (name, id) in [("a", ID_A), ("b", ID_B)] {
            r.answers(name, Ok(search(id, Some(price()))));
            r.register(name).await;
        }
        *r.tracker.latest.lock().unwrap() = None;
        let both = [(key("a"), None), (key("b"), None)];
        r.tracked.read_pass(r.tracked.mark(), &both).await.unwrap();
        r.tracked
            .memory()
            .prices
            .get_mut(&TrackerId::parse(ID_B).unwrap())
            .unwrap()
            .confirmed_at -= Duration::hours(1);
        r.events.take();
        r.tracked.read_pass(r.tracked.mark(), &both).await.unwrap();
        assert_eq!(
            r.events.take(),
            [DomainEvent::PricesRefreshed],
            "b went stale"
        );
        r.tracked
            .read_pass(r.tracked.mark(), &[(key("a"), None)])
            .await
            .unwrap();
        assert_eq!(
            r.events.take(),
            [],
            "the stale price leaving changes nothing shown"
        );
    }

    #[tokio::test]
    async fn registrations_stop_at_a_third_of_the_freshness_window() {
        let r = rig_with(
            Arc::new(MemTrackedSearches::default()),
            Duration::milliseconds(600),
        );
        r.tracker
            .no_batch
            .store(true, std::sync::atomic::Ordering::SeqCst);
        *r.tracker.register_delay.lock().unwrap() = Some(std::time::Duration::from_millis(250));
        let mut wanted = Vec::new();
        for name in ["a", "b", "c"] {
            r.answers(name, Ok(search(ID_A, None)));
            wanted.push((key(name), Some(TrackerQuery::Link(name.into()))));
        }
        r.tracked.register_pass(&wanted).await.unwrap();
        assert_eq!(r.calls(), 1);
    }

    #[tokio::test]
    async fn a_tracker_that_is_out_ends_the_pass_before_the_next_batch() {
        let r = rig();
        *r.tracker.batch_error.lock().unwrap() = Some(TrackerError::Unavailable("down".into()));
        let wanted: Vec<_> = (0..=BATCH_SIZE)
            .map(|n| {
                (
                    key(&format!("q{n}")),
                    Some(TrackerQuery::Link(format!("q{n}"))),
                )
            })
            .collect();
        r.tracked.register_pass(&wanted).await.unwrap();
        assert_eq!(*r.tracker.batch_calls.lock().unwrap(), [BATCH_SIZE]);
    }

    #[tokio::test]
    async fn single_registrations_of_new_searches_announce_the_change() {
        let r = rig();
        r.tracker
            .no_batch
            .store(true, std::sync::atomic::Ordering::SeqCst);
        r.answers("a", Ok(search(ID_A, Some(price()))));
        let wanted = [(key("a"), Some(TrackerQuery::Link("a".into())))];
        assert_eq!(r.tracked.register_pass(&wanted).await.unwrap(), 1);
        assert_eq!(r.events.take(), [DomainEvent::PricesRefreshed]);
    }
}

#[cfg(test)]
mod fuzz_tests;
