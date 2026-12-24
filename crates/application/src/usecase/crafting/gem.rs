//! Craft versus buy for 21/20 gems (ADR 0011): craft inputs from the price
//! catalogue, the buy price from poe-trade-tracker (ADR 0018).

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::crafting::gem::{CorruptionRecipe, CraftInputPrices, GemKind, GemTarget};
use poe_queue_domain::crafting::verdict::Verdict;
use poe_queue_domain::league::League;

use super::prices::CraftPrices;
use super::trade::buy_price;
use crate::port::inbound::crafting::{
    CompareGemCraft, CraftInput, CraftProblem, CraftServiceError, GemCraftView, RefreshGemPrices,
    TradeLookup, TradeProblem,
};
use crate::port::outbound::RepoError;
use crate::port::outbound::gem_kind_repo::GemKindRepository;
use crate::port::outbound::item_repo::ItemRepository;
use crate::usecase::tracked_gem::{GemQuote, TrackedGemPrices};

/// Catalogue keys of the currency the recipe uses.
const GEMCUTTERS_PRISM: &str = "gcp";
const PERFECT_JEWELLERS_ORB: &str = "perfect-jewellers-orb";
const VAAL_ORB: &str = "vaal";

pub struct GemCraftUseCase {
    items: Arc<dyn ItemRepository>,
    /// Skill or spirit, as the tracker's item properties showed.
    kinds: Arc<dyn GemKindRepository>,
    /// `None` when no price service is set up.
    prices: Option<Arc<TrackedGemPrices>>,
    recipe: CorruptionRecipe,
}

impl GemCraftUseCase {
    pub fn new(
        items: Arc<dyn ItemRepository>,
        kinds: Arc<dyn GemKindRepository>,
        prices: Option<Arc<TrackedGemPrices>>,
    ) -> Self {
        Self {
            items,
            kinds,
            prices,
            recipe: CorruptionRecipe::LEVEL_21,
        }
    }

    fn quote(&self, league: &League, target: &GemTarget) -> GemQuote {
        self.prices.as_ref().map_or_else(
            || GemQuote {
                name: None,
                price_exalted: None,
                listings: 0,
                fetched_at: None,
                search_url: None,
                icon: None,
                problem: Some(TradeProblem::NoTracker),
            },
            |p| p.quote(league, target),
        )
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
        kind: GemKind,
    ) -> (Vec<CraftInput>, Option<CraftInputPrices>) {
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

    fn view(
        &self,
        league: &League,
        target: &GemTarget,
        kind: Option<GemKind>,
        quote: GemQuote,
        prices: &CraftPrices,
    ) -> GemCraftView {
        let rate = prices.divine_rate();
        // Skill or spirit decides which uncut gems the craft uses, and only
        // the tracker's item properties show it: without it there is no craft
        // cost rather than a guessed one.
        let (inputs, input_prices) =
            kind.map_or_else(|| (Vec::new(), None), |k| self.inputs(prices, k));
        let estimate = input_prices.map(|p| self.recipe.estimate(&p));
        let buy = quote
            .fetched_at
            .and_then(|at| buy_price(quote.price_exalted, quote.listings, at, rate));
        let verdict = estimate
            .zip(buy.as_ref())
            .map(|(e, b)| Verdict::compare(e.expected_cost, b.exalted));
        let canonical = quote.name.as_deref().and_then(|n| GemTarget::new(n).ok());
        GemCraftView {
            league: league.clone(),
            target: canonical.unwrap_or_else(|| target.clone()),
            kind,
            recipe: self.recipe,
            inputs,
            estimate,
            divine_rate: rate,
            buy,
            search_url: quote.search_url,
            icon: quote.icon,
            problem: quote.problem,
            craft_problem: kind.is_none().then_some(CraftProblem::KindUnknown),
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
        if lookup == TradeLookup::IfStale
            && let Some(prices) = &self.prices
        {
            prices.note_lookup(league, target).await;
        }
        let kinds = self.kinds.find_many(std::slice::from_ref(target)).await?;
        let prices = self.load_prices(league).await?;
        let quote = self.quote(league, target);
        Ok(self.view(
            league,
            target,
            kinds.get(&target.key()).copied(),
            quote,
            &prices,
        ))
    }

    async fn compare_cached(
        &self,
        league: &League,
        targets: &[GemTarget],
    ) -> Result<HashMap<String, GemCraftView>, CraftServiceError> {
        if targets.is_empty() {
            return Ok(HashMap::new());
        }
        let kinds = self.kinds.find_many(targets).await?;
        let prices = self.load_prices(league).await?;
        Ok(targets
            .iter()
            .map(|t| {
                let quote = self.quote(league, t);
                let view = self.view(league, t, kinds.get(&t.key()).copied(), quote, &prices);
                (t.key(), view)
            })
            .collect())
    }
}

#[async_trait]
impl RefreshGemPrices for GemCraftUseCase {
    async fn refresh_one(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<bool, CraftServiceError> {
        match &self.prices {
            Some(prices) => prices.refresh_one(league, target).await,
            None => Ok(false),
        }
    }

    async fn register_for_page(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<bool, CraftServiceError> {
        match &self.prices {
            Some(prices) => prices.register_for_page(league, target).await,
            None => Ok(false),
        }
    }

    async fn read_queued(&self) -> Result<(), CraftServiceError> {
        match &self.prices {
            Some(prices) => prices.read_queued().await,
            None => Ok(()),
        }
    }

    async fn register_queued(&self) -> Result<usize, CraftServiceError> {
        match &self.prices {
            Some(prices) => prices.register_queued().await,
            None => Ok(0),
        }
    }
}

#[cfg(test)]
mod tests {
    use poe_queue_domain::crafting::gem::GemKind;
    use poe_queue_domain::event::DomainEvent;
    use poe_queue_domain::item::entity::PoeItem;
    use poe_queue_domain::item::icon::ItemIcon;
    use poe_queue_domain::item::value::Price;
    use poe_queue_domain::time::{Duration, now};

    use super::*;
    use crate::port::outbound::events::RecordedEvents;
    use crate::port::outbound::tracker::{
        ItemProperty, LatestItem, LatestPrices, TrackedItem, TrackedOutcome, TrackedPrice,
        TrackedSearch, TrackedState, TrackerError, TrackerId,
    };
    use crate::port::outbound::trade::{GemSearch, GemSearches, TradeError};
    use crate::testing::{FakeTracker, MemGemKinds, MemItems, MemQueues, MemTrackedSearches};
    use crate::usecase::tracked::{Pacing, RegistrationGate};
    use poe_queue_domain::league::League as L;

    const ID_SPARK: &str = "1e78fd4b61b6b51320a9c4d1aa774b54";
    const ID_HERALD: &str = "512cd477ca5774eef3ddcbcafa922aef";
    const ID_ARC: &str = "6a1fd4b61b6b51320a9c4d1aa774b54c";

    fn l() -> League {
        League::new("Conquerors").unwrap()
    }

    fn gem(name: &str) -> GemTarget {
        GemTarget::new(name).unwrap()
    }

    fn id(s: &str) -> TrackerId {
        TrackerId::parse(s).unwrap()
    }

    /// The trade site's gem names: Spark, Herald of Ice and Arc.
    #[derive(Default)]
    struct FakeGems {
        asked: std::sync::Mutex<u32>,
        failing: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl GemSearches for FakeGems {
        async fn find(
            &self,
            _: &League,
            target: &GemTarget,
        ) -> Result<Option<GemSearch>, TradeError> {
            *self.asked.lock().unwrap() += 1;
            if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(TradeError::Unavailable("down".into()));
            }
            let asked = target.name();
            let canonical = ["Spark", "Herald of Ice", "Arc"]
                .into_iter()
                .find(|n| n.eq_ignore_ascii_case(asked))
                .or_else(|| asked.starts_with("Gem").then_some(asked));
            Ok(canonical.map(|name| GemSearch {
                name: name.into(),
                query: format!("query of {name}"),
                url: format!("https://trade.test/{name}"),
            }))
        }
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

    fn found(id_: &str, state: TrackedState, latest: Option<TrackedPrice>) -> TrackedSearch {
        TrackedSearch {
            id: id(id_),
            state,
            latest,
            next_refresh_at: None,
        }
    }

    struct Fixture {
        uc: GemCraftUseCase,
        tracker: Arc<FakeTracker>,
        gems: Arc<FakeGems>,
        events: Arc<RecordedEvents>,
        queues: Arc<MemQueues>,
    }

    /// Spark is a skill gem, Herald of Ice a spirit gem, and Arc's kind was
    /// never learnt.
    async fn fixture(tracker_on: bool, open: Vec<(League, String)>) -> Fixture {
        let items = Arc::new(MemItems::default());
        let catalogue: Vec<PoeItem> = [
            ("divine", "Divine Orb", 300.0),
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
        let kinds = Arc::new(MemGemKinds::default());
        for (name, kind) in [
            ("Spark", GemKind::Skill),
            ("Herald of Ice", GemKind::Spirit),
        ] {
            kinds.kinds.lock().unwrap().insert(gem(name).key(), kind);
        }
        let queues = Arc::new(MemQueues::default());
        for (league, name) in &open {
            queues.add_open(league, Some(name), None);
        }
        let events = Arc::new(RecordedEvents::default());
        let tracker = Arc::new(FakeTracker::default());
        let names = Arc::new(FakeGems::default());
        let on = tracker_on.then(|| {
            Arc::new(TrackedGemPrices::new(
                tracker.clone(),
                Arc::new(MemTrackedSearches::default()),
                names.clone(),
                queues.clone(),
                kinds.clone(),
                events.clone(),
                Pacing {
                    register_limit: 100,
                    fresh_for: Duration::minutes(15),
                    gate: RegistrationGate::new(),
                },
            ))
        });
        let uc = GemCraftUseCase::new(items, kinds, on);
        Fixture {
            uc,
            tracker,
            gems: names,
            events,
            queues,
        }
    }

    impl Fixture {
        /// The tracker takes these gems' searches and prices them.
        fn lists(&self, name: &str, id_: &str, latest: Option<TrackedPrice>) {
            self.tracker.registers.lock().unwrap().insert(
                format!("query of {name}"),
                Ok(found(id_, TrackedState::Active, latest)),
            );
        }

        /// What a visitor's page does: look the gem up, which a background
        /// task then registers, and show what is known.
        async fn page(&self, name: &str) -> GemCraftView {
            self.uc
                .compare(&l(), &gem(name), TradeLookup::IfStale)
                .await
                .unwrap();
            self.uc.register_for_page(&l(), &gem(name)).await.unwrap();
            self.uc
                .compare(&l(), &gem(name), TradeLookup::CachedOnly)
                .await
                .unwrap()
        }

        fn registered(&self) -> usize {
            self.tracker.register_calls.lock().unwrap().len()
        }
    }

    #[tokio::test]
    async fn compares_the_expected_craft_cost_with_the_tracker_price() {
        let f = fixture(true, vec![]).await;
        f.lists(
            "Spark",
            ID_SPARK,
            Some(price(Some(1950.0), TrackedOutcome::Priced, 3)),
        );
        let v = f.page("spark").await;
        assert_eq!(v.target.name(), "Spark", "the trade site's spelling");
        assert_eq!(v.icon, None, "the cheapest listing carried no image");
        assert_eq!(v.kind, Some(GemKind::Skill));
        let e = v.estimate.unwrap();
        assert_eq!(e.attempt_cost, 173.0);
        assert_eq!(e.expected_cost, 173.0 * 8.0 + 970.0);
        let buy = v.buy.unwrap();
        assert_eq!((buy.exalted, buy.listings), (1950.0, 3));
        assert_eq!(buy.divine, Some(6.5));
        assert_eq!(
            v.verdict,
            Some(Verdict::Buy {
                saving: 2354.0 - 1950.0
            })
        );
        assert_eq!(v.problem, None);
        assert_eq!(v.craft_problem, None);
        assert_eq!(v.search_url.as_deref(), Some("https://trade.test/Spark"));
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
    async fn the_stored_price_is_never_the_price() {
        let f = fixture(true, vec![]).await;
        let v =
            f.uc.compare(&l(), &gem("Spark"), TradeLookup::CachedOnly)
                .await
                .unwrap();
        assert_eq!(v.buy, None, "the record's 1 exalted is not shown");
        assert_eq!(v.problem, Some(TradeProblem::NotSearched));
    }

    #[tokio::test]
    async fn spirit_gems_use_uncut_spirit_gems() {
        let f = fixture(true, vec![]).await;
        f.lists(
            "Herald of Ice",
            ID_HERALD,
            Some(price(Some(5000.0), TrackedOutcome::Priced, 2)),
        );
        let v = f.page("Herald of Ice").await;
        assert_eq!(v.kind, Some(GemKind::Spirit));
        assert_eq!(v.estimate.unwrap().expected_cost, 182.0 * 8.0 + 980.0);
        assert_eq!(
            v.verdict,
            Some(Verdict::Craft {
                saving: 5000.0 - 2436.0
            })
        );
    }

    #[tokio::test]
    async fn a_gem_of_unknown_kind_has_a_buy_price_and_no_craft_cost() {
        let f = fixture(true, vec![]).await;
        f.lists(
            "Arc",
            ID_ARC,
            Some(price(Some(40.0), TrackedOutcome::Priced, 9)),
        );
        let v = f.page("Arc").await;
        assert_eq!(v.kind, None);
        assert_eq!(v.craft_problem, Some(CraftProblem::KindUnknown));
        assert_eq!(v.inputs, Vec::new());
        assert_eq!((v.estimate, v.verdict), (None, None));
        assert_eq!(v.buy.map(|b| b.exalted), Some(40.0));
    }

    fn listed(icon: Option<&str>, properties: &[(&str, &str)]) -> TrackedItem {
        TrackedItem {
            name: None,
            type_line: "Arc".into(),
            base_type: None,
            rarity: Some("gem".into()),
            icon: icon.and_then(ItemIcon::parse),
            properties: properties
                .iter()
                .map(|(name, value)| ItemProperty {
                    name: (*name).into(),
                    values: vec![(*value).into()],
                })
                .collect(),
        }
    }

    const ARC_ICON: &str = "https://web.poecdn.com/gen/Arc.png";

    /// Arc has a listing; its search says what the listing's gem is like.
    fn arc_with_properties(f: &Fixture, properties: &[(&str, &str)]) {
        let price = |item| TrackedPrice {
            cheapest_item: Some(item),
            ..price(Some(40.0), TrackedOutcome::Priced, 9)
        };
        f.lists("Arc", ID_ARC, Some(price(listed(Some(ARC_ICON), &[]))));
        f.tracker.searches.lock().unwrap().insert(
            ID_ARC.into(),
            Ok(found(
                ID_ARC,
                TrackedState::Active,
                Some(price(listed(Some(ARC_ICON), properties))),
            )),
        );
    }

    #[tokio::test]
    async fn a_gems_kind_is_read_once_from_its_properties_and_kept() {
        let f = fixture(true, vec![]).await;
        arc_with_properties(&f, &[("Level", "21"), ("Reservation", "25 Spirit")]);
        let v = f.page("Arc").await;
        assert_eq!(v.kind, None, "not known until the search is read");
        assert_eq!(v.icon.as_ref().map(ItemIcon::as_str), Some(ARC_ICON));
        f.events.take();
        f.uc.refresh_queued().await.unwrap();
        assert!(
            f.events.take().contains(&DomainEvent::PricesRefreshed),
            "boards redraw with the craft cost"
        );
        let v = f.page("Arc").await;
        assert_eq!(v.kind, Some(GemKind::Spirit));
        assert_eq!(v.craft_problem, None);
        assert!(v.estimate.is_some());
        f.uc.refresh_queued().await.unwrap();
        assert_eq!(f.tracker.search_calls.lock().unwrap().len(), 1, "read once");
    }

    #[tokio::test]
    async fn a_gem_without_a_reservation_is_a_skill_gem() {
        let f = fixture(true, vec![]).await;
        arc_with_properties(&f, &[("Level", "21"), ("Cost", "10 Mana")]);
        f.page("Arc").await;
        f.uc.refresh_queued().await.unwrap();
        assert_eq!(f.page("Arc").await.kind, Some(GemKind::Skill));
    }

    #[tokio::test]
    async fn a_kind_that_cannot_be_settled_is_left_alone_for_a_while() {
        let f = fixture(true, vec![]).await;
        arc_with_properties(&f, &[]);
        f.page("Arc").await;
        f.uc.refresh_queued().await.unwrap();
        f.uc.refresh_queued().await.unwrap();
        assert_eq!(f.page("Arc").await.kind, None);
        assert_eq!(
            f.tracker.search_calls.lock().unwrap().len(),
            1,
            "not asked again at once"
        );
    }

    #[tokio::test]
    async fn a_search_that_answers_without_an_item_is_not_asked_again_at_once() {
        let f = fixture(true, vec![]).await;
        arc_with_properties(&f, &[("Level", "21")]);
        f.tracker
            .searches
            .lock()
            .unwrap()
            .insert(ID_ARC.into(), Ok(found(ID_ARC, TrackedState::Active, None)));
        f.page("Arc").await;
        f.uc.refresh_queued().await.unwrap();
        f.uc.refresh_queued().await.unwrap();
        assert_eq!(f.tracker.search_calls.lock().unwrap().len(), 1);
        assert_eq!(f.page("Arc").await.kind, None);
    }

    #[tokio::test]
    async fn only_a_plain_gem_is_a_skill_gem() {
        let f = fixture(true, vec![]).await;
        arc_with_properties(&f, &[("Quality", "+20%")]);
        {
            let mut searches = f.tracker.searches.lock().unwrap();
            let found = searches.get_mut(ID_ARC).unwrap().as_mut().unwrap();
            let item = found
                .latest
                .as_mut()
                .unwrap()
                .cheapest_item
                .as_mut()
                .unwrap();
            item.rarity = Some("rare".into());
        }
        f.page("Arc").await;
        f.uc.refresh_queued().await.unwrap();
        assert_eq!(f.page("Arc").await.kind, None, "not clearly a gem");
    }

    #[tokio::test]
    async fn the_last_image_stays_while_there_is_no_fresh_snapshot() {
        let f = fixture(true, vec![]).await;
        arc_with_properties(&f, &[("Level", "21")]);
        assert_eq!(
            f.page("Arc")
                .await
                .icon
                .map(|i| i.as_str().to_string())
                .as_deref(),
            Some(ARC_ICON)
        );
        *f.tracker.latest.lock().unwrap() = Some(Ok(LatestPrices {
            items: vec![LatestItem {
                id: id(ID_ARC),
                state: TrackedState::Dormant,
                latest: None,
            }],
            not_found: vec![],
        }));
        f.uc.refresh_queued().await.unwrap();
        let v = f.page("Arc").await;
        assert_eq!(v.buy, None);
        assert_eq!(
            v.icon.map(|i| i.as_str().to_string()).as_deref(),
            Some(ARC_ICON)
        );
    }

    #[tokio::test]
    async fn cached_only_never_registers() {
        let f = fixture(true, vec![]).await;
        let v =
            f.uc.compare(&l(), &gem("Spark"), TradeLookup::CachedOnly)
                .await
                .unwrap();
        assert_eq!(f.registered(), 0);
        assert_eq!(v.problem, Some(TradeProblem::NotSearched));
        assert!(v.estimate.is_some(), "the craft side needs no search");
        assert_eq!((v.buy, v.verdict), (None, None));
    }

    #[tokio::test]
    async fn rendering_a_page_registers_nothing_and_its_lookup_registers_a_gem_once() {
        let f = fixture(true, vec![]).await;
        f.lists("Spark", ID_SPARK, None);
        f.uc.compare(&l(), &gem("Spark"), TradeLookup::IfStale)
            .await
            .unwrap();
        assert_eq!(f.registered(), 0, "the page doesn't wait on the tracker");
        for _ in 0..3 {
            f.uc.register_for_page(&l(), &gem("Spark")).await.unwrap();
        }
        assert_eq!(f.registered(), 1);
        // Pending and silent for a while: a page doesn't ask again.
        f.uc.register_for_page(&l(), &gem("Spark")).await.unwrap();
        assert_eq!(f.registered(), 1);
    }

    #[tokio::test]
    async fn page_lookups_register_only_a_few_gems_an_hour() {
        let f = fixture(true, vec![]).await;
        for i in 0..25 {
            f.tracker.registers.lock().unwrap().insert(
                format!("query of Gem{i}"),
                Ok(found(&format!("{i:032x}"), TrackedState::Pending, None)),
            );
        }
        for i in 0..25 {
            f.uc.register_for_page(&l(), &gem(&format!("Gem{i}")))
                .await
                .unwrap();
        }
        assert_eq!(f.registered(), 20);
    }

    #[tokio::test]
    async fn a_gem_names_failure_is_told_apart_from_a_price_still_coming() {
        let f = fixture(true, vec![]).await;
        f.gems
            .failing
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let v = f.page("Spark").await;
        assert_eq!(v.problem, Some(TradeProblem::NamesUnavailable));
        assert_eq!(f.registered(), 0);
    }

    #[tokio::test]
    async fn unknown_gems_are_reported_and_never_registered() {
        let f = fixture(true, vec![]).await;
        let v = f.page("Not A Gem").await;
        assert_eq!(v.problem, Some(TradeProblem::UnknownGem));
        assert_eq!(v.search_url, None);
        assert_eq!(f.registered(), 0);
        f.page("Not A Gem").await;
        assert_eq!(*f.gems.asked.lock().unwrap(), 1, "the answer is kept");
    }

    #[tokio::test]
    async fn what_the_tracker_says_becomes_the_problem() {
        let f = fixture(true, vec![]).await;
        f.lists(
            "Spark",
            ID_SPARK,
            Some(price(None, TrackedOutcome::NoListings, 0)),
        );
        let v = f.page("Spark").await;
        assert_eq!(v.problem, Some(TradeProblem::NoListings));
        assert_eq!(v.verdict, None);

        f.tracker.registers.lock().unwrap().insert(
            "query of Arc".into(),
            Err(TrackerError::Rejected("unknown league".into())),
        );
        let v = f.page("Arc").await;
        assert_eq!(v.problem, Some(TradeProblem::NotTracked));

        let mut old = price(Some(5.0), TrackedOutcome::Priced, 3);
        old.taken_at = now() - Duration::days(3);
        f.tracker.registers.lock().unwrap().insert(
            "query of Herald of Ice".into(),
            Ok(found(ID_HERALD, TrackedState::Active, Some(old))),
        );
        let v = f.page("Herald of Ice").await;
        assert_eq!(v.problem, Some(TradeProblem::TooOld));
        assert_eq!(v.buy, None);
    }

    #[tokio::test]
    async fn without_a_tracker_there_is_no_buy_price() {
        let f = fixture(false, vec![(l(), "Spark 21/20".into())]).await;
        let v = f.page("Spark").await;
        assert_eq!(v.problem, Some(TradeProblem::NoTracker));
        assert_eq!(v.buy, None);
        assert!(v.estimate.is_some(), "the craft side needs no tracker");
        assert_eq!(f.uc.refresh_queued().await.unwrap(), 0);
        assert!(!f.uc.refresh_one(&l(), &gem("Spark")).await.unwrap());
    }

    #[tokio::test]
    async fn missing_input_prices_leave_no_estimate() {
        let f = fixture(true, vec![]).await;
        let other = L::standard();
        let v =
            f.uc.compare(&other, &gem("Spark"), TradeLookup::CachedOnly)
                .await
                .unwrap();
        assert_eq!(v.estimate, None);
    }

    #[tokio::test]
    async fn refresh_queued_registers_each_open_gem_once_then_reads_their_prices() {
        let open = vec![
            (l(), "Spark 21/20".to_string()),
            (l(), "spark 21/20".to_string()),
            (l(), "Mageblood".to_string()),
            (l(), "Herald of Ice 21/20".to_string()),
        ];
        let f = fixture(true, open).await;
        f.lists("Spark", ID_SPARK, None);
        f.lists("Herald of Ice", ID_HERALD, None);
        assert_eq!(f.uc.refresh_queued().await.unwrap(), 2);
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        *f.tracker.latest.lock().unwrap() = Some(Ok(LatestPrices {
            items: vec![
                LatestItem {
                    id: id(ID_SPARK),
                    state: TrackedState::Active,
                    latest: Some(price(Some(1950.0), TrackedOutcome::Priced, 3)),
                },
                LatestItem {
                    id: id(ID_HERALD),
                    state: TrackedState::Active,
                    latest: Some(price(Some(5000.0), TrackedOutcome::Priced, 2)),
                },
            ],
            not_found: vec![],
        }));
        assert_eq!(f.uc.refresh_queued().await.unwrap(), 0);
        assert_eq!(f.registered(), 2, "not registered again");
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        let v =
            f.uc.compare(&l(), &gem("Spark"), TradeLookup::CachedOnly)
                .await
                .unwrap();
        assert_eq!(v.buy.map(|b| b.exalted), Some(1950.0));
    }

    #[tokio::test]
    async fn a_gem_looked_up_on_a_page_is_still_read_by_the_next_passes() {
        let f = fixture(true, vec![]).await;
        f.lists("Spark", ID_SPARK, None);
        f.page("Spark").await;
        *f.tracker.latest.lock().unwrap() = Some(Ok(LatestPrices {
            items: vec![LatestItem {
                id: id(ID_SPARK),
                state: TrackedState::Active,
                latest: Some(price(Some(1950.0), TrackedOutcome::Priced, 3)),
            }],
            not_found: vec![],
        }));
        f.uc.refresh_queued().await.unwrap();
        let v =
            f.uc.compare(&l(), &gem("Spark"), TradeLookup::CachedOnly)
                .await
                .unwrap();
        assert_eq!(v.buy.map(|b| b.exalted), Some(1950.0));
        assert_eq!(f.registered(), 1);
    }

    #[tokio::test]
    async fn a_purchased_gem_keeps_its_price_through_later_passes() {
        let f = fixture(true, vec![]).await;
        f.lists("Spark", ID_SPARK, None);
        f.uc.refresh_one(&l(), &gem("Spark")).await.unwrap();
        f.queues.add_purchased(&l(), Some("Spark 21/20"), None);
        *f.tracker.latest.lock().unwrap() = Some(Ok(LatestPrices {
            items: vec![LatestItem {
                id: id(ID_SPARK),
                state: TrackedState::Active,
                latest: Some(price(Some(1950.0), TrackedOutcome::Priced, 3)),
            }],
            not_found: vec![],
        }));
        for _ in 0..3 {
            f.uc.refresh_queued().await.unwrap();
        }
        let v =
            f.uc.compare(&l(), &gem("Spark"), TradeLookup::CachedOnly)
                .await
                .unwrap();
        assert_eq!(v.buy.map(|b| b.exalted), Some(1950.0));
        assert_eq!(f.registered(), 1);
    }

    #[tokio::test]
    async fn refresh_one_announces_new_prices_once() {
        let f = fixture(true, vec![]).await;
        f.lists(
            "Spark",
            ID_SPARK,
            Some(price(Some(10.0), TrackedOutcome::Priced, 1)),
        );
        assert!(f.uc.refresh_one(&l(), &gem("Spark")).await.unwrap());
        assert_eq!(f.events.take(), [DomainEvent::PricesRefreshed]);
        assert!(!f.uc.refresh_one(&l(), &gem("Spark")).await.unwrap());
        assert_eq!(f.events.take(), Vec::new());
    }
}
