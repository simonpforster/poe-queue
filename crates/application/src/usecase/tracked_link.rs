//! Trade link prices from poe-trade-tracker, and only from it (ADR 0018).
//!
//! A link is registered once; its id is kept (never a price) and the latest
//! price of every open link is read into memory on every pass of the sync job.
//! A board shows a price only while it is usable (see `price_of`); otherwise
//! it says why there is none. Nothing falls back to another source.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::time::{Duration, Timestamp, now};
use poe_queue_domain::trade::TradeSearchLink;
use tracing::{info, warn};

use crate::port::inbound::trade_link::{
    PriceTradeLinks, RefreshTradeLinkPrices, TradeLinkPrice, TradeLinkProblem,
    TradeLinkServiceError,
};
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::tracked_search_repo::{LinkKey, TrackedSearchRepository};
use crate::port::outbound::tracker::{
    PriceTracker, PriceUnit, TrackedOutcome, TrackedPrice, TrackedState, TrackerError, TrackerId,
    TrackerQuery,
};
use crate::port::outbound::trade::LinkCategories;
use crate::port::outbound::{RepoError, internal_from_repo};

internal_from_repo!(TradeLinkServiceError);

/// How long a link the tracker refused is left alone.
const REJECTED_FOR: Duration = Duration::hours(1);
/// How long before a dormant or ended search is registered again, which wakes it.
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
    ids: HashMap<LinkKey, TrackerId>,
    prices: HashMap<TrackerId, Seen>,
    /// When each stored search was registered, as read from storage.
    registered: HashMap<TrackerId, Timestamp>,
    /// Links the tracker refused, and when; they are not offered again at once.
    rejected: HashMap<LinkKey, Timestamp>,
    /// Whether the tracker's last answer was an outage.
    down: bool,
    /// How many prices were fresh at the last pass.
    fresh_seen: usize,
}

impl Memory {
    fn seen(&self, key: &LinkKey) -> Option<&Seen> {
        self.ids.get(key).and_then(|id| self.prices.get(id))
    }

    fn rejected(&self, key: &LinkKey, at: Timestamp) -> bool {
        self.rejected
            .get(key)
            .is_some_and(|since| at - *since < REJECTED_FOR)
    }
}

pub struct TrackedLinkPrices {
    tracker: Arc<dyn PriceTracker>,
    searches: Arc<dyn TrackedSearchRepository>,
    queues: Arc<dyn QueueRepository>,
    events: Arc<dyn EventPublisher>,
    /// Reads the kind of item from a link, locally.
    categories: Arc<dyn LinkCategories>,
    /// Most registrations in one pass; the rest wait for the next.
    register_limit: usize,
    /// How long a price read from the tracker is shown without a new answer.
    fresh_for: Duration,
    memory: Mutex<Memory>,
    pass: tokio::sync::Mutex<()>,
}

fn key(link: &TradeSearchLink) -> LinkKey {
    (
        link.league().as_str().to_string(),
        link.search_id().to_string(),
    )
}

/// Whether an error says the tracker as a whole isn't taking requests, so
/// trying the next link would only wait for the same answer.
fn tracker_is_out(e: &TrackerError) -> bool {
    !matches!(e, TrackerError::Rejected(_) | TrackerError::NotFound)
}

impl TrackedLinkPrices {
    pub fn new(
        tracker: Arc<dyn PriceTracker>,
        searches: Arc<dyn TrackedSearchRepository>,
        queues: Arc<dyn QueueRepository>,
        events: Arc<dyn EventPublisher>,
        categories: Arc<dyn LinkCategories>,
        register_limit: usize,
        fresh_for: Duration,
    ) -> Self {
        Self {
            tracker,
            searches,
            queues,
            events,
            categories,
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

    async fn ensure_loaded(&self) -> Result<(), RepoError> {
        if self.memory().loaded {
            return Ok(());
        }
        let stored = self.searches.all_links().await?;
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

    /// Register a link the tracker hasn't been asked about yet.
    async fn register_new(&self, url: &str) -> bool {
        // Not while a pass registers or forgets the same links.
        let _pass = self.pass.lock().await;
        let Ok(link) = TradeSearchLink::parse(url) else {
            return false;
        };
        if self.ensure_loaded().await.is_err() {
            return false;
        }
        let known = {
            let memory = self.memory();
            memory.ids.contains_key(&key(&link)) || memory.rejected(&key(&link), now())
        };
        if known {
            return false;
        }
        match self.register(url, &link).await {
            Ok(changed) => {
                if changed {
                    self.events.publish(DomainEvent::PricesRefreshed);
                }
                true
            }
            Err(e) => {
                self.note_failure(&link, &e);
                false
            }
        }
    }

    fn note_failure(&self, link: &TradeSearchLink, e: &TrackerError) {
        warn!(search = link.search_id(), error = %e, "tracker did not take the link");
        if tracker_is_out(e) {
            self.memory().down = true;
        }
        if !tracker_is_out(e) {
            self.memory().rejected.insert(key(link), now());
        }
    }

    /// Register a link with the tracker and keep what it answers. Whether
    /// the picture changed.
    async fn register(&self, url: &str, link: &TradeSearchLink) -> Result<bool, TrackerError> {
        let found = self
            .tracker
            .register(&TrackerQuery::Link(url.to_string()), None)
            .await?;
        self.memory().down = false;
        let key_of = key(link);
        if let Err(e) = self.searches.save_link(&key_of, &found.id, now()).await {
            warn!(search = link.search_id(), error = %e, "tracker search id not stored");
        }
        let at = now();
        let seen = Seen {
            state: found.state,
            latest: found.latest,
            confirmed_at: at,
            registered_at: at,
        };
        let mut memory = self.memory();
        memory.ids.insert(key_of.clone(), found.id.clone());
        memory.rejected.remove(&key_of);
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
        let lost: Vec<LinkKey>;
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
                count = lost.len(),
                "the tracker lost searches; they are registered again"
            );
            if let Err(e) = self.searches.forget(&lost).await {
                warn!(error = %e, "forgotten tracker searches not removed");
            }
        }
        Ok(changed)
    }

    /// Forget the links no open entry has (bought, removed or edited away),
    /// and the refusals that have run out.
    async fn prune(&self, wanted: &HashSet<LinkKey>) {
        let dropped: Vec<LinkKey> = {
            let mut memory = self.memory();
            let at = now();
            memory
                .rejected
                .retain(|k, since| wanted.contains(k) && at - *since < REJECTED_FOR);
            let gone: Vec<(LinkKey, TrackerId)> = memory
                .ids
                .iter()
                .filter(|(k, _)| !wanted.contains(*k))
                .map(|(k, id)| (k.clone(), id.clone()))
                .collect();
            for (k, id) in &gone {
                memory.ids.remove(k);
                // Another link may stand for the same search.
                if !memory.ids.values().any(|other| other == id) {
                    memory.prices.remove(id);
                    memory.registered.remove(id);
                }
            }
            gone.into_iter().map(|(k, _)| k).collect()
        };
        if !dropped.is_empty()
            && let Err(e) = self.searches.forget(&dropped).await
        {
            warn!(error = %e, "searches of closed entries not forgotten");
        }
    }

    /// What a board shows for a link: the tracker's price while it is usable
    /// (the search awake, the snapshot recent, in exalted, and the tracker
    /// heard from lately), else why there is none.
    fn price_of(&self, url: &str, memory: &Memory) -> TradeLinkPrice {
        let none = |league, problem| TradeLinkPrice {
            league,
            exalted: None,
            listings: 0,
            fetched_at: None,
            category: None,
            problem: Some(problem),
        };
        let Ok(link) = TradeSearchLink::parse(url) else {
            return none(None, TradeLinkProblem::NotASearch);
        };
        let league = Some(link.league().clone());
        let category = self.categories.category(&link);
        let at = now();
        let mut price = match memory.seen(&key(&link)) {
            None if memory.rejected(&key(&link), at) => none(league, TradeLinkProblem::NotTracked),
            None if memory.down => none(league, TradeLinkProblem::TrackerUnavailable),
            Some(seen) if seen.state == TrackedState::Dormant => {
                none(league, TradeLinkProblem::Dormant)
            }
            Some(seen) if seen.state == TrackedState::Ended => {
                none(league, TradeLinkProblem::Ended)
            }
            Some(seen) if at - seen.confirmed_at >= self.fresh_for => {
                none(league, TradeLinkProblem::TrackerUnavailable)
            }
            None | Some(Seen { latest: None, .. }) => none(league, TradeLinkProblem::NotSearched),
            Some(Seen {
                latest: Some(latest),
                ..
            }) if latest.currency != "exalted" => none(league, TradeLinkProblem::OtherCurrency),
            Some(Seen {
                latest: Some(latest),
                ..
            }) if at - latest.taken_at >= MAX_PRICE_AGE => none(league, TradeLinkProblem::TooOld),
            Some(Seen {
                latest: Some(latest),
                ..
            }) => {
                let exalted = match latest.outcome {
                    TrackedOutcome::Priced => latest.median,
                    _ => None,
                };
                let problem = match latest.outcome {
                    TrackedOutcome::Priced => {
                        exalted.is_none().then_some(TradeLinkProblem::NoListings)
                    }
                    TrackedOutcome::NoListings => Some(TradeLinkProblem::NoListings),
                    TrackedOutcome::Expired => Some(TradeLinkProblem::Expired),
                    TrackedOutcome::NoRates => Some(TradeLinkProblem::NoRates {
                        league: link.league().clone(),
                    }),
                };
                TradeLinkPrice {
                    league,
                    exalted,
                    listings: latest.total,
                    fetched_at: Some(latest.taken_at),
                    category: None,
                    problem,
                }
            }
        };
        price.category = category;
        price
    }
}

#[async_trait]
impl PriceTradeLinks for TrackedLinkPrices {
    async fn cached_many(
        &self,
        links: &[&str],
    ) -> Result<Vec<TradeLinkPrice>, TradeLinkServiceError> {
        if let Err(e) = self.ensure_loaded().await {
            warn!(error = %e, "tracked search ids not read");
        }
        let memory = self.memory();
        Ok(links
            .iter()
            .map(|url| self.price_of(url, &memory))
            .collect())
    }
}

#[async_trait]
impl RefreshTradeLinkPrices for TrackedLinkPrices {
    async fn refresh_one(&self, url: &str) -> Result<bool, TradeLinkServiceError> {
        Ok(self.register_new(url).await)
    }

    async fn refresh_queued(&self) -> Result<usize, TradeLinkServiceError> {
        // The startup pass and a slow one can meet.
        let _pass = self.pass.lock().await;
        self.ensure_loaded().await?;
        let mut wanted: Vec<(String, TradeSearchLink)> = Vec::new();
        let mut seen = HashSet::new();
        for url in self.queues.open_trade_links().await? {
            if let Ok(link) = TradeSearchLink::parse(&url)
                && seen.insert(key(&link))
            {
                wanted.push((url, link));
            }
        }
        self.prune(&seen).await;
        let down_before = self.memory().down;
        let mut changed = false;
        // What is known is read first, so a slow registration can't leave the
        // boards without an answer.
        let ids: Vec<TrackerId> = {
            let memory = self.memory();
            let mut ids: Vec<TrackerId> = wanted
                .iter()
                .filter_map(|(_, l)| memory.ids.get(&key(l)).cloned())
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
        let due: Vec<&(String, TradeSearchLink)> = {
            let memory = self.memory();
            let at = now();
            wanted
                .iter()
                .filter(|(_, l)| match memory.seen(&key(l)) {
                    Some(s) => {
                        s.state == TrackedState::Dormant
                            && at - s.registered_at >= WAKE_EVERY
                            && !memory.rejected(&key(l), at)
                    }
                    None => !memory.ids.contains_key(&key(l)) && !memory.rejected(&key(l), at),
                })
                .take(self.register_limit)
                .collect()
        };
        // Within a fraction of the freshness window; the rest wait.
        let started = std::time::Instant::now();
        let budget = self.fresh_for.unsigned_abs() / 3;
        let mut registered = 0;
        for (url, link) in due {
            if started.elapsed() >= budget {
                break;
            }
            match self.register(url, link).await {
                Ok(c) => {
                    changed |= c;
                    registered += 1;
                }
                Err(e) => {
                    self.note_failure(link, &e);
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
}

/// Prices for when there is no tracker: every link says so.
pub struct UnconfiguredLinks {
    categories: Arc<dyn LinkCategories>,
}

impl UnconfiguredLinks {
    pub fn new(categories: Arc<dyn LinkCategories>) -> Self {
        Self { categories }
    }
}

#[async_trait]
impl PriceTradeLinks for UnconfiguredLinks {
    async fn cached_many(
        &self,
        links: &[&str],
    ) -> Result<Vec<TradeLinkPrice>, TradeLinkServiceError> {
        Ok(links
            .iter()
            .map(|url| {
                let link = TradeSearchLink::parse(url).ok();
                TradeLinkPrice {
                    league: link.as_ref().map(|l| l.league().clone()),
                    exalted: None,
                    listings: 0,
                    fetched_at: None,
                    category: link.as_ref().and_then(|l| self.categories.category(l)),
                    problem: Some(if link.is_some() {
                        TradeLinkProblem::NoTracker
                    } else {
                        TradeLinkProblem::NotASearch
                    }),
                }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use poe_queue_domain::league::League;

    use super::*;
    use crate::port::outbound::events::RecordedEvents;
    use crate::port::outbound::tracker::{
        ClientKey, History, LatestItem, LatestPrices, Resolution, TrackedSearch, TrackerStatus,
        ViewReport,
    };
    use crate::port::outbound::trade::LinkCategories;
    use crate::testing::MemQueues;
    use poe_queue_domain::item::category::ItemCategory;

    const ID_A: &str = "1e78fd4b61b6b51320a9c4d1aa774b54";
    const ID_B: &str = "512cd477ca5774eef3ddcbcafa922aef";

    fn url(search: &str) -> String {
        format!("https://www.pathofexile.com/trade2/search/poe2/Standard/{search}")
    }

    fn id(s: &str) -> TrackerId {
        TrackerId::parse(s).unwrap()
    }

    fn price(median: Option<f64>, outcome: TrackedOutcome, total: u32) -> TrackedPrice {
        TrackedPrice {
            taken_at: now(),
            outcome,
            median,
            cheapest: median,
            total,
            currency: "exalted".into(),
        }
    }

    fn searched(id_: &str, state: TrackedState, latest: Option<TrackedPrice>) -> TrackedSearch {
        TrackedSearch {
            id: id(id_),
            state,
            latest,
            next_refresh_at: None,
        }
    }

    /// A tracker that answers what it was told to, and counts its requests.
    #[derive(Default)]
    struct FakeTracker {
        registers: Mutex<HashMap<String, Result<TrackedSearch, TrackerError>>>,
        latest: Mutex<Option<Result<LatestPrices, TrackerError>>>,
        register_calls: Mutex<Vec<String>>,
        latest_calls: Mutex<Vec<Vec<TrackerId>>>,
        /// The order the tracker was called in.
        order: Mutex<Vec<&'static str>>,
        /// How long a registration takes.
        register_delay: Mutex<Option<std::time::Duration>>,
    }

    #[async_trait]
    impl PriceTracker for FakeTracker {
        async fn register(
            &self,
            query: &TrackerQuery,
            _: Option<&ClientKey>,
        ) -> Result<TrackedSearch, TrackerError> {
            let TrackerQuery::Link(link) = query else {
                unreachable!()
            };
            self.order.lock().unwrap().push("register");
            let delay = *self.register_delay.lock().unwrap();
            if let Some(delay) = delay {
                tokio::time::sleep(delay).await;
            }
            self.register_calls.lock().unwrap().push(link.clone());
            self.registers
                .lock()
                .unwrap()
                .get(link)
                .cloned()
                .unwrap_or(Err(TrackerError::Unavailable("down".into())))
        }
        async fn latest_many(
            &self,
            ids: &[TrackerId],
            _: PriceUnit,
        ) -> Result<LatestPrices, TrackerError> {
            self.order.lock().unwrap().push("latest");
            self.latest_calls.lock().unwrap().push(ids.to_vec());
            self.latest
                .lock()
                .unwrap()
                .clone()
                .unwrap_or(Err(TrackerError::Unavailable("down".into())))
        }
        async fn history(
            &self,
            _: &TrackerId,
            _: poe_queue_domain::time::Timestamp,
            _: poe_queue_domain::time::Timestamp,
            _: Resolution,
            _: PriceUnit,
        ) -> Result<History, TrackerError> {
            unreachable!()
        }
        async fn status(&self) -> Result<TrackerStatus, TrackerError> {
            unreachable!()
        }
        async fn report_views(&self, _: &[ViewReport]) -> Result<u32, TrackerError> {
            unreachable!()
        }
        async fn report_keepalives(&self, _: &[ViewReport]) -> Result<u32, TrackerError> {
            unreachable!()
        }
    }

    #[derive(Default)]
    struct MemTracked(
        Mutex<HashMap<LinkKey, TrackerId>>,
        Mutex<HashMap<LinkKey, Timestamp>>,
    );

    #[async_trait]
    impl TrackedSearchRepository for MemTracked {
        async fn all_links(&self) -> Result<Vec<(LinkKey, TrackerId, Timestamp)>, RepoError> {
            let times = self.1.lock().unwrap();
            Ok(self
                .0
                .lock()
                .unwrap()
                .iter()
                .map(|(k, id)| {
                    (
                        k.clone(),
                        id.clone(),
                        times.get(k).copied().unwrap_or_else(now),
                    )
                })
                .collect())
        }
        async fn save_link(
            &self,
            link: &LinkKey,
            id: &TrackerId,
            at: Timestamp,
        ) -> Result<(), RepoError> {
            self.0.lock().unwrap().insert(link.clone(), id.clone());
            self.1.lock().unwrap().insert(link.clone(), at);
            Ok(())
        }
        async fn forget(&self, links: &[LinkKey]) -> Result<(), RepoError> {
            self.0.lock().unwrap().retain(|k, _| !links.contains(k));
            Ok(())
        }
    }

    /// Every link is of a ring.
    struct Rings;

    impl LinkCategories for Rings {
        fn category(&self, _: &TradeSearchLink) -> Option<ItemCategory> {
            Some(ItemCategory::Ring)
        }
    }

    struct Fixture {
        use_case: TrackedLinkPrices,
        tracker: Arc<FakeTracker>,
        stored: Arc<MemTracked>,
        queues: Arc<MemQueues>,
        events: Arc<RecordedEvents>,
    }

    fn fixture(limit: usize) -> Fixture {
        fixture_with(limit, Duration::minutes(15))
    }

    fn fixture_with(limit: usize, fresh_for: Duration) -> Fixture {
        let tracker = Arc::new(FakeTracker::default());
        let stored = Arc::new(MemTracked::default());
        let queues = Arc::new(MemQueues::default());
        let events = Arc::new(RecordedEvents::default());
        Fixture {
            use_case: TrackedLinkPrices::new(
                tracker.clone(),
                stored.clone(),
                queues.clone(),
                events.clone(),
                Arc::new(Rings),
                limit,
                fresh_for,
            ),
            tracker,
            stored,
            queues,
            events,
        }
    }

    impl Fixture {
        /// As if the tracker was last heard from `by` ago.
        fn age(&self, by: Duration) {
            for seen in self.use_case.memory().prices.values_mut() {
                seen.confirmed_at -= by;
                seen.registered_at -= by;
            }
        }
        fn open(&self, search: &str) {
            self.queues.add_open(
                &League::new("Standard").unwrap(),
                Some("x"),
                Some(&url(search)),
            );
        }
        fn registers(&self, search: &str, answer: Result<TrackedSearch, TrackerError>) {
            self.tracker
                .registers
                .lock()
                .unwrap()
                .insert(url(search), answer);
        }
        fn latest_is(&self, items: Vec<LatestItem>, not_found: Vec<TrackerId>) {
            *self.tracker.latest.lock().unwrap() = Some(Ok(LatestPrices { items, not_found }));
        }
        fn registered(&self) -> usize {
            self.tracker.register_calls.lock().unwrap().len()
        }
        async fn price(&self, search: &str) -> TradeLinkPrice {
            let link = url(search);
            self.use_case.cached_many(&[&link]).await.unwrap().remove(0)
        }
        async fn problem(&self, search: &str) -> Option<TradeLinkProblem> {
            self.price(search).await.problem
        }
    }

    fn item(id_: &str, state: TrackedState, latest: Option<TrackedPrice>) -> LatestItem {
        LatestItem {
            id: id(id_),
            state,
            latest,
        }
    }

    fn priced(median: f64) -> TrackedPrice {
        price(Some(median), TrackedOutcome::Priced, 12)
    }

    #[tokio::test]
    async fn a_new_link_is_registered_and_priced_by_the_tracker() {
        let f = fixture(10);
        f.registers(
            "a",
            Ok(searched(ID_A, TrackedState::Active, Some(priced(4.5)))),
        );
        assert!(f.use_case.refresh_one(&url("a")).await.unwrap());
        let shown = f.price("a").await;
        assert_eq!((shown.exalted, shown.listings), (Some(4.5), 12));
        assert_eq!(shown.problem, None);
        assert_eq!(shown.category, Some(ItemCategory::Ring));
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        assert_eq!(f.stored.0.lock().unwrap().len(), 1, "its id is kept");
        f.use_case.refresh_one(&url("a")).await.unwrap();
        assert_eq!(f.registered(), 1, "not registered again");
    }

    #[tokio::test]
    async fn the_outcomes_become_the_problems_of_the_board() {
        let f = fixture(10);
        for (search, id_, outcome) in [
            ("none", ID_A, TrackedOutcome::NoListings),
            ("gone", ID_B, TrackedOutcome::Expired),
        ] {
            f.registers(
                search,
                Ok(searched(
                    id_,
                    TrackedState::Active,
                    Some(price(None, outcome, 0)),
                )),
            );
            f.use_case.refresh_one(&url(search)).await.unwrap();
        }
        assert_eq!(f.problem("none").await, Some(TradeLinkProblem::NoListings));
        assert_eq!(f.problem("gone").await, Some(TradeLinkProblem::Expired));
        let f = fixture(10);
        f.registers(
            "r",
            Ok(searched(
                ID_A,
                TrackedState::Active,
                Some(price(None, TrackedOutcome::NoRates, 5)),
            )),
        );
        f.use_case.refresh_one(&url("r")).await.unwrap();
        assert!(matches!(
            f.problem("r").await,
            Some(TradeLinkProblem::NoRates { .. })
        ));
    }

    #[tokio::test]
    async fn what_the_tracker_cannot_price_shows_no_number_and_says_why() {
        let f = fixture(10);
        f.registers("pending", Ok(searched(ID_A, TrackedState::Pending, None)));
        f.registers(
            "dormant",
            Ok(searched(ID_B, TrackedState::Dormant, Some(priced(4.5)))),
        );
        let mut divine = price(Some(2.0), TrackedOutcome::Priced, 4);
        divine.currency = "divine".into();
        f.registers(
            "divine",
            Ok(searched(
                "0123456789abcdef0123456789abcdef",
                TrackedState::Active,
                Some(divine),
            )),
        );
        let mut old = price(Some(4.5), TrackedOutcome::Priced, 12);
        old.taken_at = now() - Duration::hours(49);
        f.registers(
            "old",
            Ok(searched(
                "fedcba9876543210fedcba9876543210",
                TrackedState::Active,
                Some(old),
            )),
        );
        f.registers(
            "ended",
            Ok(searched(
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                TrackedState::Ended,
                Some(priced(4.5)),
            )),
        );
        for s in ["pending", "dormant", "divine", "old", "ended"] {
            f.use_case.refresh_one(&url(s)).await.unwrap();
        }
        assert_eq!(
            f.problem("pending").await,
            Some(TradeLinkProblem::NotSearched)
        );
        assert_eq!(f.problem("dormant").await, Some(TradeLinkProblem::Dormant));
        assert_eq!(f.problem("ended").await, Some(TradeLinkProblem::Ended));
        assert_eq!(
            f.problem("divine").await,
            Some(TradeLinkProblem::OtherCurrency)
        );
        assert_eq!(f.problem("old").await, Some(TradeLinkProblem::TooOld));
        assert_eq!(f.price("dormant").await.exalted, None);
    }

    #[tokio::test]
    async fn a_link_that_is_not_a_search_is_not_registered() {
        let f = fixture(10);
        let shown = f
            .use_case
            .cached_many(&["https://poe.ninja/poe2/economy"])
            .await
            .unwrap();
        assert_eq!(shown[0].problem, Some(TradeLinkProblem::NotASearch));
        assert!(
            !f.use_case
                .refresh_one("https://poe.ninja/poe2/economy")
                .await
                .unwrap()
        );
        assert_eq!(f.registered(), 0);
    }

    #[tokio::test]
    async fn the_sync_reads_every_open_link_in_one_call_and_announces_only_changes() {
        let f = fixture(10);
        f.open("a");
        f.open("b");
        f.registers("a", Ok(searched(ID_A, TrackedState::Active, None)));
        f.registers("b", Ok(searched(ID_B, TrackedState::Active, None)));
        f.latest_is(
            vec![
                item(ID_A, TrackedState::Active, Some(priced(4.5))),
                item(ID_B, TrackedState::Active, Some(priced(4.5))),
            ],
            vec![],
        );
        assert_eq!(f.use_case.refresh_queued().await.unwrap(), 2);
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.tracker.latest_calls.lock().unwrap()[0].len(), 2);
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        assert_eq!(f.price("a").await.exalted, Some(4.5));
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.events.take(), []);
        assert_eq!(f.registered(), 2);
        f.latest_is(
            vec![item(ID_A, TrackedState::Active, Some(priced(5.0)))],
            vec![],
        );
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        assert_eq!(f.price("a").await.exalted, Some(5.0));
    }

    #[tokio::test]
    async fn ids_are_read_back_from_storage_after_a_restart() {
        let f = fixture(10);
        f.open("a");
        f.stored
            .0
            .lock()
            .unwrap()
            .insert(("Standard".into(), "a".into()), id(ID_A));
        f.latest_is(
            vec![item(ID_A, TrackedState::Active, Some(priced(4.5)))],
            vec![],
        );
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.registered(), 0);
        assert_eq!(f.price("a").await.exalted, Some(4.5));
    }

    #[tokio::test]
    async fn a_search_the_tracker_lost_is_forgotten_and_registered_again() {
        let f = fixture(10);
        f.open("a");
        f.stored
            .0
            .lock()
            .unwrap()
            .insert(("Standard".into(), "a".into()), id(ID_A));
        f.latest_is(vec![], vec![id(ID_A)]);
        f.registers("a", Ok(searched(ID_B, TrackedState::Pending, None)));
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.registered(), 1);
        assert_eq!(f.stored.0.lock().unwrap().values().next(), Some(&id(ID_B)));
    }

    #[tokio::test]
    async fn a_tracker_that_is_down_costs_one_try_a_pass_and_shows_no_price() {
        let f = fixture(10);
        for s in ["a", "b", "c"] {
            f.open(s);
        }
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.registered(), 1, "not asked three times");
        assert_eq!(
            f.problem("a").await,
            Some(TradeLinkProblem::TrackerUnavailable)
        );
    }

    #[tokio::test]
    async fn a_price_is_kept_through_an_outage_until_it_is_too_old_to_show() {
        let f = fixture(10);
        f.registers(
            "a",
            Ok(searched(ID_A, TrackedState::Active, Some(priced(4.5)))),
        );
        f.use_case.refresh_one(&url("a")).await.unwrap();
        assert_eq!(f.price("a").await.exalted, Some(4.5));
        f.age(Duration::minutes(46));
        let shown = f.price("a").await;
        assert_eq!(
            (shown.exalted, shown.problem),
            (None, Some(TradeLinkProblem::TrackerUnavailable))
        );
    }

    #[tokio::test]
    async fn a_dormant_search_is_woken_once_a_day() {
        let f = fixture(10);
        f.open("a");
        f.registers(
            "a",
            Ok(searched(ID_A, TrackedState::Dormant, Some(priced(4.5)))),
        );
        f.latest_is(
            vec![item(ID_A, TrackedState::Dormant, Some(priced(4.5)))],
            vec![],
        );
        f.use_case.refresh_queued().await.unwrap();
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.registered(), 1, "not again at once");
        f.age(Duration::hours(25));
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.registered(), 2);
        f.registers("a", Err(TrackerError::Rejected("no".into())));
        f.age(Duration::hours(25));
        f.use_case.refresh_queued().await.unwrap();
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(
            f.registered(),
            3,
            "a refused wake-up is not asked every pass"
        );
    }

    #[tokio::test]
    async fn a_refused_link_is_left_alone_and_does_not_use_up_the_limit() {
        let f = fixture(1);
        f.open("bad");
        f.open("good");
        f.registers("bad", Err(TrackerError::NotFound));
        f.registers("good", Ok(searched(ID_A, TrackedState::Pending, None)));
        f.use_case.refresh_queued().await.unwrap();
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(
            f.stored.0.lock().unwrap().len(),
            1,
            "the good one got its turn"
        );
        assert_eq!(f.registered(), 2, "the bad one was tried once");
    }

    #[tokio::test]
    async fn links_of_closed_entries_are_forgotten_by_key() {
        let f = fixture(10);
        f.stored
            .0
            .lock()
            .unwrap()
            .insert(("Standard".into(), "old".into()), id(ID_A));
        f.stored
            .0
            .lock()
            .unwrap()
            .insert(("Standard".into(), "twin".into()), id(ID_A));
        f.open("twin");
        f.latest_is(
            vec![item(ID_A, TrackedState::Active, Some(priced(4.5)))],
            vec![],
        );
        f.use_case.refresh_queued().await.unwrap();
        let kept: Vec<LinkKey> = f.stored.0.lock().unwrap().keys().cloned().collect();
        assert_eq!(kept, [("Standard".to_string(), "twin".to_string())]);
        assert_eq!(
            f.price("twin").await.exalted,
            Some(4.5),
            "the shared search stays"
        );
    }

    #[tokio::test]
    async fn boards_are_told_when_an_outage_begins_and_ends_and_when_prices_go_stale() {
        let f = fixture(10);
        f.open("a");
        f.registers(
            "a",
            Ok(searched(ID_A, TrackedState::Active, Some(priced(4.5)))),
        );
        f.latest_is(
            vec![item(ID_A, TrackedState::Active, Some(priced(4.5)))],
            vec![],
        );
        f.use_case.refresh_queued().await.unwrap();
        f.use_case.refresh_queued().await.unwrap();
        f.events.take();
        // The same snapshot read again is nothing new.
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.events.take(), []);
        // The tracker goes quiet: the price ages out without a new answer.
        *f.tracker.latest.lock().unwrap() = None;
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(
            f.events.take(),
            [DomainEvent::PricesRefreshed],
            "the outage begins"
        );
        f.age(Duration::minutes(46));
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(
            f.events.take(),
            [DomainEvent::PricesRefreshed],
            "the price went stale"
        );
        // It comes back with the very same snapshot.
        f.latest_is(
            vec![item(ID_A, TrackedState::Active, Some(priced(4.5)))],
            vec![],
        );
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(
            f.events.take(),
            [DomainEvent::PricesRefreshed],
            "it is shown again"
        );
        assert_eq!(f.price("a").await.exalted, Some(4.5));
    }

    #[tokio::test]
    async fn known_links_are_read_before_new_ones_are_registered() {
        let f = fixture(10);
        f.stored
            .0
            .lock()
            .unwrap()
            .insert(("Standard".into(), "a".into()), id(ID_A));
        f.open("a");
        f.open("b");
        f.registers("b", Ok(searched(ID_B, TrackedState::Pending, None)));
        f.latest_is(
            vec![item(ID_A, TrackedState::Active, Some(priced(4.5)))],
            vec![],
        );
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(*f.tracker.order.lock().unwrap(), ["latest", "register"]);
    }

    #[tokio::test]
    async fn slow_registrations_stop_at_the_budget_and_the_rest_wait() {
        // A budget of a millisecond, and registrations that take longer.
        let f = fixture_with(10, Duration::milliseconds(3));
        *f.tracker.register_delay.lock().unwrap() = Some(std::time::Duration::from_millis(20));
        for s in ["a", "b", "c"] {
            f.open(s);
            f.registers(s, Ok(searched(ID_A, TrackedState::Pending, None)));
        }
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.registered(), 1);
    }

    #[tokio::test]
    async fn a_refused_link_says_it_is_not_tracked() {
        let f = fixture(10);
        f.registers("a", Err(TrackerError::Rejected("unknown league".into())));
        f.use_case.refresh_one(&url("a")).await.unwrap();
        assert_eq!(f.problem("a").await, Some(TradeLinkProblem::NotTracked));
    }

    #[tokio::test]
    async fn an_ended_search_is_never_woken_and_a_dormant_one_stored_long_ago_is() {
        let f = fixture(10);
        let long_ago = now() - Duration::hours(30);
        for (search, id_, state) in [
            ("end", ID_A, TrackedState::Ended),
            ("doze", ID_B, TrackedState::Dormant),
        ] {
            f.open(search);
            f.stored
                .0
                .lock()
                .unwrap()
                .insert(("Standard".into(), search.into()), id(id_));
            f.stored
                .1
                .lock()
                .unwrap()
                .insert(("Standard".into(), search.into()), long_ago);
            f.registers(search, Ok(searched(id_, state, Some(priced(4.5)))));
        }
        f.latest_is(
            vec![
                item(ID_A, TrackedState::Ended, Some(priced(4.5))),
                item(ID_B, TrackedState::Dormant, Some(priced(4.5))),
            ],
            vec![],
        );
        f.use_case.refresh_queued().await.unwrap();
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(*f.tracker.register_calls.lock().unwrap(), [url("doze")]);
    }
}
