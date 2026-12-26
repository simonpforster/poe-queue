//! Trade link prices from poe-trade-tracker, and only from it (ADR 0018).
//!
//! A link is registered once; its id is kept (never a price) and the latest
//! price of every open link is read into memory on every pass of the sync job.
//! A board shows a price only while it is usable (see `price_of`); otherwise
//! it says why there is none. Nothing falls back to another source.

use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::trade::TradeSearchLink;
use tracing::warn;

use super::tracked::{Pacing, Standing, Tracked};
use crate::port::inbound::trade_link::{
    PriceTradeLinks, RefreshTradeLinkPrices, TradeLinkPrice, TradeLinkProblem,
    TradeLinkServiceError,
};
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::internal_from_repo;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::tracked_search_repo::{SearchKey, SearchKind, TrackedSearchRepository};
use crate::port::outbound::tracker::{PriceTracker, TrackedOutcome, TrackerQuery};
use crate::port::outbound::trade::LinkCategories;

internal_from_repo!(TradeLinkServiceError);

pub struct TrackedLinkPrices {
    tracked: Tracked,
    queues: Arc<dyn QueueRepository>,
    /// Reads the kind of item from a link, locally.
    categories: Arc<dyn LinkCategories>,
}

fn key(link: &TradeSearchLink) -> SearchKey {
    (
        link.league().as_str().to_string(),
        link.search_id().to_string(),
    )
}

impl TrackedLinkPrices {
    pub fn new(
        tracker: Arc<dyn PriceTracker>,
        searches: Arc<dyn TrackedSearchRepository>,
        queues: Arc<dyn QueueRepository>,
        events: Arc<dyn EventPublisher>,
        categories: Arc<dyn LinkCategories>,
        pacing: Pacing,
    ) -> Self {
        Self {
            tracked: Tracked::new(SearchKind::Link, tracker, searches, events, pacing),
            queues,
            categories,
        }
    }

    async fn wanted(
        &self,
    ) -> Result<Vec<(SearchKey, Option<TrackerQuery>)>, TradeLinkServiceError> {
        // A bought entry's link stays wanted, so its price stays; only an
        // open entry has its search registered, or a dormant one woken.
        Ok(self
            .queues
            .trade_links()
            .await?
            .into_iter()
            .filter_map(|(url, open)| {
                let link = TradeSearchLink::parse(&url).ok()?;
                Some((key(&link), open.then_some(TrackerQuery::Link(url))))
            })
            .collect())
    }

    /// What a board shows for a link: the tracker's price while it is usable,
    /// else why there is none.
    fn price_of(&self, url: &str) -> TradeLinkPrice {
        let none = |league, problem| TradeLinkPrice {
            league,
            exalted: None,
            listings: 0,
            fetched_at: None,
            category: None,
            icon: None,
            unique_name: None,
            problem: Some(problem),
        };
        let Ok(link) = TradeSearchLink::parse(url) else {
            return none(None, TradeLinkProblem::NotASearch);
        };
        let league = Some(link.league().clone());
        let mut price = match self.tracked.standing(&key(&link)) {
            Standing::Refused => none(league, TradeLinkProblem::NotTracked),
            Standing::TrackerDown | Standing::Silent => {
                none(league, TradeLinkProblem::TrackerUnavailable)
            }
            Standing::Pending => none(league, TradeLinkProblem::NotSearched),
            Standing::Unrecognised => none(league, TradeLinkProblem::Unrecognised),
            Standing::Dormant => none(league, TradeLinkProblem::Dormant),
            Standing::Ended => none(league, TradeLinkProblem::Ended),
            Standing::OtherCurrency => none(league, TradeLinkProblem::OtherCurrency),
            Standing::TooOld => none(league, TradeLinkProblem::TooOld),
            Standing::Latest(latest) => {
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
                    TrackedOutcome::Unknown => Some(TradeLinkProblem::Unrecognised),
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
                    icon: latest.cheapest_item.as_ref().and_then(|i| i.icon.clone()),
                    unique_name: latest
                        .cheapest_item
                        .as_ref()
                        .and_then(|i| i.unique_name().map(ToString::to_string)),
                    problem,
                }
            }
        };
        price.category = self.categories.category(&link);
        price
    }
}

#[async_trait]
impl PriceTradeLinks for TrackedLinkPrices {
    async fn cached_many(
        &self,
        links: &[&str],
    ) -> Result<Vec<TradeLinkPrice>, TradeLinkServiceError> {
        if let Err(e) = self.tracked.ensure_loaded().await {
            warn!(error = %e, "tracked search ids not read");
        }
        Ok(links.iter().map(|url| self.price_of(url)).collect())
    }
}

#[async_trait]
impl RefreshTradeLinkPrices for TrackedLinkPrices {
    async fn refresh_one(&self, url: &str) -> Result<bool, TradeLinkServiceError> {
        let Ok(link) = TradeSearchLink::parse(url) else {
            return Ok(false);
        };
        let query = TrackerQuery::Link(url.to_string());
        Ok(self.tracked.register_new(&key(&link), &query, true).await)
    }

    async fn read_queued(&self) -> Result<(), TradeLinkServiceError> {
        let mark = self.tracked.mark();
        let wanted = self.wanted().await?;
        Ok(self.tracked.read_pass(mark, &wanted).await?)
    }

    async fn register_queued(&self) -> Result<usize, TradeLinkServiceError> {
        let wanted = self.wanted().await?;
        Ok(self.tracked.register_pass(&wanted).await?)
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
                    icon: None,
                    unique_name: None,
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
    use std::collections::HashMap;

    use poe_queue_domain::time::Duration;

    use crate::usecase::tracked::{Pacing, RegistrationGate};
    use std::sync::Mutex;

    use poe_queue_domain::league::League;
    use poe_queue_domain::time::{Timestamp, now};

    use super::*;
    use crate::port::outbound::RepoError;
    use crate::port::outbound::events::RecordedEvents;
    use crate::port::outbound::tracker::{
        LatestItem, LatestPrices, TrackedPrice, TrackedSearch, TrackedState, TrackerError,
        TrackerId,
    };
    use crate::port::outbound::trade::LinkCategories;
    use crate::testing::{FakeTracker, MemQueues};
    use poe_queue_domain::event::DomainEvent;
    use poe_queue_domain::item::category::ItemCategory;

    const ID_A: &str = "1e78fd4b61b6b51320a9c4d1aa774b54";
    const ID_B: &str = "512cd477ca5774eef3ddcbcafa922aef";
    const ID_C: &str = "7a2cd477ca5774eef3ddcbcafa922aef";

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
            cheapest_item: None,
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

    #[derive(Default)]
    struct MemTracked(
        Mutex<HashMap<SearchKey, TrackerId>>,
        Mutex<HashMap<SearchKey, Timestamp>>,
    );

    #[async_trait]
    impl TrackedSearchRepository for MemTracked {
        async fn all(
            &self,
            _: SearchKind,
        ) -> Result<Vec<(SearchKey, TrackerId, Timestamp)>, RepoError> {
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
        async fn save(
            &self,
            _: SearchKind,
            link: &SearchKey,
            id: &TrackerId,
            at: Timestamp,
        ) -> Result<(), RepoError> {
            self.0.lock().unwrap().insert(link.clone(), id.clone());
            self.1.lock().unwrap().insert(link.clone(), at);
            Ok(())
        }
        async fn forget(&self, _: SearchKind, links: &[SearchKey]) -> Result<(), RepoError> {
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
                Pacing {
                    register_limit: limit,
                    fresh_for,
                    gate: RegistrationGate::new(),
                },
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
            self.use_case.tracked.age(by);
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
    async fn a_search_without_a_snapshot_is_dormant_or_ended_or_silent_before_it_is_pending() {
        let f = fixture(10);
        f.registers("doze", Ok(searched(ID_A, TrackedState::Dormant, None)));
        f.registers("end", Ok(searched(ID_B, TrackedState::Ended, None)));
        f.registers("quiet", Ok(searched(ID_C, TrackedState::Pending, None)));
        for s in ["doze", "end", "quiet"] {
            f.use_case.refresh_one(&url(s)).await.unwrap();
        }
        assert_eq!(f.problem("doze").await, Some(TradeLinkProblem::Dormant));
        assert_eq!(f.problem("end").await, Some(TradeLinkProblem::Ended));
        assert_eq!(
            f.problem("quiet").await,
            Some(TradeLinkProblem::NotSearched)
        );
        f.age(Duration::hours(1));
        assert_eq!(
            f.problem("quiet").await,
            Some(TradeLinkProblem::TrackerUnavailable),
            "a stale confirmation is the tracker's silence, not a pending price"
        );
    }

    #[tokio::test]
    async fn answers_in_terms_this_client_does_not_know_show_no_price() {
        let f = fixture(10);
        f.registers("state", Ok(searched(ID_A, TrackedState::Unknown, None)));
        f.registers(
            "outcome",
            Ok(searched(
                ID_B,
                TrackedState::Active,
                Some(price(Some(4.5), TrackedOutcome::Unknown, 3)),
            )),
        );
        for s in ["state", "outcome"] {
            f.use_case.refresh_one(&url(s)).await.unwrap();
        }
        for s in ["state", "outcome"] {
            assert_eq!(f.problem(s).await, Some(TradeLinkProblem::Unrecognised));
            assert_eq!(f.price(s).await.exalted, None);
        }
    }

    #[tokio::test]
    async fn a_search_registered_while_a_pass_was_working_out_what_is_wanted_is_kept() {
        let f = fixture(10);
        f.registers(
            "late",
            Ok(searched(ID_A, TrackedState::Active, Some(priced(4.5)))),
        );
        // The pass starts, and works out that nothing is wanted...
        let mark = f.use_case.tracked.mark();
        // ...an entry is added and registered meanwhile...
        f.use_case.refresh_one(&url("late")).await.unwrap();
        // ...and the pass goes on with what it worked out.
        f.use_case.tracked.read_pass(mark, &[]).await.unwrap();
        assert_eq!(f.price("late").await.exalted, Some(4.5));
        assert_eq!(f.stored.0.lock().unwrap().len(), 1, "its id stays stored");
        // The next pass, working out what is wanted afresh, may forget it.
        let mark = f.use_case.tracked.mark();
        f.use_case.tracked.read_pass(mark, &[]).await.unwrap();
        assert_eq!(f.stored.0.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn a_tracker_that_says_slow_down_is_obeyed_and_is_not_an_outage() {
        let f = fixture(10);
        f.open("a");
        f.open("b");
        f.registers(
            "a",
            Err(TrackerError::RateLimited {
                retry_after_secs: 60,
            }),
        );
        f.registers("b", Ok(searched(ID_B, TrackedState::Pending, None)));
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.registered(), 1, "the pass stops at the first refusal");
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(
            f.registered(),
            1,
            "and nothing is registered while it waits"
        );
        assert!(!f.use_case.refresh_one(&url("b")).await.unwrap());
        assert_eq!(f.registered(), 1);
        assert_eq!(
            f.problem("a").await,
            Some(TradeLinkProblem::NotSearched),
            "slowing down isn't the tracker being unavailable"
        );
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
        let kept: Vec<SearchKey> = f.stored.0.lock().unwrap().keys().cloned().collect();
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
        f.tracker
            .no_batch
            .store(true, std::sync::atomic::Ordering::SeqCst);
        *f.tracker.register_delay.lock().unwrap() = Some(std::time::Duration::from_millis(20));
        for s in ["a", "b", "c"] {
            f.open(s);
            f.registers(s, Ok(searched(ID_A, TrackedState::Pending, None)));
        }
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.registered(), 1);
    }

    #[tokio::test]
    async fn new_links_register_in_one_batch_and_a_refused_one_is_not_tracked() {
        let f = fixture(10);
        for (s, answer) in [
            ("a", Ok(searched(ID_A, TrackedState::Pending, None))),
            ("b", Err(TrackerError::Rejected("unknown league".into()))),
            ("c", Ok(searched(ID_C, TrackedState::Pending, None))),
        ] {
            f.open(s);
            f.registers(s, answer);
        }
        assert_eq!(f.use_case.refresh_queued().await.unwrap(), 2);
        assert_eq!(*f.tracker.batch_calls.lock().unwrap(), [3]);
        assert_eq!(f.problem("a").await, Some(TradeLinkProblem::NotSearched));
        assert_eq!(f.problem("b").await, Some(TradeLinkProblem::NotTracked));
        assert_eq!(f.problem("c").await, Some(TradeLinkProblem::NotSearched));
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.tracker.batch_calls.lock().unwrap().len(), 1, "once");
    }

    #[tokio::test]
    async fn a_tracker_without_batches_gets_single_registrations() {
        let f = fixture(10);
        f.tracker
            .no_batch
            .store(true, std::sync::atomic::Ordering::SeqCst);
        for (s, id) in [("a", ID_A), ("b", ID_B)] {
            f.open(s);
            f.registers(s, Ok(searched(id, TrackedState::Pending, None)));
        }
        assert_eq!(f.use_case.refresh_queued().await.unwrap(), 2);
        assert_eq!(f.registered(), 2);
    }

    #[tokio::test]
    async fn a_dormant_link_is_woken_by_a_single_registration_not_a_batch() {
        let f = fixture(10);
        f.open("a");
        f.registers("a", Ok(searched(ID_A, TrackedState::Dormant, None)));
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.tracker.batch_calls.lock().unwrap().len(), 1);
        f.age(Duration::hours(25));
        f.latest_is(vec![item(ID_A, TrackedState::Dormant, None)], vec![]);
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.tracker.batch_calls.lock().unwrap().len(), 1, "no batch");
        assert_eq!(f.registered(), 2, "woken by a single call");
    }

    #[tokio::test]
    async fn a_purchased_link_keeps_its_price_and_is_never_woken() {
        let f = fixture(10);
        let standard = League::new("Standard").unwrap();
        f.queues
            .add_purchased(&standard, Some("x"), Some(&url("a")));
        f.queues.add_open(&standard, Some("y"), Some(&url("b")));
        f.registers("b", Ok(searched(ID_B, TrackedState::Active, None)));
        f.stored
            .0
            .lock()
            .unwrap()
            .insert(("Standard".into(), "a".into()), id(ID_A));
        f.latest_is(
            vec![
                item(ID_A, TrackedState::Active, Some(priced(4.5))),
                item(ID_B, TrackedState::Active, Some(priced(5.0))),
            ],
            vec![],
        );
        for _ in 0..3 {
            f.use_case.refresh_queued().await.unwrap();
        }
        assert_eq!(f.price("a").await.exalted, Some(4.5), "kept past passes");
        // The tracker lets it go dormant: the board says so, and nothing wakes it.
        f.latest_is(
            vec![
                item(ID_A, TrackedState::Dormant, Some(priced(4.5))),
                item(ID_B, TrackedState::Active, Some(priced(5.0))),
            ],
            vec![],
        );
        f.use_case.refresh_queued().await.unwrap();
        f.age(Duration::hours(25));
        f.latest_is(
            vec![
                item(ID_A, TrackedState::Dormant, Some(priced(4.5))),
                item(ID_B, TrackedState::Active, Some(priced(5.0))),
            ],
            vec![],
        );
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.problem("a").await, Some(TradeLinkProblem::Dormant));
        assert_eq!(f.registered(), 1, "only the open link was ever registered");
    }

    #[tokio::test]
    async fn a_chunk_the_tracker_refuses_is_marked_whole() {
        let f = fixture(10);
        for s in ["a", "b", "c"] {
            f.open(s);
        }
        *f.tracker.batch_error.lock().unwrap() = Some(TrackerError::Rejected("too big".into()));
        f.use_case.refresh_queued().await.unwrap();
        for s in ["a", "b", "c"] {
            assert_eq!(f.problem(s).await, Some(TradeLinkProblem::NotTracked));
        }
        assert_eq!(f.tracker.batch_calls.lock().unwrap().len(), 1);
        f.use_case.refresh_queued().await.unwrap();
        assert_eq!(f.tracker.batch_calls.lock().unwrap().len(), 1, "not again");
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

    #[tokio::test]
    async fn without_a_tracker_every_link_says_so() {
        let links = UnconfiguredLinks::new(Arc::new(Rings));
        let shown = links
            .cached_many(&[&url("a"), "https://poe.ninja/poe2/economy"])
            .await
            .unwrap();
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0].problem, Some(TradeLinkProblem::NoTracker));
        assert_eq!(shown[0].category, Some(ItemCategory::Ring));
        assert_eq!(shown[0].league, Some(League::new("Standard").unwrap()));
        assert_eq!(shown[1].problem, Some(TradeLinkProblem::NotASearch));
        assert_eq!((shown[1].league.clone(), shown[1].category), (None, None));
    }
}
