//! Craft versus buy for 21/20 gems (ADR 0011): craft inputs from the price
//! catalogue, the buy price from cached trade searches.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use poe_queue_domain::crafting::gem::{
    typical_buy_price, CorruptionRecipe, CraftInputPrices, GemTarget, Verdict,
};
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::league::League;
use tracing::{info, warn};

use super::entry_icon::remember_found;
use super::item::divine_rate;
use crate::port::inbound::crafting::{
    BuyPrice, CompareGemCraft, CraftInput, CraftServiceError, GemCraftView, RefreshGemPrices,
    TradeLookup, TradeProblem,
};
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::gem_price_repo::{GemPriceRecord, GemPriceRepository};
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::trade::{TradeError, TradeSearch};
use crate::port::outbound::RepoError;

/// Catalogue keys of the currency the recipe uses.
const GEMCUTTERS_PRISM: &str = "gcp";
const PERFECT_JEWELLERS_ORB: &str = "perfect-jewellers-orb";
const VAAL_ORB: &str = "vaal";
/// Trade prices in exalted need no conversion.
const EXALTED: &str = "exalted";
/// How long an unknown gem's record outlives its last search. Gems still
/// queued are searched again long before this.
const UNKNOWN_KEPT_FOR: Duration = Duration::days(1);

impl From<RepoError> for CraftServiceError {
    fn from(e: RepoError) -> Self {
        CraftServiceError::Internal(e.to_string())
    }
}

pub struct GemCraftUseCase {
    items: Arc<dyn ItemRepository>,
    gem_prices: Arc<dyn GemPriceRepository>,
    trade: Arc<dyn TradeSearch>,
    queues: Arc<dyn QueueRepository>,
    events: Arc<dyn EventPublisher>,
    /// How long a trade search is reused before searching again.
    cache_for: Duration,
    recipe: CorruptionRecipe,
}

impl GemCraftUseCase {
    pub fn new(
        items: Arc<dyn ItemRepository>,
        gem_prices: Arc<dyn GemPriceRepository>,
        trade: Arc<dyn TradeSearch>,
        queues: Arc<dyn QueueRepository>,
        events: Arc<dyn EventPublisher>,
        cache_for: Duration,
    ) -> Self {
        Self {
            items,
            gem_prices,
            trade,
            queues,
            events,
            cache_for,
            recipe: CorruptionRecipe::LEVEL_21,
        }
    }

    fn is_fresh(&self, record: &GemPriceRecord) -> bool {
        Utc::now() - record.fetched_at <= self.cache_for
    }

    async fn fresh_record(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<Option<GemPriceRecord>, RepoError> {
        Ok(self
            .gem_prices
            .find(league, target)
            .await?
            .filter(|r| self.is_fresh(r)))
    }

    /// Exalted per unit of a trade currency, from the catalogue.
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

    async fn unit_price(
        &self,
        league: &League,
        api_id: &str,
    ) -> Result<Option<(String, f64)>, RepoError> {
        Ok(self
            .items
            .find_by_api_id(league, api_id)
            .await?
            .and_then(|i| {
                let price = i.current_price().map(|p| p.amount).filter(|p| *p > 0.0)?;
                Some((i.name().to_string(), price))
            }))
    }

    /// Search trade without storing the result. An unknown gem gives a record
    /// that says so.
    async fn search(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<Result<GemPriceRecord, TradeError>, CraftServiceError> {
        let record = match self.trade.gem_listings(league, target).await {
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
                GemPriceRecord {
                    league: league.clone(),
                    target: GemTarget::new(&found.name).unwrap_or_else(|_| target.clone()),
                    known: true,
                    kind: found.kind,
                    price_exalted: typical_buy_price(&asking),
                    listings: found.total,
                    search_url: found.search_url,
                    icon: found.icon,
                    fetched_at: Utc::now(),
                }
            }
            Err(TradeError::UnknownGem) => GemPriceRecord {
                league: league.clone(),
                target: target.clone(),
                known: false,
                kind: None,
                price_exalted: None,
                listings: 0,
                search_url: String::new(),
                icon: None,
                fetched_at: Utc::now(),
            },
            Err(e) => return Ok(Err(e)),
        };
        Ok(Ok(record))
    }

    /// Store a search for `target`, and its image on the entries for it.
    async fn store(
        &self,
        target: &GemTarget,
        record: &GemPriceRecord,
    ) -> Result<(), CraftServiceError> {
        self.gem_prices.save(record).await?;
        if let Some(icon) = &record.icon {
            remember_found(self.queues.as_ref(), icon, |in_league, e| {
                *in_league == record.league
                    && e.custom_name()
                        .and_then(GemTarget::from_entry_name)
                        .is_some_and(|t| t.key() == target.key())
            })
            .await?;
        }
        info!(league = %record.league, gem = %record.target, price = ?record.price_exalted, "gem trade price stored");
        Ok(())
    }

    /// Search for a gem in someone's queue and store the outcome, unknown
    /// gems included, so the queue can say so.
    async fn search_and_store(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<Result<(), TradeError>, CraftServiceError> {
        match self.search(league, target).await? {
            Ok(record) => Ok(Ok(self.store(target, &record).await?)),
            Err(e) => Ok(Err(e)),
        }
    }

    async fn inputs(
        &self,
        league: &League,
        record: Option<&GemPriceRecord>,
    ) -> Result<(Vec<CraftInput>, Option<CraftInputPrices>), RepoError> {
        let kind = record.and_then(|r| r.kind).unwrap_or_default();
        let r = self.recipe;
        let attempts = 1.0 / r.success_chance;
        let wanted = [
            (kind.uncut_api_id(r.base_level), attempts),
            (GEMCUTTERS_PRISM.to_string(), attempts * f64::from(r.prisms)),
            (PERFECT_JEWELLERS_ORB.to_string(), attempts),
            (VAAL_ORB.to_string(), attempts),
            (kind.uncut_api_id(r.final_level), 1.0),
        ];
        let mut inputs = Vec::with_capacity(wanted.len());
        for (api_id, quantity) in wanted {
            let found = self.unit_price(league, &api_id).await?;
            inputs.push(CraftInput {
                name: found.as_ref().map(|(n, _)| n.clone()).unwrap_or(api_id),
                quantity,
                unit_exalted: found.map(|(_, p)| p),
            });
        }
        let unit = |i: usize| inputs[i].unit_exalted;
        let prices = (|| {
            Some(CraftInputPrices {
                base_gem: unit(0)?,
                gemcutters_prism: unit(1)?,
                perfect_jewellers_orb: unit(2)?,
                vaal_orb: unit(3)?,
                final_gem: unit(4)?,
            })
        })();
        Ok((inputs, prices))
    }
}

#[async_trait]
impl CompareGemCraft for GemCraftUseCase {
    async fn compare(
        &self,
        league: &League,
        target: &GemTarget,
        lookup: TradeLookup,
    ) -> Result<GemCraftView, CraftServiceError> {
        let mut record = self.gem_prices.find(league, target).await?;
        let mut problem = None;
        let stale = record.as_ref().is_none_or(|r| !self.is_fresh(r));
        if stale && lookup == TradeLookup::IfStale {
            match self.search(league, target).await? {
                Ok(mut r) => {
                    // Anyone can ask for any name, so a made-up one must not
                    // add a row.
                    if r.known || record.is_some() {
                        self.store(target, &r).await?;
                    }
                    // The cache keeps the last image when a search has none.
                    r.icon = r.icon.or(record.and_then(|old| old.icon));
                    record = Some(r)
                }
                Err(TradeError::RateLimited { retry_after_secs }) => {
                    problem = Some(TradeProblem::RateLimited { retry_after_secs })
                }
                Err(e) => {
                    warn!(%league, gem = %target, error = %e, "trade search failed");
                    problem = Some(TradeProblem::Unavailable);
                }
            }
        }
        let problem = problem.or(match &record {
            None => Some(TradeProblem::NotSearched),
            Some(r) if !r.known => Some(TradeProblem::UnknownGem),
            Some(r) if r.price_exalted.is_none() => Some(TradeProblem::NoListings),
            Some(_) => None,
        });

        let rate = divine_rate(self.items.as_ref(), league).await?;
        let (inputs, prices) = self.inputs(league, record.as_ref()).await?;
        let estimate = prices.map(|p| self.recipe.estimate(&p));
        let buy = record.as_ref().and_then(|r| {
            r.price_exalted.map(|exalted| BuyPrice {
                exalted,
                divine: rate.map(|d| exalted / d),
                listings: r.listings,
                fetched_at: r.fetched_at,
            })
        });
        let verdict = estimate
            .zip(buy.as_ref())
            .map(|(e, b)| Verdict::compare(e.expected_cost, b.exalted));
        Ok(GemCraftView {
            league: league.clone(),
            target: record
                .as_ref()
                .filter(|r| r.known)
                .map(|r| r.target.clone())
                .unwrap_or_else(|| target.clone()),
            kind: record.as_ref().and_then(|r| r.kind).unwrap_or_default(),
            recipe: self.recipe,
            inputs,
            estimate,
            divine_rate: rate,
            buy,
            search_url: record
                .as_ref()
                .map(|r| r.search_url.clone())
                .filter(|u| !u.is_empty()),
            icon: record.as_ref().and_then(|r| r.icon.clone()),
            problem,
            verdict,
        })
    }
}

#[async_trait]
impl RefreshGemPrices for GemCraftUseCase {
    async fn refresh_one(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<bool, CraftServiceError> {
        if self.fresh_record(league, target).await?.is_some() {
            return Ok(false);
        }
        match self.search_and_store(league, target).await? {
            Ok(()) => {
                self.events.publish(DomainEvent::PricesRefreshed);
                Ok(true)
            }
            Err(e) => {
                warn!(%league, gem = %target, error = %e, "trade search failed");
                Ok(false)
            }
        }
    }

    async fn refresh_queued(&self) -> Result<usize, CraftServiceError> {
        self.gem_prices
            .delete_unknown_before(Utc::now() - UNKNOWN_KEPT_FOR)
            .await?;
        let mut seen = HashSet::new();
        let mut searched = 0;
        for (league, name) in self.queues.open_custom_names().await? {
            let Some(target) = GemTarget::from_entry_name(&name) else {
                continue;
            };
            if !seen.insert((league.clone(), target.key()))
                || self.fresh_record(&league, &target).await?.is_some()
            {
                continue;
            }
            match self.search_and_store(&league, &target).await? {
                Ok(()) => searched += 1,
                Err(TradeError::RateLimited { retry_after_secs }) => {
                    info!(
                        retry_after_secs,
                        "trade rate limit reached; the rest wait for the next refresh"
                    );
                    break;
                }
                Err(e) => warn!(%league, gem = %target, error = %e, "trade search failed"),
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

    use chrono::DateTime;
    use poe_queue_domain::crafting::gem::GemKind;
    use poe_queue_domain::group::value::GroupId;
    use poe_queue_domain::item::category::ItemCategory;
    use poe_queue_domain::item::entity::PoeItem;
    use poe_queue_domain::item::value::Price;
    use poe_queue_domain::queue::aggregate::GroupQueue;
    use poe_queue_domain::queue::entity::QueueItem;
    use poe_queue_domain::queue::value::QueueItemId;

    use super::*;
    use crate::port::outbound::events::RecordedEvents;
    use crate::port::outbound::trade::{GemListings, TradeListing};
    use crate::testing::MemItems;
    use poe_queue_domain::item::icon::ItemIcon;

    fn l() -> League {
        League::new("Conquerors").unwrap()
    }

    fn gem(name: &str) -> GemTarget {
        GemTarget::new(name).unwrap()
    }

    #[derive(Default)]
    struct MemGemPrices(Mutex<HashMap<(League, String), GemPriceRecord>>);
    #[async_trait]
    impl GemPriceRepository for MemGemPrices {
        async fn find(
            &self,
            league: &League,
            target: &GemTarget,
        ) -> Result<Option<GemPriceRecord>, RepoError> {
            Ok(self
                .0
                .lock()
                .unwrap()
                .get(&(league.clone(), target.key()))
                .cloned())
        }
        async fn save(&self, r: &GemPriceRecord) -> Result<(), RepoError> {
            self.0
                .lock()
                .unwrap()
                .insert((r.league.clone(), r.target.key()), r.clone());
            Ok(())
        }
        async fn delete_unknown_before(&self, cutoff: DateTime<Utc>) -> Result<(), RepoError> {
            self.0
                .lock()
                .unwrap()
                .retain(|_, r| r.known || r.fetched_at >= cutoff);
            Ok(())
        }
    }

    /// Answers from a fixed table and counts searches. Names match ignoring case.
    struct FakeTrade {
        gems: Vec<GemListings>,
        rate_limited: bool,
        searches: Mutex<u32>,
    }
    #[async_trait]
    impl TradeSearch for FakeTrade {
        async fn gem_listings(
            &self,
            _: &League,
            target: &GemTarget,
        ) -> Result<GemListings, TradeError> {
            *self.searches.lock().unwrap() += 1;
            if self.rate_limited {
                return Err(TradeError::RateLimited {
                    retry_after_secs: 60,
                });
            }
            self.gems
                .iter()
                .find(|g| g.name.eq_ignore_ascii_case(target.name()))
                .cloned()
                .ok_or(TradeError::UnknownGem)
        }
        fn link_category(
            &self,
            _: &poe_queue_domain::trade::TradeSearchLink,
        ) -> Option<ItemCategory> {
            None
        }
        async fn link_listings(
            &self,
            _: &poe_queue_domain::trade::TradeSearchLink,
        ) -> Result<crate::port::outbound::trade::SearchListings, TradeError> {
            unreachable!("gem prices don't search trade links")
        }
    }

    struct OpenNames(Vec<(League, String)>);
    #[async_trait]
    impl QueueRepository for OpenNames {
        async fn load(&self, _: &GroupId) -> Result<Vec<QueueItem>, RepoError> {
            Ok(vec![])
        }
        async fn save(&self, _: &GroupQueue) -> Result<(), RepoError> {
            Ok(())
        }
        async fn open_custom_names(&self) -> Result<Vec<(League, String)>, RepoError> {
            Ok(self.0.clone())
        }
        async fn all_entries(&self) -> Result<Vec<(League, QueueItem)>, RepoError> {
            Ok(vec![])
        }
        async fn remember_icons(&self, _: &[(QueueItemId, ItemIcon)]) -> Result<(), RepoError> {
            Ok(())
        }
        async fn open_trade_links(&self) -> Result<Vec<String>, RepoError> {
            Ok(vec![])
        }
    }

    fn listings(name: &str, kind: GemKind, prices: &[(f64, &str)]) -> GemListings {
        GemListings {
            name: name.into(),
            kind: Some(kind),
            total: prices.len() as u32,
            listings: prices
                .iter()
                .map(|(amount, currency)| TradeListing {
                    amount: *amount,
                    currency: currency.to_string(),
                })
                .collect(),
            search_url: format!("https://trade.test/{name}"),
            icon: ItemIcon::parse(&format!("https://web.poecdn.com/gen/{name}.png")),
        }
    }

    struct Fixture {
        uc: GemCraftUseCase,
        trade: Arc<FakeTrade>,
        gem_prices: Arc<MemGemPrices>,
        events: Arc<RecordedEvents>,
    }

    async fn fixture(rate_limited: bool, open: Vec<(League, String)>) -> Fixture {
        let items = Arc::new(MemItems::default());
        let catalogue: Vec<PoeItem> = [
            ("divine", "Divine Orb", 300.0),
            ("chaos", "Chaos Orb", 10.0),
            ("gcp", "Gemcutter's Prism", 3.25),
            ("perfect-jewellers-orb", "Perfect Jeweller's Orb", 154.5),
            ("vaal", "Vaal Orb", 4.75),
            ("uncut-skill-gem-18", "Uncut Skill Gem (Level 18)", 0.75),
            ("uncut-skill-gem-20", "Uncut Skill Gem (Level 20)", 970.0),
            ("uncut-spirit-gem-18", "Uncut Spirit Gem (Level 18)", 9.75),
            ("uncut-spirit-gem-20", "Uncut Spirit Gem (Level 20)", 980.0),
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
        items.upsert_catalogue(&l(), &catalogue).await.unwrap();
        let trade = Arc::new(FakeTrade {
            gems: vec![
                // 3 divine = 900, 300 chaos = 3000, 1 annul (unpriced) skipped.
                listings(
                    "Spark",
                    GemKind::Skill,
                    &[(3.0, "divine"), (300.0, "chaos"), (1.0, "annul")],
                ),
                listings("Herald of Ice", GemKind::Spirit, &[(5000.0, "exalted")]),
                listings("Arc", GemKind::Skill, &[]),
            ],
            rate_limited,
            searches: Mutex::new(0),
        });
        let gem_prices = Arc::new(MemGemPrices::default());
        let events = Arc::new(RecordedEvents::default());
        let uc = GemCraftUseCase::new(
            items,
            gem_prices.clone(),
            trade.clone(),
            Arc::new(OpenNames(open)),
            events.clone(),
            Duration::minutes(15),
        );
        Fixture {
            uc,
            trade,
            gem_prices,
            events,
        }
    }

    impl Fixture {
        fn searches(&self) -> u32 {
            *self.trade.searches.lock().unwrap()
        }
    }

    #[tokio::test]
    async fn compares_the_expected_craft_cost_with_the_trade_price() {
        let f = fixture(false, vec![]).await;
        let v =
            f.uc.compare(&l(), &gem("spark"), TradeLookup::IfStale)
                .await
                .unwrap();
        assert_eq!(v.target.name(), "Spark", "the trade site's spelling");
        assert_eq!(v.kind, GemKind::Skill);
        let e = v.estimate.unwrap();
        assert_eq!(e.attempt_cost, 173.0);
        assert_eq!(e.expected_cost, 173.0 * 8.0 + 970.0);
        let buy = v.buy.unwrap();
        assert_eq!(
            (buy.exalted, buy.listings),
            (1950.0, 3),
            "median of 900 and 3000"
        );
        assert_eq!(buy.divine, Some(6.5));
        assert_eq!(
            v.verdict,
            Some(Verdict::Buy {
                saving: 2354.0 - 1950.0
            })
        );
        assert_eq!(v.problem, None);
        assert_eq!(v.search_url.as_deref(), Some("https://trade.test/Spark"));
        assert_eq!(
            v.icon.as_ref().map(ItemIcon::as_str),
            Some("https://web.poecdn.com/gen/Spark.png"),
            "the gem's image from its listings"
        );
        // The average craft's shopping list.
        let q: Vec<(&str, f64)> = v
            .inputs
            .iter()
            .map(|i| (i.name.as_str(), i.quantity))
            .collect();
        assert_eq!(
            q,
            [
                ("Uncut Skill Gem (Level 18)", 8.0),
                ("Gemcutter's Prism", 32.0),
                ("Perfect Jeweller's Orb", 8.0),
                ("Vaal Orb", 8.0),
                ("Uncut Skill Gem (Level 20)", 1.0),
            ]
        );
    }

    #[tokio::test]
    async fn spirit_gems_use_uncut_spirit_gems() {
        let f = fixture(false, vec![]).await;
        let v =
            f.uc.compare(&l(), &gem("Herald of Ice"), TradeLookup::IfStale)
                .await
                .unwrap();
        assert_eq!(v.kind, GemKind::Spirit);
        assert_eq!(v.estimate.unwrap().expected_cost, 182.0 * 8.0 + 980.0);
        assert_eq!(
            v.verdict,
            Some(Verdict::Craft {
                saving: 5000.0 - 2436.0
            })
        );
    }

    #[tokio::test]
    async fn trade_searches_are_cached() {
        let f = fixture(false, vec![]).await;
        for _ in 0..3 {
            f.uc.compare(&l(), &gem("Spark"), TradeLookup::IfStale)
                .await
                .unwrap();
        }
        assert_eq!(f.searches(), 1);
        // Once stale, it searches again.
        let key = (l(), "spark".to_string());
        f.gem_prices
            .0
            .lock()
            .unwrap()
            .get_mut(&key)
            .unwrap()
            .fetched_at -= Duration::minutes(16);
        f.uc.compare(&l(), &gem("Spark"), TradeLookup::IfStale)
            .await
            .unwrap();
        assert_eq!(f.searches(), 2);
    }

    #[tokio::test]
    async fn cached_only_never_searches() {
        let f = fixture(false, vec![]).await;
        let v =
            f.uc.compare(&l(), &gem("Spark"), TradeLookup::CachedOnly)
                .await
                .unwrap();
        assert_eq!(f.searches(), 0);
        assert_eq!(v.problem, Some(TradeProblem::NotSearched));
        assert_eq!(v.icon, None, "no image before a search");
        assert!(v.estimate.is_some(), "the craft side needs no search");
        assert_eq!((v.buy, v.verdict), (None, None));
    }

    #[tokio::test]
    async fn unknown_gems_and_empty_searches_are_reported() {
        let f = fixture(false, vec![]).await;
        let v =
            f.uc.compare(&l(), &gem("Not A Gem"), TradeLookup::IfStale)
                .await
                .unwrap();
        assert_eq!(v.problem, Some(TradeProblem::UnknownGem));
        assert_eq!(v.search_url, None);
        assert!(
            f.gem_prices.0.lock().unwrap().is_empty(),
            "a name anyone can type isn't stored"
        );

        let v =
            f.uc.compare(&l(), &gem("Arc"), TradeLookup::IfStale)
                .await
                .unwrap();
        assert_eq!(v.problem, Some(TradeProblem::NoListings));
        assert_eq!(v.verdict, None);
    }

    #[tokio::test]
    async fn rate_limits_are_reported_without_failing() {
        let f = fixture(true, vec![]).await;
        let v =
            f.uc.compare(&l(), &gem("Spark"), TradeLookup::IfStale)
                .await
                .unwrap();
        assert_eq!(
            v.problem,
            Some(TradeProblem::RateLimited {
                retry_after_secs: 60
            })
        );
        assert!(v.estimate.is_some());
    }

    #[tokio::test]
    async fn missing_input_prices_leave_no_estimate() {
        let f = fixture(false, vec![]).await;
        let v =
            f.uc.compare(&League::standard(), &gem("Spark"), TradeLookup::CachedOnly)
                .await
                .unwrap();
        assert_eq!(v.estimate, None);
        assert_eq!(
            v.inputs[0].name, "uncut-skill-gem-18",
            "the key stands in for the name"
        );
    }

    #[tokio::test]
    async fn refresh_queued_searches_each_stale_target_once() {
        let open = vec![
            (l(), "Spark 21/20".to_string()),
            (l(), "spark 21/20".to_string()),
            (l(), "Mageblood".to_string()),
            (l(), "Herald of Ice 21/20".to_string()),
        ];
        let f = fixture(false, open).await;
        assert_eq!(f.uc.refresh_queued().await.unwrap(), 2);
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        assert_eq!(f.uc.refresh_queued().await.unwrap(), 0, "now fresh");
        assert!(f.events.take().is_empty());
        let v =
            f.uc.compare(&l(), &gem("Spark"), TradeLookup::CachedOnly)
                .await
                .unwrap();
        assert!(v.buy.is_some());
    }

    #[tokio::test]
    async fn unknown_gems_in_queues_are_stored_until_they_leave() {
        let f = fixture(false, vec![]).await;
        assert!(f.uc.refresh_one(&l(), &gem("Not A Gem")).await.unwrap());
        assert!(!f.uc.refresh_one(&l(), &gem("Not A Gem")).await.unwrap());
        let cached = || async {
            f.uc.compare(&l(), &gem("Not A Gem"), TradeLookup::CachedOnly)
                .await
                .unwrap()
                .problem
        };
        f.uc.refresh_queued().await.unwrap();
        assert_eq!(cached().await, Some(TradeProblem::UnknownGem));

        f.uc.refresh_one(&l(), &gem("Spark")).await.unwrap();
        for r in f.gem_prices.0.lock().unwrap().values_mut() {
            r.fetched_at -= Duration::days(2);
        }
        f.uc.refresh_queued().await.unwrap();
        assert_eq!(cached().await, Some(TradeProblem::NotSearched));
        assert_eq!(
            f.gem_prices.0.lock().unwrap().len(),
            1,
            "old prices of real gems stay"
        );
    }

    #[tokio::test]
    async fn refresh_queued_stops_at_the_rate_limit() {
        let open = vec![(l(), "Spark 21/20".into()), (l(), "Arc 21/20".into())];
        let f = fixture(true, open).await;
        assert_eq!(f.uc.refresh_queued().await.unwrap(), 0);
        assert_eq!(f.searches(), 1);
        assert!(f.events.take().is_empty());
    }

    #[tokio::test]
    async fn refresh_one_announces_new_prices() {
        let f = fixture(false, vec![]).await;
        assert!(f.uc.refresh_one(&l(), &gem("Spark")).await.unwrap());
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        assert!(!f.uc.refresh_one(&l(), &gem("Spark")).await.unwrap());
        assert!(f.events.take().is_empty());
    }
}
