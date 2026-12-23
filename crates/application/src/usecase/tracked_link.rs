//! Trade link prices from poe-trade-tracker (ADR 0018), in front of the
//! trade site client of ADR 0012, which stays as the fallback.
//!
//! A link is registered with the tracker once; its id is kept (never a price)
//! and the tracker's latest price of every open link is read into memory,
//! at startup and then on every pass of the sync job. A link the tracker
//! can't take, or can't be reached for, is priced by the old client as before.
//! The image, category and unique name still come from the old client's cache
//! until the tracker serves them.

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

/// What the tracker last said about a search.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    state: TrackedState,
    latest: Option<TrackedPrice>,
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

/// How long a link the tracker refused is left alone.
const REJECTED_FOR: Duration = Duration::hours(1);

impl Memory {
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
    /// Most links registered in one pass; the rest wait for the next.
    register_limit: usize,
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
    ) -> Self {
        Self {
            tracker,
            searches,
            queues,
            events,
            legacy,
            register_limit,
            memory: Mutex::new(Memory::default()),
            pass: tokio::sync::Mutex::new(()),
        }
    }

    fn note_failure(&self, link: &TradeSearchLink, e: &TrackerError) {
        warn!(search = link.search_id(), error = %e, "tracker did not take the link, pricing it directly");
        if matches!(e, TrackerError::Rejected(_)) {
            self.memory().rejected.insert(key(link), now());
        }
    }

    /// Of `urls`, those whose stored price says the trade site never searched
    /// them.
    async fn never_searched(
        &self,
        urls: &[String],
    ) -> Result<HashSet<String>, TradeLinkServiceError> {
        let refs: Vec<&str> = urls.iter().map(String::as_str).collect();
        let prices = self.legacy.cached_many(&refs).await?;
        Ok(urls
            .iter()
            .zip(prices)
            .filter(|(_, p)| p.problem == Some(TradeLinkProblem::NotSearched))
            .map(|(u, _)| u.clone())
            .collect())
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

    /// Register a link with the tracker and keep what it answers. Whether
    /// the picture changed.
    async fn register(&self, url: &str, link: &TradeSearchLink) -> Result<bool, TrackerError> {
        let found = self
            .tracker
            .register(&TrackerQuery::Link(url.to_string()), None)
            .await?;
        let key = key(link);
        if let Err(e) = self.searches.save_link(&key, &found.id, now()).await {
            warn!(search = link.search_id(), error = %e, "tracker search id not stored");
        }
        let seen = Seen {
            state: found.state,
            latest: found.latest,
        };
        let mut memory = self.memory();
        memory.ids.insert(key, found.id.clone());
        Ok(memory.prices.insert(found.id, seen.clone()) != Some(seen))
    }

    /// Read the latest price of `ids` into memory; whether anything changed.
    async fn sync(&self, ids: Vec<TrackerId>) -> Result<bool, TrackerError> {
        let latest = self.tracker.latest_many(&ids, PriceUnit::Base).await?;
        let mut changed = false;
        {
            let mut memory = self.memory();
            for item in latest.items {
                let seen = Seen {
                    state: item.state,
                    latest: item.latest,
                };
                changed |= memory.prices.insert(item.id, seen.clone()) != Some(seen);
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

    /// The old client's price, with the tracker's number over it when the
    /// tracker has one.
    fn overlay(
        mut price: TradeLinkPrice,
        link: &TradeSearchLink,
        memory: &Memory,
    ) -> TradeLinkPrice {
        let latest = memory
            .ids
            .get(&key(link))
            .and_then(|id| memory.prices.get(id))
            .and_then(|seen| seen.latest.as_ref())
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
                Ok(link) => Self::overlay(price, &link, &memory),
                Err(_) => price,
            })
            .collect())
    }
}

#[async_trait]
impl RefreshTradeLinkPrices for TrackedLinkPrices {
    async fn refresh_one(&self, url: &str) -> Result<bool, TradeLinkServiceError> {
        let Ok(link) = TradeSearchLink::parse(url) else {
            return Ok(false);
        };
        self.ensure_loaded().await?;
        let known = {
            let memory = self.memory();
            memory
                .ids
                .get(&key(&link))
                .is_some_and(|id| memory.prices.contains_key(id))
        };
        if !known {
            match self.register(url, &link).await {
                Ok(changed) => {
                    if changed {
                        self.events.publish(DomainEvent::PricesRefreshed);
                    }
                }
                Err(e) => {
                    self.note_failure(&link, &e);
                    return self.legacy.refresh_one(url).await;
                }
            }
        }
        // A link never searched directly has no image or name yet.
        let searched = self.never_searched(&[url.to_string()]).await?;
        if searched.is_empty() {
            return Ok(!known);
        }
        self.legacy.refresh_one(url).await?;
        Ok(true)
    }

    async fn refresh_queued(&self) -> Result<usize, TradeLinkServiceError> {
        // The startup pass of the price job and the sync job can meet.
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
        let unmapped: Vec<&(String, TradeSearchLink)> = {
            let memory = self.memory();
            wanted
                .iter()
                .filter(|(_, l)| {
                    !memory.ids.contains_key(&key(l)) && !memory.rejected(&key(l), now())
                })
                .take(self.register_limit)
                .collect()
        };
        let mut changed = false;
        let mut registered = 0;
        for (url, link) in unmapped {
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
        // Links the tracker has no answer for (it refused them, is down or
        // lost them), and links never searched directly, which have no image
        // or name yet. At most `register_limit` a pass.
        let all: Vec<String> = wanted.iter().map(|(u, _)| u.clone()).collect();
        let mut direct = self.never_searched(&all).await?;
        {
            let memory = self.memory();
            for (url, link) in &wanted {
                let answered = memory
                    .ids
                    .get(&key(link))
                    .is_some_and(|id| memory.prices.contains_key(id));
                if !answered {
                    direct.insert(url.clone());
                }
            }
        }
        let mut searched = registered;
        for url in wanted
            .iter()
            .map(|(u, _)| u)
            .filter(|u| direct.contains(*u))
            .take(self.register_limit)
        {
            if self.legacy.refresh_one(url).await? {
                searched += 1;
            }
        }
        Ok(searched)
    }
}

#[cfg(test)]
mod tests {
    use poe_queue_domain::league::League;
    use poe_queue_domain::time::from_unix_seconds;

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
            taken_at: from_unix_seconds(1_798_031_661).unwrap(),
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
        /// Whether the stored price says the link was never searched.
        unsearched: Mutex<bool>,
    }

    fn legacy_price(link: &str, unsearched: bool) -> TradeLinkPrice {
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
            problem: unsearched.then_some(TradeLinkProblem::NotSearched),
        }
    }

    #[async_trait]
    impl PriceTradeLinks for FakeLegacy {
        async fn cached_many(
            &self,
            links: &[&str],
        ) -> Result<Vec<TradeLinkPrice>, TradeLinkServiceError> {
            let unsearched = *self.unsearched.lock().unwrap();
            Ok(links.iter().map(|l| legacy_price(l, unsearched)).collect())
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
            ),
            tracker,
            stored,
            legacy,
            queues,
            events,
        }
    }

    impl Fixture {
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
        assert!(
            f.legacy.refreshed.lock().unwrap().is_empty(),
            "no search of its own"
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
        assert!(!f.use_case.refresh_one(&url("a")).await.unwrap());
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
    async fn a_dormant_search_still_shows_its_last_price() {
        let f = fixture(10);
        f.registers(
            "a",
            Ok(searched(
                ID_A,
                TrackedState::Dormant,
                Some(price(Some(4.5), TrackedOutcome::Priced, 12)),
            )),
        );
        f.use_case.refresh_one(&url("a")).await.unwrap();
        assert_eq!(f.price("a").await.exalted, Some(4.5));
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
    async fn a_tracker_that_is_down_costs_one_try_and_the_old_client_prices_the_links() {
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
        assert_eq!(f.legacy.refreshed.lock().unwrap().len(), 3);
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
        assert!(
            !f.use_case
                .refresh_one("https://poe.ninja/poe2/economy")
                .await
                .unwrap()
        );
        assert!(f.tracker.register_calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_link_never_searched_directly_is_searched_once_for_its_image() {
        let f = fixture(10);
        *f.legacy.unsearched.lock().unwrap() = true;
        f.registers("a", Ok(searched(ID_A, TrackedState::Pending, None)));
        f.use_case.refresh_one(&url("a")).await.unwrap();
        assert_eq!(*f.legacy.refreshed.lock().unwrap(), [url("a")]);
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
    async fn direct_searches_in_a_pass_are_capped() {
        let f = fixture(2);
        for s in ["a", "b", "c", "d"] {
            f.open(s);
        }
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.legacy.refreshed.lock().unwrap().len(), 2);
    }
}
