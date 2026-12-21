//! Prices of queue entries' trade links (ADR 0012): the median of the 5
//! cheapest instant buyout listings of the linked search, cached like 21/20
//! gem prices (ADR 0011).

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use poe_queue_domain::crafting::gem::typical_buy_price;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::league::League;
use poe_queue_domain::trade::TradeSearchLink;
use tracing::{info, warn};

use super::entry_icon::remember_found;
use crate::port::inbound::trade_link::{
    PriceTradeLinks, RefreshTradeLinkPrices, TradeLinkPrice, TradeLinkProblem,
    TradeLinkServiceError,
};
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::trade::{TradeError, TradeSearch};
use crate::port::outbound::trade_link_price_repo::{
    LinkSearchOutcome, TradeLinkPriceRecord, TradeLinkPriceRepository,
};
use crate::port::outbound::RepoError;

/// Trade prices in exalted need no conversion.
const EXALTED: &str = "exalted";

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
        }
    }

    async fn is_fresh(&self, link: &TradeSearchLink) -> Result<bool, RepoError> {
        Ok(self
            .prices
            .find(link)
            .await?
            .is_some_and(|r| Utc::now() - r.fetched_at <= self.cache_for))
    }

    /// Exalted per unit of a trade currency in `league`, from the catalogue.
    async fn exalted_per(&self, league: &League, currency: &str) -> Result<Option<f64>, RepoError> {
        if currency == EXALTED {
            return Ok(Some(1.0));
        }
        Ok(self
            .items
            .find_by_api_id(league, currency)
            .await?
            .and_then(|i| i.current_price().map(|p| p.amount))
            .filter(|r| *r > 0.0))
    }

    /// Search trade and store the outcome. Transient failures (rate limits,
    /// the site being down) aren't stored, so the next refresh tries again.
    async fn search(
        &self,
        link: &TradeSearchLink,
    ) -> Result<Result<TradeLinkPriceRecord, TradeError>, RepoError> {
        let league = link.league();
        let found = self.trade.link_listings(link).await;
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
                let mut asking = Vec::with_capacity(found.listings.len());
                for l in &found.listings {
                    match self.exalted_per(league, &l.currency).await? {
                        Some(rate) => asking.push(l.amount * rate),
                        None => {
                            warn!(currency = %l.currency, "skipping a listing in an unpriced currency")
                        }
                    }
                }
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
            fetched_at: Utc::now(),
        };
        self.prices.save(&record).await?;
        if let Some(icon) = &record.icon {
            let of_link = |url: &str| TradeSearchLink::parse(url).is_ok_and(|l| l == record.link);
            remember_found(self.queues.as_ref(), icon, |_, e| {
                e.trade_link().is_some_and(of_link)
            })
            .await?;
        }
        info!(%league, search = link.search_id(), ?outcome, price = ?price_exalted, "trade link price stored");
        Ok(Ok(record))
    }
}

#[async_trait]
impl PriceTradeLinks for TradeLinkPriceUseCase {
    async fn cached(&self, link: &str) -> Result<TradeLinkPrice, TradeLinkServiceError> {
        let Ok(link) = TradeSearchLink::parse(link) else {
            return Ok(TradeLinkPrice {
                league: None,
                exalted: None,
                listings: 0,
                fetched_at: None,
                icon: None,
                category: None,
                unique_name: None,
                problem: Some(TradeLinkProblem::NotASearch),
            });
        };
        let record = self.prices.find(&link).await?;
        let league = link.league().clone();
        let problem = match record.as_ref().map(|r| r.outcome) {
            None => Some(TradeLinkProblem::NotSearched),
            Some(LinkSearchOutcome::Priced) => None,
            Some(LinkSearchOutcome::NoListings) => Some(TradeLinkProblem::NoListings),
            Some(LinkSearchOutcome::Expired) => Some(TradeLinkProblem::Expired),
            Some(LinkSearchOutcome::NoRates) => Some(TradeLinkProblem::NoRates {
                league: league.clone(),
            }),
        };
        let exalted = record.as_ref().and_then(|r| r.price_exalted);
        Ok(TradeLinkPrice {
            league: Some(league),
            problem: problem.or(exalted.is_none().then_some(TradeLinkProblem::NoListings)),
            exalted,
            listings: record.as_ref().map_or(0, |r| r.listings),
            icon: record.as_ref().and_then(|r| r.icon.clone()),
            category: self.trade.link_category(&link),
            unique_name: record.as_ref().and_then(|r| r.unique_name.clone()),
            fetched_at: record.map(|r| r.fetched_at),
        })
    }
}

#[async_trait]
impl RefreshTradeLinkPrices for TradeLinkPriceUseCase {
    async fn refresh_one(&self, link: &str) -> Result<bool, TradeLinkServiceError> {
        let Ok(link) = TradeSearchLink::parse(link) else {
            return Ok(false);
        };
        if self.is_fresh(&link).await? {
            return Ok(false);
        }
        match self.search(&link).await? {
            Ok(_) => {
                self.events.publish(DomainEvent::PricesRefreshed);
                Ok(true)
            }
            Err(e) => {
                warn!(search = link.search_id(), error = %e, "trade link search failed");
                Ok(false)
            }
        }
    }

    async fn refresh_queued(&self) -> Result<usize, TradeLinkServiceError> {
        let mut seen = HashSet::new();
        let mut searched = 0;
        for url in self.queues.open_trade_links().await? {
            let Ok(link) = TradeSearchLink::parse(&url) else {
                continue;
            };
            if !seen.insert(link.clone()) || self.is_fresh(&link).await? {
                continue;
            }
            match self.search(&link).await? {
                Ok(_) => searched += 1,
                Err(TradeError::RateLimited { retry_after_secs }) => {
                    info!(
                        retry_after_secs,
                        "trade rate limit reached; other links wait for the next refresh"
                    );
                    break;
                }
                Err(e) => warn!(search = link.search_id(), error = %e, "trade link search failed"),
            }
        }
        if searched > 0 {
            self.events.publish(DomainEvent::PricesRefreshed);
        }
        Ok(searched)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use poe_queue_domain::crafting::gem::GemTarget;
    use poe_queue_domain::group::value::GroupId;
    use poe_queue_domain::item::category::ItemCategory;
    use poe_queue_domain::item::entity::PoeItem;
    use poe_queue_domain::item::value::Price;
    use poe_queue_domain::queue::aggregate::GroupQueue;
    use poe_queue_domain::queue::entity::QueueItem;
    use poe_queue_domain::queue::value::QueueItemId;

    use super::*;
    use crate::port::outbound::events::RecordedEvents;
    use crate::port::outbound::trade::{GemListings, SearchListings, TradeListing};
    use crate::testing::MemItems;
    use poe_queue_domain::item::icon::ItemIcon;

    const PRICED: &str = "https://www.pathofexile.com/trade2/search/poe2/Conquerors/priced";
    const HEADHUNTER_ICON: &str = "https://web.poecdn.com/gen/image/Headhunter.png";

    fn url(league: &str, id: &str) -> String {
        format!("https://www.pathofexile.com/trade2/search/poe2/{league}/{id}")
    }

    #[derive(Default)]
    struct MemLinkPrices(Mutex<HashMap<TradeSearchLink, TradeLinkPriceRecord>>);
    #[async_trait]
    impl TradeLinkPriceRepository for MemLinkPrices {
        async fn find(
            &self,
            link: &TradeSearchLink,
        ) -> Result<Option<TradeLinkPriceRecord>, RepoError> {
            Ok(self.0.lock().unwrap().get(link).cloned())
        }
        async fn save(&self, r: &TradeLinkPriceRecord) -> Result<(), RepoError> {
            self.0.lock().unwrap().insert(r.link.clone(), r.clone());
            Ok(())
        }
    }

    /// Answers by search id and counts searches.
    struct FakeTrade {
        rate_limited: bool,
        searches: Mutex<u32>,
    }
    #[async_trait]
    impl TradeSearch for FakeTrade {
        async fn gem_listings(&self, _: &League, _: &GemTarget) -> Result<GemListings, TradeError> {
            unreachable!("trade links don't search gems")
        }
        fn link_category(&self, _: &TradeSearchLink) -> Option<ItemCategory> {
            Some(ItemCategory::Belt)
        }
        async fn link_listings(
            &self,
            link: &TradeSearchLink,
        ) -> Result<SearchListings, TradeError> {
            *self.searches.lock().unwrap() += 1;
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
                total: prices.len() as u32 + 10,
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

    struct OpenLinks(Vec<String>);
    #[async_trait]
    impl QueueRepository for OpenLinks {
        async fn load(&self, _: &GroupId) -> Result<Vec<QueueItem>, RepoError> {
            Ok(vec![])
        }
        async fn save(&self, _: &GroupQueue) -> Result<(), RepoError> {
            Ok(())
        }
        async fn open_custom_names(&self) -> Result<Vec<(League, String)>, RepoError> {
            Ok(vec![])
        }
        async fn all_entries(&self) -> Result<Vec<(League, QueueItem)>, RepoError> {
            Ok(vec![])
        }
        async fn remember_icons(&self, _: &[(QueueItemId, ItemIcon)]) -> Result<(), RepoError> {
            Ok(())
        }
        async fn open_trade_links(&self) -> Result<Vec<String>, RepoError> {
            Ok(self.0.clone())
        }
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
        });
        let prices = Arc::new(MemLinkPrices::default());
        let events = Arc::new(RecordedEvents::default());
        let uc = TradeLinkPriceUseCase::new(
            items,
            prices.clone(),
            trade.clone(),
            Arc::new(OpenLinks(open.iter().map(|s| s.to_string()).collect())),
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
        let before = f.uc.cached(PRICED).await.unwrap();
        assert_eq!(before.problem, Some(TradeLinkProblem::NotSearched));
        assert_eq!((before.icon, before.unique_name), (None, None));
        assert_eq!(f.searches(), 0, "reading the cache never searches");

        assert!(f.uc.refresh_one(PRICED).await.unwrap());
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        let p = f.uc.cached(PRICED).await.unwrap();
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
            .0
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
            f.uc.cached(not_search).await.unwrap().problem,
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
            let p = f.uc.cached(&link).await.unwrap();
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
        let p = f.uc.cached(&elsewhere).await.unwrap();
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
        assert!(f.events.take().is_empty());
        assert_eq!(
            f.uc.cached(PRICED).await.unwrap().problem,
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
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        assert_eq!(f.uc.refresh_queued().await.unwrap(), 0, "now fresh");
        assert!(f.events.take().is_empty());
        assert_eq!(f.searches(), 2);
    }

    #[tokio::test]
    async fn refresh_queued_stops_at_the_rate_limit() {
        let empty = url("Conquerors", "empty");
        let f = fixture(true, &[PRICED, empty.as_str()]).await;
        assert_eq!(f.uc.refresh_queued().await.unwrap(), 0);
        assert_eq!(f.searches(), 1);
        assert!(f.events.take().is_empty());
    }
}
