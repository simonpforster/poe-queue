//! Prices of queue entries' trade links (ADR 0012): the median of the 5
//! cheapest instant buyout listings of the linked search, cached like 21/20
//! gem prices (ADR 0011).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::crafting::market::{BUY_PRICE_LISTINGS, typical_buy_price};
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::time::{Duration, Timestamp, now};
use poe_queue_domain::trade::TradeSearchLink;
use tracing::{info, warn};

use super::entry_icon::remember_found;
use super::trade_pricing::{self, CachedSearch, divine_rate, priced_listings};
use crate::port::inbound::trade_link::{
    PriceTradeLinks, RefreshTradeLinkPrices, TradeLinkPrice, TradeLinkProblem,
    TradeLinkServiceError,
};
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::price_history_repo::{PriceHistoryRepository, PricePoint, SeriesKey};
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::trade::{TradeError, TradeListing, TradePriority, TradeSearch};
use crate::port::outbound::trade_link_price_repo::{
    LinkSearchOutcome, TradeLinkPriceRecord, TradeLinkPriceRepository,
};
use crate::port::outbound::{RepoError, internal_from_repo};

internal_from_repo!(TradeLinkServiceError);

/// How the cached searches are reused and refreshed.
#[derive(Debug, Clone, Copy)]
pub struct RefreshPolicy {
    /// How long a search is reused before searching again.
    pub cache_for: Duration,
    /// Most searches of one scheduled refresh.
    pub sweep_limit: usize,
}

pub struct TradeLinkPriceUseCase {
    items: Arc<dyn ItemRepository>,
    prices: Arc<dyn TradeLinkPriceRepository>,
    trade: Arc<dyn TradeSearch>,
    queues: Arc<dyn QueueRepository>,
    events: Arc<dyn EventPublisher>,
    /// Where each search's outcome is also written down (ADR 0016).
    history: Arc<dyn PriceHistoryRepository>,
    /// How long a search is reused before searching again.
    cache_for: Duration,
    /// Most searches of one scheduled refresh.
    sweep_limit: usize,
}

impl TradeLinkPriceUseCase {
    pub fn new(
        items: Arc<dyn ItemRepository>,
        prices: Arc<dyn TradeLinkPriceRepository>,
        history: Arc<dyn PriceHistoryRepository>,
        trade: Arc<dyn TradeSearch>,
        queues: Arc<dyn QueueRepository>,
        events: Arc<dyn EventPublisher>,
        policy: RefreshPolicy,
    ) -> Self {
        Self {
            items,
            prices,
            trade,
            queues,
            events,
            history,
            cache_for: policy.cache_for,
            sweep_limit: policy.sweep_limit,
        }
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
        let mut market = Market::default();
        let (outcome, listings) = match found {
            Ok(found) if found.listings.is_empty() => (LinkSearchOutcome::NoListings, 0),
            // Listings in a league whose currency we have no prices for
            // would be guesses; say so instead.
            Ok(found) if self.items.last_price_update(league).await?.is_none() => {
                market.asks = cheapest_asks(&found.listings);
                (LinkSearchOutcome::NoRates, found.total)
            }
            Ok(found) => {
                let mut priced =
                    priced_listings(self.items.as_ref(), league, &found.listings).await?;
                priced.retain(|(p, _)| p.is_finite() && *p > 0.0);
                priced.sort_by(|a, b| a.0.total_cmp(&b.0));
                market.cheapest = priced.first().map(|(p, _)| *p);
                priced.truncate(BUY_PRICE_LISTINGS);
                // The median is taken from the very listings kept as asks.
                let exalted: Vec<f64> = priced.iter().map(|(p, _)| *p).collect();
                market.median = typical_buy_price(&exalted);
                market.asks = if market.median.is_some() {
                    priced.into_iter().map(|(_, l)| l).collect()
                } else {
                    cheapest_asks(&found.listings)
                };
                let outcome = if market.median.is_some() {
                    LinkSearchOutcome::Priced
                } else {
                    LinkSearchOutcome::NoRates
                };
                (outcome, found.total)
            }
            Err(TradeError::SearchExpired) => (LinkSearchOutcome::Expired, 0),
            Err(e) => return Ok(Err(e)),
        };
        let price_exalted = market.median;
        // The image before the price: once the price is saved the board draws it
        // from there, and an entry bought from then on must already have kept it.
        if let Some(icon) = &icon {
            let of_link = |url: &str| TradeSearchLink::parse(url).is_ok_and(|l| l == *link);
            let stored = remember_found(self.queues.as_ref(), link.search_id(), icon, |_, e| {
                e.trade_link().is_some_and(of_link)
            })
            .await;
            // The price is worth keeping even when the entries' image isn't stored.
            if let Err(e) = stored {
                warn!(search = link.search_id(), error = %e, "could not store a search's image on its entries");
            }
        }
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
        self.record_point(&record, market).await;
        info!(%league, search = link.search_id(), ?outcome, price = ?price_exalted, "trade link price stored");
        Ok(Ok(record))
    }

    /// The history is a side log: failing to write it must not undo a price
    /// that is already stored.
    async fn record_point(&self, record: &TradeLinkPriceRecord, market: Market) {
        let series = SeriesKey::trade_link(&record.link);
        let expired = record.outcome == LinkSearchOutcome::Expired;
        // An expired search stays expired: one point marks its end. When
        // the lookup fails, record it again rather than lose the end.
        if expired {
            match self.history.latest(&series).await {
                Ok(Some(last)) if last.outcome == LinkSearchOutcome::Expired => return,
                Ok(_) => {}
                Err(e) => {
                    warn!(error = %e, "price history unreadable, taking the search as not expired");
                }
            }
        }
        let divine_exalted = if expired || record.outcome == LinkSearchOutcome::NoRates {
            None
        } else {
            match divine_rate(self.items.as_ref(), record.link.league()).await {
                Ok(rate) => rate,
                Err(e) => {
                    warn!(error = %e, "no divine rate for the price history");
                    None
                }
            }
        };
        let point = PricePoint {
            series,
            recorded_at: record.fetched_at,
            outcome: record.outcome,
            median_exalted: market.median,
            cheapest_exalted: market.cheapest,
            total: record.listings,
            divine_exalted,
            asks: market.asks,
        };
        if let Err(e) = self.history.record(&point).await {
            warn!(search = record.link.search_id(), error = %e, "price history point not stored");
        }
    }
}

/// What a search's listings say about the market, for the history.
#[derive(Default)]
struct Market {
    median: Option<f64>,
    cheapest: Option<f64>,
    asks: Vec<TradeListing>,
}

/// The listings as the trade site ordered them, cheapest first, for points
/// that can't be converted yet.
fn cheapest_asks(listings: &[TradeListing]) -> Vec<TradeListing> {
    listings.iter().take(BUY_PRICE_LISTINGS).cloned().collect()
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
        let wanted: Vec<TradeSearchLink> = self
            .queues
            .open_trade_links()
            .await?
            .into_iter()
            .filter_map(|url| TradeSearchLink::parse(&url).ok())
            .collect();
        // The site no longer knows these; adding or editing the link
        // searches it again.
        let known = self.prices.find_many(&wanted).await?;
        let wanted = wanted.into_iter().filter(|l| {
            known
                .get(l)
                .is_none_or(|r| r.outcome != LinkSearchOutcome::Expired)
        });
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
    use crate::testing::{MemItems, MemLinkPrices, MemPriceHistory, MemQueues};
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
        queues: Arc<MemQueues>,
        uc: TradeLinkPriceUseCase,
        trade: Arc<FakeTrade>,
        prices: Arc<MemLinkPrices>,
        history: Arc<MemPriceHistory>,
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
        let kept_queues = queues.clone();
        let events = Arc::new(RecordedEvents::default());
        let history = Arc::new(MemPriceHistory::default());
        let uc = TradeLinkPriceUseCase::new(
            items,
            prices.clone(),
            history.clone(),
            trade.clone(),
            queues,
            events.clone(),
            RefreshPolicy {
                cache_for: Duration::minutes(15),
                sweep_limit: 100,
            },
        );
        Fixture {
            queues: kept_queues,
            uc,
            trade,
            prices,
            history,
            events,
        }
    }

    #[tokio::test]
    async fn the_image_is_kept_on_the_entry_before_the_price_is_saved() {
        let f = fixture(false, &[PRICED]).await;
        let id = f.queues.all_entries().await.unwrap()[0].1.id().clone();
        // The board draws the image from the saved price, so an entry bought
        // from then on must already have kept it.
        let at_save = Arc::new(Mutex::new(None));
        let (queues, seen) = (f.queues.clone(), at_save.clone());
        *f.prices.before_save.lock().unwrap() = Some(Box::new(move || {
            *seen.lock().unwrap() = Some(queues.icon_of(&id));
        }));

        assert!(f.uc.refresh_one(PRICED).await.unwrap());

        let kept = at_save.lock().unwrap().clone();
        assert_eq!(
            kept,
            Some(ItemIcon::parse(HEADHUNTER_ICON)),
            "the entry had its image when the price was saved"
        );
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

    fn points(f: &Fixture) -> Vec<PricePoint> {
        f.history.points.lock().unwrap().clone()
    }

    fn make_stale(f: &Fixture, link: &str) {
        let link = TradeSearchLink::parse(link).unwrap();
        f.prices
            .records
            .lock()
            .unwrap()
            .get_mut(&link)
            .unwrap()
            .fetched_at -= Duration::minutes(16);
    }

    fn ask(amount: f64, currency: &str) -> TradeListing {
        TradeListing {
            amount,
            currency: currency.into(),
        }
    }

    #[tokio::test]
    async fn a_priced_search_records_everything() {
        let f = fixture(false, &[]).await;
        f.uc.refresh_one(PRICED).await.unwrap();
        let [p] = points(&f).try_into().unwrap();
        assert_eq!(
            p.series,
            SeriesKey::trade_link(&TradeSearchLink::parse(PRICED).unwrap())
        );
        assert_eq!(p.outcome, LinkSearchOutcome::Priced);
        assert_eq!(p.median_exalted, Some(900.0));
        assert_eq!(p.cheapest_exalted, Some(300.0));
        assert_eq!(p.total, 17, "the site's total, not the listings fetched");
        assert_eq!(p.divine_exalted, Some(300.0));
        // In exalted 300, 600, 900, 1200, 3000; the 30 divine (9000) is the sixth.
        assert_eq!(
            p.asks,
            [
                ask(1.0, "divine"),
                ask(60.0, "chaos"),
                ask(3.0, "divine"),
                ask(1200.0, "exalted"),
                ask(300.0, "chaos"),
            ]
        );
    }

    #[tokio::test]
    async fn every_priced_search_adds_a_point_even_when_unchanged() {
        let f = fixture(false, &[]).await;
        f.uc.refresh_one(PRICED).await.unwrap();
        make_stale(&f, PRICED);
        f.uc.refresh_one(PRICED).await.unwrap();
        let points = points(&f);
        assert_eq!(points.len(), 2);
        assert_eq!(points[0].median_exalted, points[1].median_exalted);
    }

    #[tokio::test]
    async fn an_empty_search_records_that_nothing_is_listed() {
        let f = fixture(false, &[]).await;
        f.uc.refresh_one(&url("Conquerors", "empty")).await.unwrap();
        let [p] = points(&f).try_into().unwrap();
        assert_eq!(p.outcome, LinkSearchOutcome::NoListings);
        assert_eq!(
            (p.total, p.median_exalted, p.cheapest_exalted),
            (0, None, None)
        );
        assert_eq!(p.divine_exalted, Some(300.0));
        assert_eq!(p.asks, []);
    }

    #[tokio::test]
    async fn listings_without_rates_keep_their_asks_but_no_prices() {
        let f = fixture(false, &[]).await;
        f.uc.refresh_one(&url("Conquerors", "unpriced"))
            .await
            .unwrap();
        // No rates in a league the catalogue doesn't know.
        f.uc.refresh_one(&url("Nowhere", "priced")).await.unwrap();
        let points = points(&f);
        assert_eq!(points.len(), 2);
        for p in &points {
            assert_eq!(p.outcome, LinkSearchOutcome::NoRates);
            assert_eq!((p.median_exalted, p.cheapest_exalted), (None, None));
        }
        assert_eq!(points[0].asks, [ask(1.0, "annul")]);
        assert_eq!(points[0].divine_exalted, None);
        assert_eq!(
            points[1].asks.len(),
            5,
            "the first five, as the site sorted them"
        );
        assert_eq!(points[1].total, 17);
    }

    #[tokio::test]
    async fn an_expired_search_records_one_point_and_the_sweep_stops_asking() {
        let expired = url("Conquerors", "expired");
        let f = fixture(false, &[expired.as_str()]).await;
        f.uc.refresh_one(&expired).await.unwrap();
        let [p] = points(&f).try_into().unwrap();
        assert_eq!(p.outcome, LinkSearchOutcome::Expired);
        assert_eq!(
            (p.total, p.median_exalted, p.cheapest_exalted),
            (0, None, None)
        );
        assert_eq!(p.asks, []);

        make_stale(&f, &expired);
        assert_eq!(f.uc.refresh_queued().await.unwrap(), 0);
        assert_eq!(f.searches(), 1, "the sweep doesn't search it again");

        // Adding or editing the link searches it; still expired, no new point.
        assert!(f.uc.refresh_one(&expired).await.unwrap());
        assert_eq!(f.searches(), 2);
        assert_eq!(points(&f).len(), 1);
    }

    #[tokio::test]
    async fn a_link_expired_before_the_history_gets_its_end_point() {
        let expired = url("Conquerors", "expired");
        let f = fixture(false, &[]).await;
        let link = TradeSearchLink::parse(&expired).unwrap();
        f.prices.records.lock().unwrap().insert(
            link.clone(),
            TradeLinkPriceRecord {
                link,
                outcome: LinkSearchOutcome::Expired,
                price_exalted: None,
                listings: 0,
                icon: None,
                unique_name: None,
                fetched_at: now() - Duration::minutes(30),
            },
        );
        assert!(f.uc.refresh_one(&expired).await.unwrap());
        assert_eq!(points(&f).len(), 1);
        assert_eq!(points(&f)[0].divine_exalted, None, "just an end marker");
    }

    #[tokio::test]
    async fn a_search_that_stops_being_expired_continues_its_history() {
        let f = fixture(false, &[]).await;
        let link = TradeSearchLink::parse(PRICED).unwrap();
        f.prices.records.lock().unwrap().insert(
            link.clone(),
            TradeLinkPriceRecord {
                link,
                outcome: LinkSearchOutcome::Expired,
                price_exalted: None,
                listings: 0,
                icon: None,
                unique_name: None,
                fetched_at: now() - Duration::minutes(30),
            },
        );
        assert!(f.uc.refresh_one(PRICED).await.unwrap());
        let [p] = points(&f).try_into().unwrap();
        assert_eq!(p.outcome, LinkSearchOutcome::Priced);
    }

    struct BrokenHistory;
    #[async_trait]
    impl PriceHistoryRepository for BrokenHistory {
        async fn record(&self, _: &PricePoint) -> Result<(), RepoError> {
            Err(RepoError::Database("locked".into()))
        }
        async fn series(&self, _: &SeriesKey, _: Timestamp) -> Result<Vec<PricePoint>, RepoError> {
            Err(RepoError::Database("locked".into()))
        }
        async fn latest(&self, _: &SeriesKey) -> Result<Option<PricePoint>, RepoError> {
            Err(RepoError::Database("locked".into()))
        }
    }

    #[tokio::test]
    async fn a_history_failure_doesnt_undo_the_price() {
        let mut f = fixture(false, &[]).await;
        f.uc.history = Arc::new(BrokenHistory);
        assert!(f.uc.refresh_one(PRICED).await.unwrap());
        assert!(
            f.uc.refresh_one(&url("Conquerors", "expired"))
                .await
                .unwrap()
        );
        assert_eq!(cached(&f.uc, PRICED).await.unwrap().exalted, Some(900.0));
        assert_eq!(
            f.events.take(),
            [DomainEvent::PricesRefreshed, DomainEvent::PricesRefreshed],
            "each search is announced"
        );
    }

    #[tokio::test]
    async fn transient_failures_record_nothing() {
        let f = fixture(true, &[]).await;
        assert!(!f.uc.refresh_one(PRICED).await.unwrap());
        let down = url("Conquerors", "down");
        assert!(!f.uc.refresh_one(&down).await.unwrap());
        assert_eq!(points(&f).len(), 0);

        let f = fixture(false, &[]).await;
        f.trade
            .queue_full
            .store(true, std::sync::atomic::Ordering::SeqCst);
        f.uc.refresh_one(PRICED).await.unwrap();
        assert_eq!(points(&f).len(), 0);
    }

    #[tokio::test]
    async fn the_sweep_skips_searches_no_open_entry_has_but_keeps_their_history() {
        let open = url("Conquerors", "empty");
        let f = fixture(false, &[open.as_str()]).await;
        // Someone priced it by hand earlier; no open entry has it.
        f.uc.refresh_one(PRICED).await.unwrap();
        make_stale(&f, PRICED);
        f.uc.refresh_queued().await.unwrap();
        let ids: Vec<_> = points(&f)
            .iter()
            .map(|p| p.series.subject.clone())
            .collect();
        assert_eq!(
            ids,
            ["priced", "empty"],
            "only the open entry was searched again"
        );
        assert_eq!(f.searches(), 2);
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
        let (empty, unpriced) = (url("Conquerors", "empty"), url("Conquerors", "unpriced"));
        let f = fixture(false, &[PRICED, empty.as_str(), unpriced.as_str()]).await;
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
        age(&unpriced, poe_queue_domain::time::Duration::hours(2));
        age(&empty, poe_queue_domain::time::Duration::hours(3));
        f.events.take();
        let mut uc = f.uc;
        uc.sweep_limit = 2;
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
        assert!(!stale(&empty) && !stale(&unpriced), "the two oldest");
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
