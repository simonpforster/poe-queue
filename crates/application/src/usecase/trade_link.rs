//! Prices of queue entries' trade links (ADR 0012): the median of the 5
//! cheapest instant buyout listings of the linked search, cached like 21/20
//! gem prices (ADR 0011).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::crafting::market::typical_buy_price;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::time::{Duration, Timestamp, now};
use poe_queue_domain::trade::TradeSearchLink;
use tracing::info;

use super::entry_icon::remember_found;
use super::trade_pricing::{self, CachedSearch, DEFAULT_SWEEP_LIMIT, asking_exalted};
use crate::port::inbound::trade_link::{
    PriceTradeLinks, RefreshTradeLinkPrices, TradeLinkPrice, TradeLinkProblem,
    TradeLinkServiceError,
};
use crate::port::outbound::RepoError;
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::trade::{TradeError, TradePriority, TradeSearch};
use crate::port::outbound::trade_link_price_repo::{
    LinkSearchOutcome, TradeLinkPriceRecord, TradeLinkPriceRepository,
};

impl From<RepoError> for TradeLinkServiceError {
    fn from(e: RepoError) -> Self {
        TradeLinkServiceError::Internal(e.to_string())
    }
}

pub struct TradeLinkPriceUseCase {
    items: Arc<dyn ItemRepository>,
    prices: Arc<dyn TradeLinkPriceRepository>,
    trade: Arc<dyn TradeSearch>,
    queues: Arc<dyn QueueRepository>,
    events: Arc<dyn EventPublisher>,
    /// How long a search is reused before searching again.
    cache_for: Duration,
    /// Most searches of one scheduled refresh.
    sweep_limit: usize,
}

impl TradeLinkPriceUseCase {
    pub fn new(
        items: Arc<dyn ItemRepository>,
        prices: Arc<dyn TradeLinkPriceRepository>,
        trade: Arc<dyn TradeSearch>,
        queues: Arc<dyn QueueRepository>,
        events: Arc<dyn EventPublisher>,
        cache_for: Duration,
    ) -> Self {
        Self {
            items,
            prices,
            trade,
            queues,
            events,
            cache_for,
            sweep_limit: DEFAULT_SWEEP_LIMIT,
        }
    }

    #[must_use]
    pub fn with_sweep_limit(mut self, limit: usize) -> Self {
        self.sweep_limit = limit;
        self
    }

    /// Search trade and store the outcome. Transient failures (rate limits,
    /// the site being down) aren't stored, so the next refresh tries again.
    async fn search(
        &self,
        link: &TradeSearchLink,
        priority: TradePriority,
    ) -> Result<Result<TradeLinkPriceRecord, TradeError>, RepoError> {
        let league = link.league();
        let found = self.trade.link_listings(link, priority).await;
        let (icon, unique_name) = match &found {
            Ok(f) => (f.icon.clone(), f.unique_name.clone()),
            Err(_) => (None, None),
        };
        let (outcome, price_exalted, listings) = match found {
            Ok(found) if found.listings.is_empty() => (LinkSearchOutcome::NoListings, None, 0),
            // Listings in a league whose currency we have no prices for
            // would be guesses; say so instead.
            Ok(found) if self.items.last_price_update(league).await?.is_none() => {
                (LinkSearchOutcome::NoRates, None, found.total)
            }
            Ok(found) => {
                let asking = asking_exalted(self.items.as_ref(), league, &found.listings).await?;
                match typical_buy_price(&asking) {
                    Some(p) => (LinkSearchOutcome::Priced, Some(p), found.total),
                    None => (LinkSearchOutcome::NoRates, None, found.total),
                }
            }
            Err(TradeError::SearchExpired) => (LinkSearchOutcome::Expired, None, 0),
            Err(e) => return Ok(Err(e)),
        };
        let record = TradeLinkPriceRecord {
            link: link.clone(),
            outcome,
            price_exalted,
            listings,
            icon,
            unique_name,
            fetched_at: now(),
        };
        self.prices.save(&record).await?;
        if let Some(icon) = &record.icon {
            let of_link = |url: &str| TradeSearchLink::parse(url).is_ok_and(|l| l == record.link);
            remember_found(self.queues.as_ref(), link.search_id(), icon, |_, e| {
                e.trade_link().is_some_and(of_link)
            })
            .await?;
        }
        info!(%league, search = link.search_id(), ?outcome, price = ?price_exalted, "trade link price stored");
        Ok(Ok(record))
    }
}

impl TradeLinkPriceUseCase {
    fn price_of(
        &self,
        link: &TradeSearchLink,
        record: Option<&TradeLinkPriceRecord>,
    ) -> TradeLinkPrice {
        let league = link.league().clone();
        let problem = match record.map(|r| r.outcome) {
            None => Some(TradeLinkProblem::NotSearched),
            Some(LinkSearchOutcome::Priced) => None,
            Some(LinkSearchOutcome::NoListings) => Some(TradeLinkProblem::NoListings),
            Some(LinkSearchOutcome::Expired) => Some(TradeLinkProblem::Expired),
            Some(LinkSearchOutcome::NoRates) => Some(TradeLinkProblem::NoRates {
                league: league.clone(),
            }),
        };
        let exalted = record.and_then(|r| r.price_exalted);
        TradeLinkPrice {
            league: Some(league),
            problem: problem.or(exalted.is_none().then_some(TradeLinkProblem::NoListings)),
            exalted,
            listings: record.map_or(0, |r| r.listings),
            icon: record.and_then(|r| r.icon.clone()),
            category: self.trade.link_category(link),
            unique_name: record.and_then(|r| r.unique_name.clone()),
            fetched_at: record.map(|r| r.fetched_at),
        }
    }
}

#[async_trait]
impl PriceTradeLinks for TradeLinkPriceUseCase {
    async fn cached_many(
        &self,
        links: &[&str],
    ) -> Result<Vec<TradeLinkPrice>, TradeLinkServiceError> {
        let parsed: Vec<Option<TradeSearchLink>> = links
            .iter()
            .map(|l| TradeSearchLink::parse(l).ok())
            .collect();
        let mut distinct: Vec<TradeSearchLink> = parsed.iter().flatten().cloned().collect();
        distinct.sort_by(|a, b| {
            (a.league().as_str(), a.search_id()).cmp(&(b.league().as_str(), b.search_id()))
        });
        distinct.dedup();
        let records = if distinct.is_empty() {
            HashMap::new()
        } else {
            self.prices.find_many(&distinct).await?
        };
        Ok(parsed
            .iter()
            .map(|link| match link {
                Some(link) => self.price_of(link, records.get(link)),
                None => TradeLinkPrice {
                    league: None,
                    exalted: None,
                    listings: 0,
                    fetched_at: None,
                    icon: None,
                    category: None,
                    unique_name: None,
                    problem: Some(TradeLinkProblem::NotASearch),
                },
            })
            .collect())
    }
}

#[async_trait]
impl CachedSearch for TradeLinkPriceUseCase {
    type Key = TradeSearchLink;
    type Id = TradeSearchLink;

    fn id(link: &Self::Key) -> Self::Id {
        link.clone()
    }

    fn describe(link: &Self::Key) -> impl std::fmt::Display {
        link.search_id().to_string()
    }

    fn cache_for(&self) -> Duration {
        self.cache_for
    }

    async fn fetched_at(&self, link: &Self::Key) -> Result<Option<Timestamp>, RepoError> {
        Ok(self.prices.find(link).await?.map(|r| r.fetched_at))
    }

    fn announce(&self) {
        self.events.publish(DomainEvent::PricesRefreshed);
    }

    async fn search_and_store(
        &self,
        link: &Self::Key,
        priority: TradePriority,
    ) -> Result<Result<(), TradeError>, RepoError> {
        Ok(self.search(link, priority).await?.map(drop))
    }
}

#[async_trait]
impl RefreshTradeLinkPrices for TradeLinkPriceUseCase {
    async fn refresh_one(&self, link: &str) -> Result<bool, TradeLinkServiceError> {
        let Ok(link) = TradeSearchLink::parse(link) else {
            return Ok(false);
        };
        let searched = trade_pricing::refresh_one(self, &link, TradePriority::Interactive).await?;
        if searched {
            self.events.publish(DomainEvent::PricesRefreshed);
        }
        Ok(searched)
    }

    async fn refresh_queued(&self) -> Result<usize, TradeLinkServiceError> {
        let wanted = self
            .queues
            .open_trade_links()
            .await?
            .into_iter()
            .filter_map(|url| TradeSearchLink::parse(&url).ok());
        Ok(trade_pricing::refresh_stale(self, wanted, self.sweep_limit).await?)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use poe_queue_domain::crafting::gem::GemTarget;
    use poe_queue_domain::item::category::ItemCategory;
    use poe_queue_domain::item::entity::PoeItem;
    use poe_queue_domain::item::value::Price;

    use super::*;
    use crate::port::outbound::events::RecordedEvents;
    use crate::port::outbound::trade::{GemListings, SearchListings, TradeListing};
    use crate::testing::{MemItems, MemLinkPrices, MemQueues};
    use poe_queue_domain::item::icon::ItemIcon;
    use poe_queue_domain::league::League;

    const PRICED: &str = "https://www.pathofexile.com/trade2/search/poe2/Conquerors/priced";
    const HEADHUNTER_ICON: &str = "https://web.poecdn.com/gen/image/Headhunter.png";

    fn url(league: &str, id: &str) -> String {
        format!("https://www.pathofexile.com/trade2/search/poe2/{league}/{id}")
    }

    /// Answers by search id and counts searches.
    struct FakeTrade {
        rate_limited: bool,
        searches: Mutex<u32>,
        priorities: Mutex<Vec<TradePriority>>,
        queue_full: std::sync::atomic::AtomicBool,
    }
    #[async_trait]
    impl TradeSearch for FakeTrade {
        async fn gem_listings(
            &self,
            _: &League,
            _: &GemTarget,
            _: TradePriority,
        ) -> Result<GemListings, TradeError> {
            unreachable!("trade links don't search gems")
        }
        fn link_category(&self, _: &TradeSearchLink) -> Option<ItemCategory> {
            Some(ItemCategory::Belt)
        }
        async fn link_listings(
            &self,
            link: &TradeSearchLink,
            priority: TradePriority,
        ) -> Result<SearchListings, TradeError> {
            *self.searches.lock().unwrap() += 1;
            self.priorities.lock().unwrap().push(priority);
            if self.queue_full.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(TradeError::QueueFull);
            }
            if self.rate_limited {
                return Err(TradeError::RateLimited {
                    retry_after_secs: 60,
                });
            }
            let prices: &[(f64, &str)] = match link.search_id() {
                // In exalted: 300, 600, 3000, 900, 1200, 9000; 1 annul unpriced.
                // The 5 cheapest are 300..3000, so the median is 900.
                "priced" => &[
                    (1.0, "divine"),
                    (60.0, "chaos"),
                    (300.0, "chaos"),
                    (3.0, "divine"),
                    (1200.0, "exalted"),
                    (30.0, "divine"),
                    (1.0, "annul"),
                ],
                "empty" => &[],
                "unpriced" => &[(1.0, "annul")],
                "expired" => return Err(TradeError::SearchExpired),
                _ => return Err(TradeError::Unavailable("down".into())),
            };
            Ok(SearchListings {
                total: u32::try_from(prices.len()).unwrap() + 10,
                listings: prices
                    .iter()
                    .map(|(amount, currency)| TradeListing {
                        amount: *amount,
                        currency: currency.to_string(),
                    })
                    .collect(),
                icon: (!prices.is_empty())
                    .then(|| ItemIcon::parse(HEADHUNTER_ICON))
                    .flatten(),
                unique_name: (!prices.is_empty()).then(|| "Headhunter".to_string()),
            })
        }
    }

    async fn cached(
        uc: &TradeLinkPriceUseCase,
        link: &str,
    ) -> Result<TradeLinkPrice, TradeLinkServiceError> {
        Ok(uc.cached_many(&[link]).await?.remove(0))
    }

    struct Fixture {
        uc: TradeLinkPriceUseCase,
        trade: Arc<FakeTrade>,
        prices: Arc<MemLinkPrices>,
        events: Arc<RecordedEvents>,
    }

    impl Fixture {
        fn searches(&self) -> u32 {
            *self.trade.searches.lock().unwrap()
        }
    }

    /// Currency prices are known in `Conquerors` only.
    async fn fixture(rate_limited: bool, open: &[&str]) -> Fixture {
        let items = Arc::new(MemItems::default());
        let catalogue: Vec<PoeItem> = [
            ("divine", "Divine Orb", 300.0),
            ("chaos", "Chaos Orb", 10.0),
        ]
        .iter()
        .map(|(api, name, ex)| {
            let mut i = PoeItem::new(
                api.to_string(),
                name.to_string(),
                None,
                "currency".into(),
                String::new(),
                true,
            );
            i.update_price(Price::exalted(*ex));
            i
        })
        .collect();
        items
            .upsert_catalogue(&League::new("Conquerors").unwrap(), &catalogue)
            .await
            .unwrap();
        let trade = Arc::new(FakeTrade {
            rate_limited,
            searches: Mutex::new(0),
            priorities: Mutex::new(Vec::new()),
            queue_full: std::sync::atomic::AtomicBool::new(false),
        });
        let prices = Arc::new(MemLinkPrices::default());
        let queues = Arc::new(MemQueues::default());
        for link in open {
            queues.add_open(&League::standard(), Some("Entry"), Some(link));
        }
        let events = Arc::new(RecordedEvents::default());
        let uc = TradeLinkPriceUseCase::new(
            items,
            prices.clone(),
            trade.clone(),
            queues,
            events.clone(),
            Duration::minutes(15),
        );
        Fixture {
            uc,
            trade,
            prices,
            events,
        }
    }

    #[tokio::test]
    async fn prices_a_link_at_the_median_of_the_five_cheapest_listings() {
        let f = fixture(false, &[]).await;
        let before = cached(&f.uc, PRICED).await.unwrap();
        assert_eq!(before.problem, Some(TradeLinkProblem::NotSearched));
        assert_eq!((before.icon, before.unique_name), (None, None));
        assert_eq!(f.searches(), 0, "reading the cache never searches");

        assert!(f.uc.refresh_one(PRICED).await.unwrap());
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        let p = cached(&f.uc, PRICED).await.unwrap();
        assert_eq!(p.exalted, Some(900.0));
        assert_eq!(p.listings, 17);
        assert_eq!(p.problem, None);
        assert_eq!(p.league, Some(League::new("Conquerors").unwrap()));
        assert_eq!(
            p.icon.as_ref().map(ItemIcon::as_str),
            Some(HEADHUNTER_ICON),
            "the item's image from the cached search"
        );
        assert_eq!(p.unique_name.as_deref(), Some("Headhunter"));
    }

    #[tokio::test]
    async fn an_entry_is_priced_ahead_of_the_refresh() {
        let empty = url("Conquerors", "empty");
        let f = fixture(false, &[empty.as_str()]).await;
        f.uc.refresh_one(PRICED).await.unwrap();
        f.uc.refresh_queued().await.unwrap();
        assert_eq!(
            *f.trade.priorities.lock().unwrap(),
            [TradePriority::Interactive, TradePriority::Background]
        );
    }

    #[tokio::test]
    async fn a_full_queue_leaves_the_price_pending() {
        let f = fixture(false, &[]).await;
        f.trade
            .queue_full
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(!f.uc.refresh_one(PRICED).await.unwrap());
        assert!(
            f.prices
                .find(&TradeSearchLink::parse(PRICED).unwrap())
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn searches_are_cached_until_stale() {
        let f = fixture(false, &[]).await;
        assert!(f.uc.refresh_one(PRICED).await.unwrap());
        assert!(!f.uc.refresh_one(PRICED).await.unwrap(), "fresh");
        assert!(
            !f.uc.refresh_one(&format!("{PRICED}/live")).await.unwrap(),
            "the same search, as a live search link"
        );
        assert_eq!(f.searches(), 1);
        let link = TradeSearchLink::parse(PRICED).unwrap();
        f.prices
            .records
            .lock()
            .unwrap()
            .get_mut(&link)
            .unwrap()
            .fetched_at -= Duration::minutes(16);
        assert!(f.uc.refresh_one(PRICED).await.unwrap(), "stale");
        assert_eq!(f.searches(), 2);
    }

    #[tokio::test]
    async fn bad_links_get_a_clear_problem() {
        let f = fixture(false, &[]).await;
        let not_search = "https://poe.ninja/poe2/economy";
        assert!(!f.uc.refresh_one(not_search).await.unwrap());
        assert_eq!(
            f.searches(),
            0,
            "links that aren't searches are never searched"
        );
        assert_eq!(
            cached(&f.uc, not_search).await.unwrap().problem,
            Some(TradeLinkProblem::NotASearch)
        );

        let cases = [
            (url("Conquerors", "expired"), TradeLinkProblem::Expired),
            (url("Conquerors", "empty"), TradeLinkProblem::NoListings),
            (
                url("Conquerors", "unpriced"),
                TradeLinkProblem::NoRates {
                    league: League::new("Conquerors").unwrap(),
                },
            ),
        ];
        for (link, problem) in cases {
            assert!(f.uc.refresh_one(&link).await.unwrap(), "{link}");
            let p = cached(&f.uc, &link).await.unwrap();
            assert_eq!((p.exalted, p.problem), (None, Some(problem)), "{link}");
        }
        assert!(
            !f.uc
                .refresh_one(&url("Conquerors", "expired"))
                .await
                .unwrap(),
            "expired searches are cached too"
        );
    }

    #[tokio::test]
    async fn other_leagues_convert_with_their_own_prices_or_not_at_all() {
        let f = fixture(false, &[]).await;
        let elsewhere = url("Standard", "priced");
        assert!(f.uc.refresh_one(&elsewhere).await.unwrap());
        let p = cached(&f.uc, &elsewhere).await.unwrap();
        assert_eq!(p.exalted, None, "no Standard prices to convert with");
        assert_eq!(
            p.problem,
            Some(TradeLinkProblem::NoRates {
                league: League::standard()
            })
        );
    }

    #[tokio::test]
    async fn failed_searches_are_retried_later() {
        let f = fixture(true, &[]).await;
        assert!(!f.uc.refresh_one(PRICED).await.unwrap());
        assert_eq!(f.events.take(), Vec::new());
        assert_eq!(
            cached(&f.uc, PRICED).await.unwrap().problem,
            Some(TradeLinkProblem::NotSearched),
            "rate limits aren't stored"
        );
        let down = url("Conquerors", "down");
        let f = fixture(false, &[]).await;
        assert!(!f.uc.refresh_one(&down).await.unwrap());
        assert!(!f.uc.refresh_one(&down).await.unwrap());
        assert_eq!(f.searches(), 2, "nothing cached, so it tries again");
    }

    #[tokio::test]
    async fn refresh_queued_searches_each_stale_link_once() {
        let live = format!("{PRICED}/live");
        let empty = url("Conquerors", "empty");
        let open = [PRICED, live.as_str(), empty.as_str(), "https://poe.ninja/x"];
        let f = fixture(false, &open).await;
        assert_eq!(f.uc.refresh_queued().await.unwrap(), 2);
        assert_eq!(
            f.events.take(),
            [DomainEvent::PricesRefreshed, DomainEvent::PricesRefreshed]
        );
        assert_eq!(f.uc.refresh_queued().await.unwrap(), 0, "now fresh");
        assert_eq!(f.events.take(), Vec::new());
        assert_eq!(f.searches(), 2);
    }

    #[tokio::test]
    async fn a_pass_searches_the_longest_unsearched_first_up_to_its_limit() {
        let (empty, expired) = (url("Conquerors", "empty"), url("Conquerors", "expired"));
        let f = fixture(false, &[PRICED, empty.as_str(), expired.as_str()]).await;
        assert_eq!(f.uc.refresh_queued().await.unwrap(), 3);
        let age = |link: &str, by: poe_queue_domain::time::Duration| {
            let link = TradeSearchLink::parse(link).unwrap();
            f.prices
                .records
                .lock()
                .unwrap()
                .get_mut(&link)
                .unwrap()
                .fetched_at -= by;
        };
        age(PRICED, poe_queue_domain::time::Duration::hours(1));
        age(&expired, poe_queue_domain::time::Duration::hours(2));
        age(&empty, poe_queue_domain::time::Duration::hours(3));
        f.events.take();
        let uc = f.uc.with_sweep_limit(2);
        assert_eq!(uc.refresh_queued().await.unwrap(), 2);
        assert_eq!(
            f.events.take(),
            [DomainEvent::PricesRefreshed, DomainEvent::PricesRefreshed]
        );
        let stale = |link: &str| {
            let link = TradeSearchLink::parse(link).unwrap();
            let at = f.prices.records.lock().unwrap()[&link].fetched_at;
            now() - at > poe_queue_domain::time::Duration::minutes(15)
        };
        assert!(!stale(&empty) && !stale(&expired), "the two oldest");
        assert!(stale(PRICED), "the newest waits for the next pass");
    }

    #[tokio::test]
    async fn refresh_queued_stops_at_the_rate_limit() {
        let empty = url("Conquerors", "empty");
        let f = fixture(true, &[PRICED, empty.as_str()]).await;
        assert_eq!(f.uc.refresh_queued().await.unwrap(), 0);
        assert_eq!(f.searches(), 1);
        assert_eq!(f.events.take(), Vec::new());
    }
}
