//! Trade link prices from poe-trade-tracker (ADR 0018), laid over the trade
//! site client's: its sweep runs as before, and a board shows the tracker's
//! price only while it is usable (see `overlay`), else the stored one.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::time::{Duration, Timestamp, now};
use poe_queue_domain::trade::TradeSearchLink;
use tracing::{info, warn};

use crate::port::inbound::trade_link::{
    LinkPrices, PriceTradeLinks, RefreshTradeLinkPrices, TradeLinkPrice, TradeLinkProblem,
    TradeLinkServiceError,
};
use crate::port::outbound::RepoError;
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::tracked_search_repo::{LinkKey, TrackedSearchRepository};
use crate::port::outbound::tracker::{
    PriceTracker, PriceUnit, TrackedOutcome, TrackedPrice, TrackedState, TrackerError, TrackerId,
    TrackerQuery,
};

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

    fn asleep(&self) -> bool {
        matches!(self.state, TrackedState::Dormant | TrackedState::Ended)
    }
}

#[derive(Default)]
struct Memory {
    /// Whether the stored ids have been read.
    loaded: bool,
    ids: HashMap<LinkKey, TrackerId>,
    prices: HashMap<TrackerId, Seen>,
    /// Links the tracker refused, and when; they are not offered again at once.
    rejected: HashMap<LinkKey, Timestamp>,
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
    /// Prices what the tracker can't, and keeps the images.
    legacy: Arc<dyn LinkPrices>,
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
        legacy: Arc<dyn LinkPrices>,
        register_limit: usize,
        fresh_for: Duration,
    ) -> Self {
        Self {
            tracker,
            searches,
            queues,
            events,
            legacy,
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
            memory.ids.extend(stored);
            memory.loaded = true;
        }
        Ok(())
    }

    /// Register a link the tracker hasn't been asked about yet.
    async fn register_new(&self, url: &str) {
        // Not while a pass registers or forgets the same links.
        let _pass = self.pass.lock().await;
        let Ok(link) = TradeSearchLink::parse(url) else {
            return;
        };
        if self.ensure_loaded().await.is_err() {
            return;
        }
        let known = {
            let memory = self.memory();
            memory.seen(&key(&link)).is_some() || memory.rejected(&key(&link), now())
        };
        if known {
            return;
        }
        match self.register(url, &link).await {
            Ok(true) => self.events.publish(DomainEvent::PricesRefreshed),
            Ok(false) => {}
            Err(e) => self.note_failure(&link, &e),
        }
    }

    fn note_failure(&self, link: &TradeSearchLink, e: &TrackerError) {
        warn!(search = link.search_id(), error = %e, "tracker did not take the link");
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
        let at = now();
        let mut changed = false;
        {
            let mut memory = self.memory();
            for item in latest.items {
                let registered_at = memory
                    .prices
                    .get(&item.id)
                    .map_or(at - WAKE_EVERY, |s| s.registered_at);
                let seen = Seen {
                    state: item.state,
                    latest: item.latest,
                    confirmed_at: at,
                    registered_at,
                };
                changed |= memory
                    .prices
                    .get(&item.id)
                    .is_none_or(|old| !old.same_as(&seen));
                memory.prices.insert(item.id, seen);
            }
            let gone: HashSet<&TrackerId> = latest.not_found.iter().collect();
            memory.ids.retain(|_, id| !gone.contains(id));
            for id in &latest.not_found {
                memory.prices.remove(id);
            }
        }
        if !latest.not_found.is_empty() {
            info!(
                count = latest.not_found.len(),
                "the tracker lost searches; they are registered again"
            );
            if let Err(e) = self.searches.forget(&latest.not_found).await {
                warn!(error = %e, "forgotten tracker searches not removed");
            }
        }
        Ok(changed)
    }

    /// Forget the links no open entry has (bought, removed or edited away),
    /// and the refusals that have run out.
    async fn prune(&self, wanted: &HashSet<LinkKey>) {
        let dropped: Vec<TrackerId> = {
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
                memory.prices.remove(id);
            }
            gone.into_iter().map(|(_, id)| id).collect()
        };
        if !dropped.is_empty()
            && let Err(e) = self.searches.forget(&dropped).await
        {
            warn!(error = %e, "searches of closed entries not forgotten");
        }
    }

    /// The trade site client's price, with the tracker's number over it when
    /// the tracker has a usable one.
    fn overlay(
        &self,
        mut price: TradeLinkPrice,
        link: &TradeSearchLink,
        memory: &Memory,
    ) -> TradeLinkPrice {
        let at = now();
        let latest = memory
            .seen(&key(link))
            .filter(|seen| !seen.asleep() && at - seen.confirmed_at < self.fresh_for)
            .and_then(|seen| seen.latest.as_ref())
            .filter(|l| at - l.taken_at < MAX_PRICE_AGE)
            // Only exalted, the unit of every value on the board.
            .filter(|l| l.currency == "exalted");
        let Some(latest) = latest else {
            return price;
        };
        let exalted = match latest.outcome {
            TrackedOutcome::Priced => latest.median,
            _ => None,
        };
        price.problem = match latest.outcome {
            TrackedOutcome::Priced => exalted.is_none().then_some(TradeLinkProblem::NoListings),
            TrackedOutcome::NoListings => Some(TradeLinkProblem::NoListings),
            TrackedOutcome::Expired => Some(TradeLinkProblem::Expired),
            TrackedOutcome::NoRates => Some(TradeLinkProblem::NoRates {
                league: link.league().clone(),
            }),
        };
        price.exalted = exalted;
        price.listings = latest.total;
        price.fetched_at = Some(latest.taken_at);
        price
    }
}

#[async_trait]
impl PriceTradeLinks for TrackedLinkPrices {
    async fn cached_many(
        &self,
        links: &[&str],
    ) -> Result<Vec<TradeLinkPrice>, TradeLinkServiceError> {
        let base = self.legacy.cached_many(links).await?;
        if let Err(e) = self.ensure_loaded().await {
            warn!(error = %e, "tracked search ids not read");
            return Ok(base);
        }
        let memory = self.memory();
        Ok(links
            .iter()
            .zip(base)
            .map(|(url, price)| match TradeSearchLink::parse(url) {
                Ok(link) => self.overlay(price, &link, &memory),
                Err(_) => price,
            })
            .collect())
    }
}

/// `refresh_one` registers a new link and searches it on the trade site as
/// before. `refresh_queued` is the tracker's pass only (the trade site's sweep
/// is the other object's): it registers links, wakes sleeping ones, forgets
/// closed ones and reads every price.
#[async_trait]
impl RefreshTradeLinkPrices for TrackedLinkPrices {
    async fn refresh_one(&self, url: &str) -> Result<bool, TradeLinkServiceError> {
        // The tracker may be slow to answer; the trade site needn't wait for it.
        let ((), searched) =
            futures_util::future::join(self.register_new(url), self.legacy.refresh_one(url)).await;
        searched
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
        let due: Vec<&(String, TradeSearchLink)> = {
            let memory = self.memory();
            let at = now();
            wanted
                .iter()
                .filter(|(_, l)| match memory.seen(&key(l)) {
                    Some(s) => {
                        s.asleep()
                            && at - s.registered_at >= WAKE_EVERY
                            && !memory.rejected(&key(l), at)
                    }
                    None => !memory.ids.contains_key(&key(l)) && !memory.rejected(&key(l), at),
                })
                .take(self.register_limit)
                .collect()
        };
        let mut changed = false;
        let mut registered = 0;
        for (url, link) in due {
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
                Err(e) => warn!(error = %e, "tracker prices not read"),
            }
        }
        if changed {
            self.events.publish(DomainEvent::PricesRefreshed);
        }
        Ok(registered)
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
    use crate::testing::MemQueues;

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
    struct MemTracked(Mutex<HashMap<LinkKey, TrackerId>>);

    #[async_trait]
    impl TrackedSearchRepository for MemTracked {
        async fn all_links(&self) -> Result<Vec<(LinkKey, TrackerId)>, RepoError> {
            Ok(self.0.lock().unwrap().clone().into_iter().collect())
        }
        async fn save_link(
            &self,
            link: &LinkKey,
            id: &TrackerId,
            _: poe_queue_domain::time::Timestamp,
        ) -> Result<(), RepoError> {
            self.0.lock().unwrap().insert(link.clone(), id.clone());
            Ok(())
        }
        async fn forget(&self, ids: &[TrackerId]) -> Result<(), RepoError> {
            self.0.lock().unwrap().retain(|_, id| !ids.contains(id));
            Ok(())
        }
    }

    /// The old client: a price per link, and the links it was asked to search.
    #[derive(Default)]
    struct FakeLegacy {
        refreshed: Mutex<Vec<String>>,
    }

    fn legacy_price(link: &str) -> TradeLinkPrice {
        let parsed = TradeSearchLink::parse(link).ok();
        TradeLinkPrice {
            league: parsed.map(|l| l.league().clone()),
            exalted: Some(9.0),
            listings: 3,
            fetched_at: None,
            icon: poe_queue_domain::item::icon::ItemIcon::parse(
                "https://web.poecdn.com/gen/image/x/y/Ring.png",
            ),
            category: Some(poe_queue_domain::item::category::ItemCategory::Ring),
            unique_name: Some("Kept Name".into()),
            problem: None,
        }
    }

    #[async_trait]
    impl PriceTradeLinks for FakeLegacy {
        async fn cached_many(
            &self,
            links: &[&str],
        ) -> Result<Vec<TradeLinkPrice>, TradeLinkServiceError> {
            Ok(links.iter().map(|l| legacy_price(l)).collect())
        }
    }

    #[async_trait]
    impl RefreshTradeLinkPrices for FakeLegacy {
        async fn refresh_one(&self, link: &str) -> Result<bool, TradeLinkServiceError> {
            self.refreshed.lock().unwrap().push(link.to_string());
            Ok(true)
        }
        async fn refresh_queued(&self) -> Result<usize, TradeLinkServiceError> {
            unreachable!("the tracked prices never hand the whole pass to the old client")
        }
    }

    struct Fixture {
        use_case: TrackedLinkPrices,
        tracker: Arc<FakeTracker>,
        stored: Arc<MemTracked>,
        legacy: Arc<FakeLegacy>,
        queues: Arc<MemQueues>,
        events: Arc<RecordedEvents>,
    }

    fn fixture(limit: usize) -> Fixture {
        let tracker = Arc::new(FakeTracker::default());
        let stored = Arc::new(MemTracked::default());
        let legacy = Arc::new(FakeLegacy::default());
        let queues = Arc::new(MemQueues::default());
        let events = Arc::new(RecordedEvents::default());
        Fixture {
            use_case: TrackedLinkPrices::new(
                tracker.clone(),
                stored.clone(),
                queues.clone(),
                events.clone(),
                legacy.clone(),
                limit,
                Duration::minutes(15),
            ),
            tracker,
            stored,
            legacy,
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
        async fn price(&self, search: &str) -> TradeLinkPrice {
            let link = url(search);
            self.use_case.cached_many(&[&link]).await.unwrap().remove(0)
        }
    }

    fn item(id_: &str, state: TrackedState, latest: Option<TrackedPrice>) -> LatestItem {
        LatestItem {
            id: id(id_),
            state,
            latest,
        }
    }

    #[tokio::test]
    async fn a_new_link_is_registered_and_priced_by_the_tracker_over_the_old_images() {
        let f = fixture(10);
        f.registers(
            "a",
            Ok(searched(
                ID_A,
                TrackedState::Active,
                Some(price(Some(4.5), TrackedOutcome::Priced, 12)),
            )),
        );
        assert!(f.use_case.refresh_one(&url("a")).await.unwrap());
        let shown = f.price("a").await;
        assert_eq!(shown.exalted, Some(4.5));
        assert_eq!(shown.listings, 12);
        assert_eq!(shown.problem, None);
        assert!(shown.fetched_at.is_some());
        // What the tracker doesn't serve yet still comes from the old client.
        assert_eq!(shown.unique_name.as_deref(), Some("Kept Name"));
        assert!(shown.icon.is_some() && shown.category.is_some());
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        assert_eq!(f.stored.0.lock().unwrap().len(), 1, "its id is kept");
        assert_eq!(
            *f.legacy.refreshed.lock().unwrap(),
            [url("a")],
            "the site is searched as before"
        );
    }

    #[tokio::test]
    async fn a_link_already_priced_is_not_registered_again() {
        let f = fixture(10);
        f.registers(
            "a",
            Ok(searched(
                ID_A,
                TrackedState::Active,
                Some(price(Some(4.5), TrackedOutcome::Priced, 12)),
            )),
        );
        f.use_case.refresh_one(&url("a")).await.unwrap();
        f.use_case.refresh_one(&url("a")).await.unwrap();
        assert_eq!(f.tracker.register_calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn the_outcomes_become_the_problems_of_the_board() {
        let f = fixture(10);
        for (search, id_, outcome, total) in [
            ("none", ID_A, TrackedOutcome::NoListings, 0),
            ("gone", ID_B, TrackedOutcome::Expired, 0),
        ] {
            f.registers(
                search,
                Ok(searched(
                    id_,
                    TrackedState::Active,
                    Some(price(None, outcome, total)),
                )),
            );
            f.use_case.refresh_one(&url(search)).await.unwrap();
        }
        assert_eq!(
            f.price("none").await.problem,
            Some(TradeLinkProblem::NoListings)
        );
        assert_eq!(f.price("none").await.exalted, None);
        assert_eq!(
            f.price("gone").await.problem,
            Some(TradeLinkProblem::Expired)
        );
        let f = fixture(10);
        f.registers(
            "rates",
            Ok(searched(
                ID_A,
                TrackedState::Active,
                Some(price(None, TrackedOutcome::NoRates, 5)),
            )),
        );
        f.use_case.refresh_one(&url("rates")).await.unwrap();
        assert!(matches!(
            f.price("rates").await.problem,
            Some(TradeLinkProblem::NoRates { .. })
        ));
    }

    #[tokio::test]
    async fn a_pending_search_keeps_the_old_price_and_is_not_searched_directly() {
        let f = fixture(10);
        f.open("a");
        f.registers("a", Ok(searched(ID_A, TrackedState::Pending, None)));
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.price("a").await.exalted, Some(9.0));
        assert!(f.legacy.refreshed.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_dormant_search_falls_back_and_is_woken_once_a_day() {
        let f = fixture(10);
        f.open("a");
        let dormant = || Some(price(Some(4.5), TrackedOutcome::Priced, 12));
        f.registers("a", Ok(searched(ID_A, TrackedState::Dormant, dormant())));
        f.latest_is(vec![item(ID_A, TrackedState::Dormant, dormant())], vec![]);
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(
            f.price("a").await.exalted,
            Some(9.0),
            "the stored price shows"
        );
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(
            f.tracker.register_calls.lock().unwrap().len(),
            1,
            "not again at once"
        );
        f.age(Duration::hours(25));
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(
            f.tracker.register_calls.lock().unwrap().len(),
            2,
            "woken after a day"
        );
    }

    #[tokio::test]
    async fn a_price_not_confirmed_for_a_while_is_not_shown() {
        let f = fixture(10);
        let active = Some(price(Some(4.5), TrackedOutcome::Priced, 12));
        f.registers("a", Ok(searched(ID_A, TrackedState::Active, active)));
        f.use_case.refresh_one(&url("a")).await.unwrap();
        assert_eq!(f.price("a").await.exalted, Some(4.5));
        f.age(Duration::minutes(46));
        assert_eq!(f.price("a").await.exalted, Some(9.0));
    }

    #[tokio::test]
    async fn links_of_closed_entries_are_forgotten() {
        let f = fixture(10);
        f.stored
            .0
            .lock()
            .unwrap()
            .insert(("Standard".into(), "old".into()), id(ID_A));
        f.use_case.refresh_queued().await.unwrap();
        assert!(f.stored.0.lock().unwrap().is_empty());
        assert!(f.tracker.latest_calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_search_the_tracker_does_not_know_is_not_offered_again_at_once() {
        let f = fixture(10);
        f.open("a");
        f.registers("a", Err(TrackerError::NotFound));
        f.use_case.refresh_queued().await.unwrap();
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.tracker.register_calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_price_in_another_currency_is_not_used() {
        let f = fixture(10);
        let mut divine = price(Some(2.0), TrackedOutcome::Priced, 4);
        divine.currency = "divine".into();
        f.registers("a", Ok(searched(ID_A, TrackedState::Active, Some(divine))));
        f.use_case.refresh_one(&url("a")).await.unwrap();
        assert_eq!(f.price("a").await.exalted, Some(9.0));
    }

    #[tokio::test]
    async fn a_link_the_tracker_refuses_is_priced_by_the_old_client() {
        let f = fixture(10);
        f.registers("a", Err(TrackerError::Rejected("unknown league".into())));
        assert!(f.use_case.refresh_one(&url("a")).await.unwrap());
        assert_eq!(*f.legacy.refreshed.lock().unwrap(), [url("a")]);
        assert!(f.stored.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_sync_reads_every_open_link_in_one_call_and_announces_only_changes() {
        let f = fixture(10);
        f.open("a");
        f.open("b");
        f.registers("a", Ok(searched(ID_A, TrackedState::Active, None)));
        f.registers("b", Ok(searched(ID_B, TrackedState::Active, None)));
        let cheap = price(Some(4.5), TrackedOutcome::Priced, 12);
        f.latest_is(
            vec![
                item(ID_A, TrackedState::Active, Some(cheap.clone())),
                item(ID_B, TrackedState::Active, Some(cheap.clone())),
            ],
            vec![],
        );
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.tracker.latest_calls.lock().unwrap().len(), 1);
        assert_eq!(f.tracker.latest_calls.lock().unwrap()[0].len(), 2);
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        assert_eq!(f.price("a").await.exalted, Some(4.5));
        // Nothing moved: no announcement, and nothing is registered again.
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.events.take(), []);
        assert_eq!(f.tracker.register_calls.lock().unwrap().len(), 2);
        // A new price is announced.
        f.latest_is(
            vec![item(
                ID_A,
                TrackedState::Active,
                Some(price(Some(5.0), TrackedOutcome::Priced, 12)),
            )],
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
            vec![item(
                ID_A,
                TrackedState::Active,
                Some(price(Some(4.5), TrackedOutcome::Priced, 12)),
            )],
            vec![],
        );
        f.use_case.refresh_queued().await.unwrap();
        assert!(
            f.tracker.register_calls.lock().unwrap().is_empty(),
            "no registration"
        );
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
        assert!(f.stored.0.lock().unwrap().is_empty(), "the old id is gone");
        assert!(f.tracker.register_calls.lock().unwrap().is_empty());
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.tracker.register_calls.lock().unwrap().len(), 1);
        assert_eq!(f.stored.0.lock().unwrap().values().next(), Some(&id(ID_B)));
    }

    #[tokio::test]
    async fn a_tracker_that_is_down_costs_one_try_a_pass() {
        let f = fixture(10);
        for s in ["a", "b", "c"] {
            f.open(s);
        }
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(
            f.tracker.register_calls.lock().unwrap().len(),
            1,
            "it is not asked three times"
        );
        assert!(f.legacy.refreshed.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn links_answered_by_their_registration_need_no_direct_search_when_the_read_fails() {
        let f = fixture(10);
        f.open("a");
        f.open("b");
        f.registers(
            "a",
            Ok(searched(
                ID_A,
                TrackedState::Active,
                Some(price(Some(4.5), TrackedOutcome::Priced, 12)),
            )),
        );
        f.registers("b", Ok(searched(ID_B, TrackedState::Active, None)));
        // The read fails, as the tracker's default answer here: down.
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.price("a").await.exalted, Some(4.5), "kept");
        assert!(
            f.legacy.refreshed.lock().unwrap().is_empty(),
            "both were answered by their registration"
        );
    }

    #[tokio::test]
    async fn only_so_many_links_are_registered_in_a_pass() {
        let f = fixture(2);
        for s in ["a", "b", "c"] {
            f.open(s);
            f.registers(s, Ok(searched(ID_A, TrackedState::Pending, None)));
        }
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.tracker.register_calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn links_that_are_not_searches_pass_through() {
        let f = fixture(10);
        let shown = f
            .use_case
            .cached_many(&["https://poe.ninja/poe2/economy"])
            .await
            .unwrap();
        assert_eq!(shown.len(), 1);
        f.use_case
            .refresh_one("https://poe.ninja/poe2/economy")
            .await
            .unwrap();
        assert!(f.tracker.register_calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_link_the_tracker_refused_is_not_offered_again_for_an_hour() {
        let f = fixture(10);
        f.open("a");
        f.registers("a", Err(TrackerError::Rejected("no".into())));
        f.use_case.refresh_queued().await.unwrap();
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.tracker.register_calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn refused_links_do_not_use_up_the_registrations_of_the_others() {
        let f = fixture(1);
        f.open("bad");
        f.open("good");
        f.registers("bad", Err(TrackerError::Rejected("no".into())));
        f.registers("good", Ok(searched(ID_A, TrackedState::Pending, None)));
        f.use_case.refresh_queued().await.unwrap();
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(
            f.stored.0.lock().unwrap().len(),
            1,
            "the good one got its turn"
        );
    }

    #[tokio::test]
    async fn an_old_snapshot_is_not_shown_however_recently_it_was_read() {
        let f = fixture(10);
        let mut old = price(Some(4.5), TrackedOutcome::Priced, 12);
        old.taken_at = now() - Duration::hours(49);
        f.registers("a", Ok(searched(ID_A, TrackedState::Active, Some(old))));
        f.use_case.refresh_one(&url("a")).await.unwrap();
        assert_eq!(f.price("a").await.exalted, Some(9.0));
    }

    #[tokio::test]
    async fn a_dormant_search_the_tracker_refuses_to_wake_is_not_asked_every_pass() {
        let f = fixture(10);
        f.open("a");
        let dormant = || Some(price(Some(4.5), TrackedOutcome::Priced, 12));
        f.registers("a", Ok(searched(ID_A, TrackedState::Dormant, dormant())));
        f.latest_is(vec![item(ID_A, TrackedState::Dormant, dormant())], vec![]);
        f.use_case.refresh_queued().await.unwrap();
        f.age(Duration::hours(25));
        f.registers("a", Err(TrackerError::Rejected("no".into())));
        f.use_case.refresh_queued().await.unwrap();
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.tracker.register_calls.lock().unwrap().len(), 2);
    }
}
