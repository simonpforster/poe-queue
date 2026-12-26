use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration as StdDuration, Instant};

use async_trait::async_trait;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::item::value::Price;
use poe_queue_domain::league::League;
use poe_queue_domain::time::{Duration, now};
use tracing::{info, warn};

use crate::port::inbound::item::{
    ItemServiceError, ItemView, MIN_QUERY_LEN, RefreshPrices, RefreshReport, SearchItems,
};
use crate::port::inbound::league::QueryLeagues;
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::league_repo::{KnownLeague, LeagueRepository};
use crate::port::outbound::pricing::PricingService;
use crate::port::outbound::{RepoError, internal_from_repo};

const SEARCH_LIMIT: u32 = 20;
const RETRY_AFTER: StdDuration = StdDuration::from_secs(60);
/// `api_id` of the Divine Orb, used to show large prices in divines.
pub(crate) const DIVINE_API_ID: &str = "divine";

internal_from_repo!(ItemServiceError);

pub struct ItemUseCase {
    items: Arc<dyn ItemRepository>,
    league_store: Arc<dyn LeagueRepository>,
    leagues: Arc<dyn QueryLeagues>,
    pricing: Arc<dyn PricingService>,
    events: Arc<dyn EventPublisher>,
    stale_after: Duration,
    fetching: Mutex<HashMap<League, Arc<tokio::sync::Mutex<Option<Instant>>>>>,
}

impl ItemUseCase {
    pub fn new(
        items: Arc<dyn ItemRepository>,
        league_store: Arc<dyn LeagueRepository>,
        leagues: Arc<dyn QueryLeagues>,
        pricing: Arc<dyn PricingService>,
        events: Arc<dyn EventPublisher>,
        stale_after: Duration,
    ) -> Self {
        Self {
            items,
            league_store,
            leagues,
            pricing,
            events,
            stale_after,
            fetching: Mutex::default(),
        }
    }

    /// Store the source's league list.
    async fn sync_leagues(&self) -> Result<(), ItemServiceError> {
        let leagues: Vec<KnownLeague> = self
            .pricing
            .fetch_leagues()
            .await?
            .into_iter()
            .filter_map(|l| {
                Some(KnownLeague {
                    league: League::new(&l.name).ok()?,
                    is_current: l.is_current,
                })
            })
            .collect();
        if !leagues.is_empty() {
            self.league_store.replace_all(&leagues).await?;
        }
        Ok(())
    }

    /// Leagues that must have fresh prices: the default and every group's.
    /// Other selectable leagues are priced on demand, see `ensure_prices`.
    async fn leagues_needed(&self) -> Result<Vec<League>, ItemServiceError> {
        let mut leagues = vec![self.leagues.default_league().await];
        for l in self.league_store.in_use().await? {
            if !leagues.contains(&l) {
                leagues.push(l);
            }
        }
        Ok(leagues)
    }

    async fn is_fresh(&self, league: &League) -> Result<bool, ItemServiceError> {
        Ok(match self.items.last_price_update(league).await? {
            Some(at) => now() - at <= self.stale_after,
            None => false,
        })
    }

    /// One lock per league, so requests that find a league unpriced wait for
    /// the first one's fetch instead of each making their own.
    /// It holds the time of the last on-demand attempt, so a failing or empty
    /// source isn't asked again by every request.
    fn fetch_lock(&self, league: &League) -> Arc<tokio::sync::Mutex<Option<Instant>>> {
        self.fetching
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(league.clone())
            .or_default()
            .clone()
    }

    async fn refresh_league(&self, league: &League) -> Result<usize, ItemServiceError> {
        let catalogue = self.pricing.fetch_catalogue(league).await?;
        let items: Vec<PoeItem> = catalogue
            .into_iter()
            .map(|e| {
                let mut item = PoeItem::new(
                    e.api_id,
                    e.name,
                    e.base_type,
                    e.category,
                    e.icon_url,
                    e.is_currency,
                );
                item.set_catalogue_id(e.catalogue_id);
                if let Some(ex) = e.price_exalted.filter(|p| *p > 0.0) {
                    item.update_price(Price::exalted(ex));
                }
                item
            })
            .collect();
        let written = self.items.upsert_catalogue(league, &items).await?;
        info!(%league, items = written, "price catalogue refreshed");
        Ok(written)
    }

    /// Run before serving. Fetches the league list if none is stored yet, so
    /// the first groups get the right default league. Then, once after
    /// upgrading to per-league prices: groups and prices stored before then
    /// were in the default league of the time, so give them it.
    ///
    /// # Errors
    ///
    /// Returns [`ItemServiceError`] when the league store fails.
    pub async fn prepare_leagues(&self) -> Result<(), ItemServiceError> {
        let unassigned = self.league_store.has_unassigned().await?;
        if (unassigned || self.league_store.list().await?.is_empty())
            && let Err(e) = self.sync_leagues().await
        {
            warn!(error = %e, "could not fetch leagues; using the configured or fallback league");
        }
        if unassigned {
            self.assign_unassigned().await?;
        }
        Ok(())
    }

    /// Give rows from before leagues the default league, once it's known:
    /// guessing Standard would mislabel prices from the challenge league.
    async fn assign_unassigned(&self) -> Result<(), ItemServiceError> {
        if !self.league_store.has_unassigned().await? {
            return Ok(());
        }
        let Some(league) = self.leagues.known_default().await else {
            warn!("default league unknown; will assign existing groups one after the next refresh");
            return Ok(());
        };
        let rows = self.league_store.assign_unassigned(&league).await?;
        info!(%league, rows, "assigned a league to groups and prices from before leagues");
        Ok(())
    }
}

/// Exalted Orbs per Divine Orb in `league`, from the cached Divine Orb price.
pub(crate) async fn divine_rate(
    items: &dyn ItemRepository,
    league: &League,
) -> Result<Option<f64>, RepoError> {
    Ok(items
        .find_by_api_id(league, DIVINE_API_ID)
        .await?
        .and_then(|d| d.current_price().map(|p| p.amount))
        .filter(|rate| rate.is_finite() && *rate > 0.0))
}

pub(crate) fn item_view(
    item: &PoeItem,
    divine_rate: Option<f64>,
    stale_after: Duration,
) -> ItemView {
    // A price that isn't a sensible number (a damaged row) is no price at all.
    let price_exalted = item
        .current_price()
        .map(|p| p.amount)
        .filter(|a| a.is_finite() && *a >= 0.0);
    ItemView {
        id: item.id().clone(),
        name: item.name().to_string(),
        base_type: item.base_type().map(str::to_string),
        category: item.category().to_string(),
        icon_url: item.icon_url().to_string(),
        price_exalted,
        price_divine: price_exalted
            .zip(divine_rate)
            .map(|(ex, rate)| ex / rate)
            .filter(|d| d.is_finite()),
        price_updated_at: item.last_price_update().copied(),
        price_stale: item.is_price_stale(stale_after),
    }
}

#[async_trait]
impl SearchItems for ItemUseCase {
    async fn search(
        &self,
        league: &League,
        query: &str,
    ) -> Result<Vec<ItemView>, ItemServiceError> {
        let query = query.trim();
        if query.chars().count() < MIN_QUERY_LEN {
            return Ok(vec![]);
        }
        let items = self.items.search(league, query, SEARCH_LIMIT).await?;
        let rate = divine_rate(self.items.as_ref(), league).await?;
        Ok(items
            .iter()
            .map(|i| item_view(i, rate, self.stale_after))
            .collect())
    }
}

#[async_trait]
impl RefreshPrices for ItemUseCase {
    async fn needs_refresh(&self) -> Result<bool, ItemServiceError> {
        // Fresh prices from before migration 019 have no ids, so refresh once. Only
        // when none has one: items PoE2 Scout sends without an id stay NULL for good.
        if self.items.lacks_catalogue_ids().await? {
            return Ok(true);
        }
        for league in self.leagues_needed().await? {
            if !self.is_fresh(&league).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn refresh(&self) -> Result<RefreshReport, ItemServiceError> {
        // A failed league list keeps the last one; prices can still refresh.
        match self.sync_leagues().await {
            Ok(()) => self.assign_unassigned().await?,
            Err(e) => warn!(error = %e, "league list refresh failed; keeping the stored list"),
        }
        let mut items = 0;
        let mut last_error = None;
        for league in self.leagues_needed().await? {
            match self.refresh_league(&league).await {
                Ok(n) => items += n,
                Err(e) => {
                    warn!(%league, error = %e, "price refresh failed for league");
                    last_error = Some(e);
                }
            }
        }
        if items == 0
            && let Some(e) = last_error
        {
            return Err(e);
        }
        self.events.publish(DomainEvent::PricesRefreshed);
        Ok(RefreshReport { items })
    }

    async fn ensure_prices(&self, league: &League) -> Result<(), ItemServiceError> {
        if self.is_fresh(league).await? {
            return Ok(());
        }
        let lock = self.fetch_lock(league);
        let mut last_attempt = lock.lock().await;
        // Whoever held the lock may have just fetched it.
        if self.is_fresh(league).await? || last_attempt.is_some_and(|at| at.elapsed() < RETRY_AFTER)
        {
            return Ok(());
        }
        *last_attempt = Some(Instant::now());
        self.refresh_league(league).await?;
        self.events.publish(DomainEvent::PricesRefreshed);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::outbound::events::RecordedEvents;
    use crate::port::outbound::item_repo::ItemRepository;
    use crate::port::outbound::pricing::{ExternalLeague, PricingError};
    use crate::testing::{FakePricing, MemItems, MemLeagues, external as ext};
    use crate::usecase::league::LeagueUseCase;

    fn l(name: &str) -> League {
        League::new(name).unwrap()
    }

    fn leagues() -> Vec<ExternalLeague> {
        ["Conquerors", "HC Conquerors", "Standard"]
            .iter()
            .map(|n| ExternalLeague {
                name: n.to_string(),
                is_current: !n.starts_with('S'),
            })
            .collect()
    }

    struct Fixture {
        uc: ItemUseCase,
        items: Arc<MemItems>,
        leagues: Arc<MemLeagues>,
        events: Arc<RecordedEvents>,
    }

    fn setup(pricing: FakePricing) -> Fixture {
        let items = Arc::new(MemItems::default());
        let leagues = Arc::new(MemLeagues::default());
        let events = Arc::new(RecordedEvents::default());
        let uc = ItemUseCase::new(
            items.clone(),
            leagues.clone(),
            Arc::new(LeagueUseCase::new(leagues.clone(), None)),
            Arc::new(pricing),
            events.clone(),
            Duration::minutes(60),
        );
        Fixture {
            uc,
            items,
            leagues,
            events,
        }
    }

    fn pricing(
        catalogues: &[(
            &str,
            Vec<crate::port::outbound::pricing::ExternalPricedItem>,
        )],
    ) -> FakePricing {
        FakePricing {
            leagues: Ok(leagues()),
            catalogues: catalogues
                .iter()
                .map(|(l, c)| (l.to_string(), c.clone()))
                .collect::<HashMap<_, _>>(),
        }
    }

    #[tokio::test]
    async fn refresh_then_search_converts_to_divines() {
        let f = setup(pricing(&[(
            "Conquerors",
            vec![
                with_id(ext("divine", "Divine Orb", Some(300.0)), 1),
                ext(
                    "unique/Headhunter Heavy Belt",
                    "Headhunter",
                    Some(120_000.0),
                ),
                ext("unique/Unpriced", "Unpriced Thing", Some(0.0)),
            ],
        )]));
        assert!(f.uc.needs_refresh().await.unwrap());
        assert_eq!(f.uc.refresh().await.unwrap().items, 3);
        assert!(!f.uc.needs_refresh().await.unwrap());
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);

        let league = l("Conquerors");
        let hits = f.uc.search(&league, "  head ").await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].price_exalted, Some(120_000.0));
        assert_eq!(hits[0].price_divine, Some(400.0));
        assert!(!hits[0].price_stale);

        let unpriced = f.uc.search(&league, "unpriced").await.unwrap();
        assert_eq!(unpriced[0].price_exalted, None);
        assert!(unpriced[0].price_stale);
    }

    fn with_id(
        mut e: crate::port::outbound::pricing::ExternalPricedItem,
        id: i64,
    ) -> crate::port::outbound::pricing::ExternalPricedItem {
        e.catalogue_id = Some(id);
        e
    }

    #[tokio::test]
    async fn fresh_prices_without_any_catalogue_id_need_a_refresh() {
        let f = setup(pricing(&[(
            "Conquerors",
            vec![with_id(ext("divine", "Divine Orb", Some(300.0)), 1)],
        )]));
        // What the database holds after migration 019: fresh prices, no ids.
        f.items
            .upsert_catalogue(
                &l("Conquerors"),
                &[PoeItem::new(
                    "divine".into(),
                    "Divine Orb".into(),
                    None,
                    "currency".into(),
                    String::new(),
                    true,
                )],
            )
            .await
            .unwrap();
        assert!(f.items.lacks_catalogue_ids().await.unwrap());
        assert!(f.uc.needs_refresh().await.unwrap());
        f.uc.refresh().await.unwrap();
        assert!(!f.uc.needs_refresh().await.unwrap());
    }

    #[tokio::test]
    async fn an_item_that_keeps_no_catalogue_id_does_not_force_a_refresh() {
        let f = setup(pricing(&[(
            "Conquerors",
            vec![
                with_id(ext("divine", "Divine Orb", Some(300.0)), 1),
                ext("unique/No Id", "No Id", Some(5.0)),
            ],
        )]));
        f.uc.refresh().await.unwrap();
        assert!(!f.items.lacks_catalogue_ids().await.unwrap());
        assert!(!f.uc.needs_refresh().await.unwrap());
    }

    #[tokio::test]
    async fn prices_are_kept_per_league() {
        let f = setup(pricing(&[
            ("Conquerors", vec![ext("chaos", "Chaos Orb", Some(10.0))]),
            ("Standard", vec![ext("chaos", "Chaos Orb", Some(2.0))]),
        ]));
        *f.leagues.in_use.lock().unwrap() = vec![l("Standard")];
        f.uc.refresh().await.unwrap();
        let price = |league: &'static str| {
            let uc = &f.uc;
            async move { uc.search(&l(league), "chaos").await.unwrap()[0].price_exalted }
        };
        assert_eq!(price("Conquerors").await, Some(10.0));
        assert_eq!(price("Standard").await, Some(2.0));
        assert_eq!(price("HC Conquerors").await, None, "not priced yet");
    }

    #[tokio::test]
    async fn ensure_prices_fetches_a_league_once() {
        let f = setup(pricing(&[(
            "Standard",
            vec![ext("chaos", "Chaos Orb", Some(2.0))],
        )]));
        let standard = l("Standard");
        f.uc.ensure_prices(&standard).await.unwrap();
        assert!(
            f.items
                .last_price_update(&standard)
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        f.uc.ensure_prices(&standard).await.unwrap();
        assert!(f.events.take().is_empty(), "already priced");
    }

    #[tokio::test]
    async fn refresh_prices_only_the_default_and_the_groups_leagues() {
        let chaos = || vec![ext("chaos", "Chaos Orb", Some(1.0))];
        let f = setup(pricing(&[
            ("Conquerors", chaos()),
            ("HC Conquerors", chaos()),
            ("Standard", chaos()),
        ]));
        f.uc.refresh().await.unwrap();
        let priced = |league: &'static str| {
            let items = f.items.clone();
            async move { items.last_price_update(&l(league)).await.unwrap().is_some() }
        };
        assert!(priced("Conquerors").await, "default");
        assert!(!priced("HC Conquerors").await);
        assert!(!priced("Standard").await);

        *f.leagues.in_use.lock().unwrap() = vec![l("Standard")];
        f.uc.refresh().await.unwrap();
        assert!(priced("Standard").await, "a group's league");
        assert!(!priced("HC Conquerors").await);
    }

    async fn price_in_the_past(f: &Fixture, league: &League, age: Duration) {
        let item = PoeItem::reconstitute(poe_queue_domain::item::entity::PoeItemRecord {
            id: poe_queue_domain::item::value::PoeItemId::new(),
            api_id: "chaos".into(),
            name: "Chaos Orb".into(),
            base_type: None,
            category: "currency".into(),
            icon_url: String::new(),
            current_price: Some(Price::exalted(1.0)),
            is_currency: true,
            last_price_update: Some(now() - age),
            cached_at: now(),
            catalogue_id: None,
        });
        f.items.upsert_catalogue(league, &[item]).await.unwrap();
    }

    #[tokio::test]
    async fn ensure_prices_refills_a_stale_league_and_leaves_a_fresh_one() {
        let f = setup(pricing(&[(
            "Standard",
            vec![ext("chaos", "Chaos Orb", Some(2.0))],
        )]));
        let standard = l("Standard");
        price_in_the_past(&f, &standard, Duration::minutes(10)).await;
        f.uc.ensure_prices(&standard).await.unwrap();
        assert!(f.events.take().is_empty(), "fresh enough");
        assert_eq!(
            f.uc.search(&standard, "chaos").await.unwrap()[0].price_exalted,
            Some(1.0)
        );

        price_in_the_past(&f, &standard, Duration::hours(2)).await;
        f.uc.ensure_prices(&standard).await.unwrap();
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        assert_eq!(
            f.uc.search(&standard, "chaos").await.unwrap()[0].price_exalted,
            Some(2.0)
        );
    }

    struct CountingPricing(FakePricing, std::sync::atomic::AtomicUsize);

    #[async_trait::async_trait]
    impl crate::port::outbound::pricing::PricingService for CountingPricing {
        async fn fetch_leagues(&self) -> Result<Vec<ExternalLeague>, PricingError> {
            self.0.fetch_leagues().await
        }
        async fn fetch_catalogue(
            &self,
            league: &League,
        ) -> Result<Vec<crate::port::outbound::pricing::ExternalPricedItem>, PricingError> {
            self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::task::yield_now().await;
            self.0.fetch_catalogue(league).await
        }
    }

    #[tokio::test]
    async fn concurrent_ensure_prices_share_one_fetch() {
        let counting = Arc::new(CountingPricing(
            pricing(&[("Standard", vec![ext("chaos", "Chaos Orb", Some(2.0))])]),
            0.into(),
        ));
        let items = Arc::new(MemItems::default());
        let leagues = Arc::new(MemLeagues::default());
        let uc = ItemUseCase::new(
            items,
            leagues.clone(),
            Arc::new(LeagueUseCase::new(leagues, None)),
            counting.clone(),
            Arc::new(RecordedEvents::default()),
            Duration::minutes(60),
        );
        let standard = l("Standard");
        let (a, b, c) = tokio::join!(
            uc.ensure_prices(&standard),
            uc.ensure_prices(&standard),
            uc.ensure_prices(&standard)
        );
        a.unwrap();
        b.unwrap();
        c.unwrap();
        assert_eq!(counting.1.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_failed_fetch_is_not_retried_at_once() {
        let counting = Arc::new(CountingPricing(pricing(&[]), 0.into()));
        let leagues = Arc::new(MemLeagues::default());
        let uc = ItemUseCase::new(
            Arc::new(MemItems::default()),
            leagues.clone(),
            Arc::new(LeagueUseCase::new(leagues, None)),
            counting.clone(),
            Arc::new(RecordedEvents::default()),
            Duration::minutes(60),
        );
        let standard = l("Standard");
        assert!(uc.ensure_prices(&standard).await.is_err());
        uc.ensure_prices(&standard).await.unwrap();
        assert_eq!(counting.1.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn short_queries_return_nothing() {
        let f = setup(pricing(&[(
            "Conquerors",
            vec![ext("divine", "Divine Orb", Some(1.0))],
        )]));
        f.uc.refresh().await.unwrap();
        let league = l("Conquerors");
        assert_eq!(f.uc.search(&league, "d").await.unwrap(), Vec::new());
        assert_eq!(f.uc.search(&league, "   ").await.unwrap(), Vec::new());
    }

    #[tokio::test]
    async fn refresh_keeps_item_ids_stable() {
        let f = setup(pricing(&[(
            "Conquerors",
            vec![ext("divine", "Divine Orb", Some(1.0))],
        )]));
        let league = l("Conquerors");
        f.uc.refresh().await.unwrap();
        let first = f
            .items
            .find_by_api_id(&league, "divine")
            .await
            .unwrap()
            .unwrap();
        f.uc.refresh().await.unwrap();
        let second = f
            .items
            .find_by_api_id(&league, "divine")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first.id(), second.id());
    }

    #[tokio::test]
    async fn source_outage_is_reported_and_cache_untouched() {
        let f = setup(FakePricing {
            leagues: Err(()),
            catalogues: HashMap::new(),
        });
        assert!(matches!(
            f.uc.refresh().await,
            Err(ItemServiceError::Pricing(PricingError::Unavailable(_)))
        ));
        assert!(
            f.items
                .last_price_update(&League::standard())
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(f.events.take(), Vec::new());
    }

    #[tokio::test]
    async fn rows_from_before_leagues_get_the_current_league() {
        let f = setup(pricing(&[]));
        *f.leagues.unassigned.lock().unwrap() = true;
        f.uc.prepare_leagues().await.unwrap();
        assert_eq!(*f.leagues.assigned.lock().unwrap(), Some(l("Conquerors")));
    }

    #[tokio::test]
    async fn rows_from_before_leagues_wait_until_the_league_is_known() {
        let mut down = pricing(&[("Conquerors", vec![ext("chaos", "Chaos Orb", Some(1.0))])]);
        down.leagues = Err(());
        let f = setup(down);
        *f.leagues.unassigned.lock().unwrap() = true;
        f.uc.prepare_leagues().await.unwrap();
        assert_eq!(*f.leagues.assigned.lock().unwrap(), None, "not guessed");
    }

    #[test]
    fn a_price_that_is_not_finite_is_no_price() {
        let priced = |amount: f64| {
            let mut item = PoeItem::new(
                "a".into(),
                "Thing".into(),
                None,
                "currency".into(),
                String::new(),
                false,
            );
            item.update_price(Price::exalted(amount));
            item_view(&item, Some(300.0), Duration::hours(1))
        };
        for bad in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            let v = priced(bad);
            assert_eq!((v.price_exalted, v.price_divine), (None, None), "{bad}");
        }
        assert_eq!(priced(600.0).price_divine, Some(2.0));
    }
}
