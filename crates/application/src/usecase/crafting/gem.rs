//! Craft versus buy for 21/20 gems (ADR 0011): craft inputs from the price
//! catalogue, the buy price from cached trade searches.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::crafting::gem::{CorruptionRecipe, CraftInputPrices, GemKind, GemTarget};
use poe_queue_domain::crafting::market::typical_buy_price;
use poe_queue_domain::crafting::verdict::Verdict;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::league::League;
use poe_queue_domain::time::{Duration, Timestamp, now};
use tracing::{info, warn};

use super::prices::CraftPrices;
use super::trade::{buy_price, cached_problem, search_failure};
use crate::port::inbound::crafting::{
    CompareGemCraft, CraftInput, CraftServiceError, GemCraftView, RefreshGemPrices, TradeLookup,
    TradeProblem,
};
use crate::port::outbound::RepoError;
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::gem_price_repo::{GemPriceRecord, GemPriceRepository};
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::trade::{TradeError, TradePriority, TradeSearch};
use crate::usecase::entry_icon::remember_found;
use crate::usecase::trade_pricing::{self, CachedSearch, asking_exalted, is_fresh};

/// Catalogue keys of the currency the recipe uses.
const GEMCUTTERS_PRISM: &str = "gcp";
const PERFECT_JEWELLERS_ORB: &str = "perfect-jewellers-orb";
const VAAL_ORB: &str = "vaal";
/// How long an unknown gem's record outlives its last search. Gems still
/// queued are searched again long before this.
const UNKNOWN_KEPT_FOR: Duration = Duration::days(1);

pub struct GemCraftUseCase {
    items: Arc<dyn ItemRepository>,
    gem_prices: Arc<dyn GemPriceRepository>,
    trade: Arc<dyn TradeSearch>,
    queues: Arc<dyn QueueRepository>,
    events: Arc<dyn EventPublisher>,
    /// How long a trade search is reused before searching again.
    cache_for: Duration,
    /// Most searches of one scheduled refresh.
    sweep_limit: usize,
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
        sweep_limit: usize,
    ) -> Self {
        Self {
            items,
            gem_prices,
            trade,
            queues,
            events,
            cache_for,
            sweep_limit,
            recipe: CorruptionRecipe::LEVEL_21,
        }
    }

    /// Search trade without storing the result. An unknown gem gives a record
    /// that says so.
    async fn search(
        &self,
        league: &League,
        target: &GemTarget,
        priority: TradePriority,
    ) -> Result<Result<GemPriceRecord, TradeError>, RepoError> {
        let record = match self.trade.gem_listings(league, target, priority).await {
            Ok(found) => {
                let asking = asking_exalted(self.items.as_ref(), league, &found.listings).await?;
                GemPriceRecord {
                    league: league.clone(),
                    target: GemTarget::new(&found.name).unwrap_or_else(|_| target.clone()),
                    known: true,
                    kind: found.kind,
                    price_exalted: typical_buy_price(&asking),
                    listings: found.total,
                    search_url: found.search_url,
                    icon: found.icon,
                    fetched_at: now(),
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
                fetched_at: now(),
            },
            Err(e) => return Ok(Err(e)),
        };
        Ok(Ok(record))
    }

    /// Store a search for `target`, and its image on the entries for it.
    async fn store(&self, target: &GemTarget, record: &GemPriceRecord) -> Result<(), RepoError> {
        // The image first: once the price is saved the board draws it from there,
        // and an entry bought from then on must already have kept it.
        if let Some(icon) = &record.icon {
            // Entries may space a name differently, so look for its first word.
            let word = target.name().split(' ').next().unwrap_or_default();
            let stored = remember_found(self.queues.as_ref(), word, icon, |in_league, e| {
                *in_league == record.league
                    && e.custom_name()
                        .and_then(GemTarget::from_entry_name)
                        .is_some_and(|t| t.key() == target.key())
            })
            .await;
            // The price is worth keeping even when the entries' image isn't stored.
            if let Err(e) = stored {
                warn!(gem = %record.target, error = %e, "could not store a gem's image on its entries");
            }
        }
        self.gem_prices.save(record).await?;
        info!(league = %record.league, gem = %record.target, price = ?record.price_exalted, "gem trade price stored");
        Ok(())
    }

    /// The catalogue prices a craft needs, in one query.
    async fn load_prices(&self, league: &League) -> Result<CraftPrices, RepoError> {
        let r = self.recipe;
        let mut wanted = vec![
            GEMCUTTERS_PRISM.to_string(),
            PERFECT_JEWELLERS_ORB.to_string(),
            VAAL_ORB.to_string(),
        ];
        for kind in [GemKind::Skill, GemKind::Spirit] {
            wanted.push(kind.uncut_api_id(r.base_level));
            wanted.push(kind.uncut_api_id(r.final_level));
        }
        CraftPrices::load(self.items.as_ref(), league, wanted).await
    }

    fn inputs(
        &self,
        prices: &CraftPrices,
        record: Option<&GemPriceRecord>,
    ) -> (Vec<CraftInput>, Option<CraftInputPrices>) {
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
        let inputs: Vec<CraftInput> = wanted
            .iter()
            .map(|(api_id, quantity)| prices.input(api_id, *quantity))
            .collect();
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
        (inputs, prices)
    }

    /// `search_problem` is why a search just now failed, if one did.
    fn view(
        &self,
        league: &League,
        target: &GemTarget,
        record: Option<&GemPriceRecord>,
        search_problem: Option<TradeProblem>,
        prices: &CraftPrices,
    ) -> GemCraftView {
        let problem = search_problem.or(cached_problem(record.map(|r| (r.known, r.price_exalted))));
        let rate = prices.divine_rate();
        let (inputs, input_prices) = self.inputs(prices, record);
        let estimate = input_prices.map(|p| self.recipe.estimate(&p));
        let buy = record.and_then(|r| buy_price(r.price_exalted, r.listings, r.fetched_at, rate));
        let verdict = estimate
            .zip(buy.as_ref())
            .map(|(e, b)| Verdict::compare(e.expected_cost, b.exalted));
        GemCraftView {
            league: league.clone(),
            target: record
                .filter(|r| r.known)
                .map_or_else(|| target.clone(), |r| r.target.clone()),
            kind: record.and_then(|r| r.kind).unwrap_or_default(),
            recipe: self.recipe,
            inputs,
            estimate,
            divine_rate: rate,
            buy,
            search_url: record
                .map(|r| r.search_url.clone())
                .filter(|u| !u.is_empty()),
            icon: record.and_then(|r| r.icon.clone()),
            problem,
            verdict,
        }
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
        let stale = record
            .as_ref()
            .is_none_or(|r| !is_fresh(r.fetched_at, self.cache_for));
        if stale && lookup == TradeLookup::IfStale {
            // A page waits on this one.
            match self.search(league, target, TradePriority::Waiting).await? {
                Ok(mut r) => {
                    // Anyone can ask for any name, so a made-up one must not
                    // add a row.
                    if r.known || record.is_some() {
                        self.store(target, &r).await?;
                    }
                    // The cache keeps the last image when a search has none.
                    r.icon = r.icon.or(record.and_then(|old| old.icon));
                    record = Some(r);
                }
                Err(e) => problem = Some(search_failure(&format!("{league} {target}"), &e)),
            }
        }
        let prices = self.load_prices(league).await?;
        Ok(self.view(league, target, record.as_ref(), problem, &prices))
    }

    async fn compare_cached(
        &self,
        league: &League,
        targets: &[GemTarget],
    ) -> Result<HashMap<String, GemCraftView>, CraftServiceError> {
        if targets.is_empty() {
            return Ok(HashMap::new());
        }
        let records = self.gem_prices.find_many(league, targets).await?;
        let prices = self.load_prices(league).await?;
        Ok(targets
            .iter()
            .map(|t| {
                let view = self.view(league, t, records.get(&t.key()), None, &prices);
                (t.key(), view)
            })
            .collect())
    }
}

#[async_trait]
impl CachedSearch for GemCraftUseCase {
    type Key = (League, GemTarget);
    type Id = (League, String);

    fn id((league, target): &Self::Key) -> Self::Id {
        (league.clone(), target.key())
    }

    fn describe((league, target): &Self::Key) -> impl std::fmt::Display {
        format!("{league} {target}")
    }

    fn cache_for(&self) -> Duration {
        self.cache_for
    }

    async fn fetched_at(
        &self,
        (league, target): &Self::Key,
    ) -> Result<Option<Timestamp>, RepoError> {
        Ok(self
            .gem_prices
            .find(league, target)
            .await?
            .map(|r| r.fetched_at))
    }

    fn announce(&self) {
        self.events.publish(DomainEvent::PricesRefreshed);
    }

    /// Store the outcome, unknown gems included, so the queue can say so.
    async fn search_and_store(
        &self,
        (league, target): &Self::Key,
        priority: TradePriority,
    ) -> Result<Result<(), TradeError>, RepoError> {
        match self.search(league, target, priority).await? {
            Ok(record) => Ok(Ok(self.store(target, &record).await?)),
            Err(e) => Ok(Err(e)),
        }
    }
}

#[async_trait]
impl RefreshGemPrices for GemCraftUseCase {
    async fn refresh_one(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<bool, CraftServiceError> {
        let searched = trade_pricing::refresh_one(
            self,
            &(league.clone(), target.clone()),
            TradePriority::Interactive,
        )
        .await?;
        if searched {
            self.events.publish(DomainEvent::PricesRefreshed);
        }
        Ok(searched)
    }

    async fn refresh_queued(&self) -> Result<usize, CraftServiceError> {
        self.gem_prices
            .delete_unknown_before(now() - UNKNOWN_KEPT_FOR)
            .await?;
        let wanted = self
            .queues
            .open_custom_names()
            .await?
            .into_iter()
            .filter_map(|(league, name)| Some((league, GemTarget::from_entry_name(&name)?)));
        Ok(trade_pricing::refresh_stale(self, wanted, self.sweep_limit).await?)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use poe_queue_domain::crafting::gem::GemKind;
    use poe_queue_domain::item::category::ItemCategory;
    use poe_queue_domain::item::entity::PoeItem;
    use poe_queue_domain::item::value::Price;

    use super::*;
    use crate::port::outbound::events::RecordedEvents;
    use crate::port::outbound::trade::{GemListings, TradeListing};
    use crate::testing::{MemGemPrices, MemItems, MemQueues};
    use poe_queue_domain::item::icon::ItemIcon;

    fn l() -> League {
        League::new("Conquerors").unwrap()
    }

    fn gem(name: &str) -> GemTarget {
        GemTarget::new(name).unwrap()
    }

    /// Answers from a fixed table and counts searches. Names match ignoring case.
    struct FakeTrade {
        gems: Vec<GemListings>,
        rate_limited: bool,
        searches: Mutex<u32>,
        priorities: Mutex<Vec<TradePriority>>,
    }
    #[async_trait]
    impl TradeSearch for FakeTrade {
        async fn gem_listings(
            &self,
            _: &League,
            target: &GemTarget,
            priority: TradePriority,
        ) -> Result<GemListings, TradeError> {
            *self.searches.lock().unwrap() += 1;
            self.priorities.lock().unwrap().push(priority);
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
            _: TradePriority,
        ) -> Result<crate::port::outbound::trade::SearchListings, TradeError> {
            unreachable!("gem prices don't search trade links")
        }
    }

    fn listings(name: &str, kind: GemKind, prices: &[(f64, &str)]) -> GemListings {
        GemListings {
            name: name.into(),
            kind: Some(kind),
            total: u32::try_from(prices.len()).unwrap(),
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
        queues: Arc<MemQueues>,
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
            priorities: Mutex::new(Vec::new()),
        });
        let gem_prices = Arc::new(MemGemPrices::default());
        let queues = Arc::new(MemQueues::default());
        for (league, name) in &open {
            queues.add_open(league, Some(name), None);
        }
        let events = Arc::new(RecordedEvents::default());
        let uc = GemCraftUseCase::new(
            items,
            gem_prices.clone(),
            trade.clone(),
            queues.clone(),
            events.clone(),
            Duration::minutes(15),
            100,
        );
        Fixture {
            uc,
            trade,
            gem_prices,
            queues,
            events,
        }
    }

    impl Fixture {
        fn searches(&self) -> u32 {
            *self.trade.searches.lock().unwrap()
        }
    }

    #[tokio::test]
    async fn the_image_is_kept_on_the_entry_before_the_price_is_saved() {
        let f = fixture(false, vec![(l(), "Spark 21/20".into())]).await;
        let id = f.queues.all_entries().await.unwrap()[0].1.id().clone();
        // The board draws the image from the saved price, so an entry bought
        // from then on must already have kept it.
        let at_save = Arc::new(Mutex::new(None));
        let (queues, seen) = (f.queues.clone(), at_save.clone());
        *f.gem_prices.before_save.lock().unwrap() = Some(Box::new(move || {
            *seen.lock().unwrap() = Some(queues.icon_of(&id));
        }));

        f.uc.compare(&l(), &gem("spark"), TradeLookup::IfStale)
            .await
            .unwrap();

        let kept = at_save.lock().unwrap().clone();
        assert_eq!(
            kept,
            Some(ItemIcon::parse("https://web.poecdn.com/gen/Spark.png")),
            "the entry had its image when the price was saved"
        );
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
            .records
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
    async fn a_found_image_goes_on_the_open_entries_naming_the_gem() {
        let f = fixture(
            false,
            vec![(l(), "Spark  21/20".into()), (l(), "Doom Visor".into())],
        )
        .await;
        f.uc.compare(&l(), &gem("Spark"), TradeLookup::IfStale)
            .await
            .unwrap();
        let icons: Vec<_> = f
            .queues
            .all_entries()
            .await
            .unwrap()
            .into_iter()
            .map(|(_, e)| (e.custom_name().unwrap().to_string(), e.icon().cloned()))
            .collect();
        assert_eq!(icons.len(), 2);
        for (name, icon) in icons {
            assert_eq!(icon.is_some(), name.starts_with("Spark"), "{name}");
        }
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
            f.gem_prices.records.lock().unwrap().is_empty(),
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
        assert_eq!(
            f.events.take(),
            [DomainEvent::PricesRefreshed, DomainEvent::PricesRefreshed],
            "each price is announced as it lands"
        );
        assert_eq!(f.uc.refresh_queued().await.unwrap(), 0, "now fresh");
        assert_eq!(f.events.take(), Vec::new());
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
        for r in f.gem_prices.records.lock().unwrap().values_mut() {
            r.fetched_at -= Duration::days(2);
        }
        f.uc.refresh_queued().await.unwrap();
        assert_eq!(cached().await, Some(TradeProblem::NotSearched));
        assert_eq!(
            f.gem_prices.records.lock().unwrap().len(),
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
        assert_eq!(f.events.take(), Vec::new());
    }

    #[tokio::test]
    async fn refresh_one_announces_new_prices() {
        let f = fixture(false, vec![]).await;
        assert!(f.uc.refresh_one(&l(), &gem("Spark")).await.unwrap());
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        assert!(!f.uc.refresh_one(&l(), &gem("Spark")).await.unwrap());
        assert_eq!(f.events.take(), Vec::new());
    }

    #[tokio::test]
    async fn pages_and_entries_go_ahead_of_the_refresh() {
        let open = vec![(l(), "Herald of Ice 21/20".to_string())];
        let f = fixture(false, open).await;
        f.uc.compare(&l(), &gem("Arc"), TradeLookup::IfStale)
            .await
            .unwrap();
        f.uc.refresh_one(&l(), &gem("Spark")).await.unwrap();
        f.uc.refresh_queued().await.unwrap();
        assert_eq!(
            *f.trade.priorities.lock().unwrap(),
            [
                TradePriority::Waiting,
                TradePriority::Interactive,
                TradePriority::Background
            ]
        );
    }
}
