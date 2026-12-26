//! 21/20 gem buy prices from poe-trade-tracker, and only from it (ADR 0018).
//!
//! The gem's search is the one the trade site would run (see `GemSearches`),
//! registered with the tracker by query. Prices are read through the same
//! sync as trade links; a gem the trade site doesn't know is never registered.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use poe_queue_domain::crafting::gem::{GemKind, GemTarget};
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::league::League;
use poe_queue_domain::time::{Duration, Timestamp, now};
use tracing::warn;

use super::tracked::{Pacing, Standing, Tracked};
use crate::port::inbound::crafting::{CraftServiceError, RefreshGemPrices, TradeProblem};
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::gem_kind_repo::GemKindRepository;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::spirit_gems::SpiritGems;
use crate::port::outbound::tracked_search_repo::{SearchKey, SearchKind, TrackedSearchRepository};
use crate::port::outbound::tracker::{PriceTracker, Realm, TrackedOutcome, TrackerQuery};
use crate::port::outbound::trade::{GemSearch, GemSearches};

/// How long the trade site's lack of a gem is remembered before asking its
/// list again (the list itself is kept for a day).
const UNKNOWN_FOR: Duration = Duration::hours(6);
/// Names people type are kept only up to this many, then forgotten.
const MOST_NAMES: usize = 4096;
/// How long a gem looked up on the price check page keeps being read.
const LOOKED_UP_FOR: Duration = Duration::hours(1);
/// How long a failed load of the gem names is shown as such.
const NAMES_FAILED_FOR: Duration = Duration::minutes(10);
/// Gems remembered with an image, before they are forgotten.
const MOST_REMEMBERED: usize = 4096;

/// A gem's buy price as the tracker has it, or why there is none.
#[derive(Debug, Clone, PartialEq)]
pub struct GemQuote {
    /// The gem as the trade site spells it, once it is known to it.
    pub name: Option<String>,
    pub price_exalted: Option<f64>,
    pub listings: u32,
    pub fetched_at: Option<Timestamp>,
    /// The search on the trade website.
    pub search_url: Option<String>,
    /// The cheapest listing's image.
    pub icon: Option<ItemIcon>,
    pub problem: Option<TradeProblem>,
}

enum Resolved {
    Unknown(Timestamp),
    Found(GemSearch),
}

/// Where a gem's name and kind come from.
pub struct GemSources {
    /// The gems the trade site lists.
    pub names: Arc<dyn GemSearches>,
    /// The gems poe2db lists as spirit gems.
    pub spirit: Arc<dyn SpiritGems>,
    /// The kinds settled so far.
    pub kinds: Arc<dyn GemKindRepository>,
}

pub struct TrackedGemPrices {
    tracked: Tracked,
    gems: Arc<dyn GemSearches>,
    queues: Arc<dyn QueueRepository>,
    kinds: Arc<dyn GemKindRepository>,
    spirit: Arc<dyn SpiritGems>,
    resolved: Mutex<HashMap<SearchKey, Resolved>>,
    /// Gems asked about on a page, and when.
    looked_up: Mutex<HashMap<SearchKey, Timestamp>>,
    /// Page registrations under way, so one gem asked for again and again
    /// is registered once.
    in_flight: Mutex<HashSet<SearchKey>>,
    /// When the gem names last failed to load, if they have since not loaded.
    names_failed: Mutex<Option<Timestamp>>,
    /// The last image each gem's cheapest listing showed, kept while there is
    /// no fresh snapshot (ADR 0013).
    icons: Mutex<HashMap<SearchKey, ItemIcon>>,
}

/// poe2db may write an apostrophe the typographic way, the trade site doesn't.
fn straight(name: &str) -> String {
    name.replace(['\u{2019}', '\u{2018}'], "'")
}

pub(crate) fn key(league: &League, target: &GemTarget) -> SearchKey {
    (league.as_str().to_string(), target.key())
}

impl TrackedGemPrices {
    pub fn new(
        tracker: Arc<dyn PriceTracker>,
        searches: Arc<dyn TrackedSearchRepository>,
        sources: GemSources,
        queues: Arc<dyn QueueRepository>,
        events: Arc<dyn EventPublisher>,
        pacing: Pacing,
    ) -> Self {
        Self {
            tracked: Tracked::new(SearchKind::Gem, tracker, searches, events, pacing),
            gems: sources.names,
            queues,
            kinds: sources.kinds,
            spirit: sources.spirit,
            resolved: Mutex::new(HashMap::new()),
            looked_up: Mutex::new(HashMap::new()),
            in_flight: Mutex::new(HashSet::new()),
            names_failed: Mutex::new(None),
            icons: Mutex::new(HashMap::new()),
        }
    }

    fn resolved(&self) -> MutexGuard<'_, HashMap<SearchKey, Resolved>> {
        self.resolved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The trade site's search for a gem, `None` when it has no such gem;
    /// `None` too, logged, when the site can't be asked.
    async fn search_of(&self, league: &League, target: &GemTarget) -> Option<GemSearch> {
        let k = key(league, target);
        match self.resolved().get(&k) {
            Some(Resolved::Found(search)) => return Some(search.clone()),
            Some(Resolved::Unknown(at)) if now() - *at < UNKNOWN_FOR => return None,
            _ => {}
        }
        match self.gems.find(league, target).await {
            Ok(found) => {
                *self
                    .names_failed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                let mut resolved = self.resolved();
                if resolved.len() >= MOST_NAMES {
                    // What people typed that isn't a gem goes; the gems stay.
                    resolved.retain(|_, r| matches!(r, Resolved::Found(_)));
                    if resolved.len() >= MOST_NAMES {
                        resolved.clear();
                    }
                }
                resolved.insert(
                    k,
                    found
                        .clone()
                        .map_or_else(|| Resolved::Unknown(now()), Resolved::Found),
                );
                found
            }
            Err(e) => {
                let was_failing = self
                    .names_failed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .replace(now());
                // Once per outage, not once per gem and pass.
                if was_failing.is_none() {
                    warn!(gem = %target, error = %e, "gem names not read");
                }
                None
            }
        }
    }

    fn query_of(league: &League, search: &GemSearch) -> TrackerQuery {
        TrackerQuery::Query {
            realm: Realm::Poe2,
            league: league.as_str().to_string(),
            json: search.query.clone(),
        }
    }

    /// What a board or page shows for a gem, from memory.
    pub fn quote(&self, league: &League, target: &GemTarget) -> GemQuote {
        let k = key(league, target);
        let mut quote = self.quote_of(&k);
        let mut icons = self
            .icons
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match &quote.icon {
            Some(icon) => {
                if icons.len() >= MOST_REMEMBERED {
                    icons.clear();
                }
                icons.insert(k, icon.clone());
            }
            None => quote.icon = icons.get(&k).cloned(),
        }
        quote
    }

    fn quote_of(&self, k: &SearchKey) -> GemQuote {
        let k = k.clone();
        let (name, search_url) = match self.resolved().get(&k) {
            Some(Resolved::Found(s)) => (Some(s.name.clone()), Some(s.url.clone())),
            Some(Resolved::Unknown(at)) if now() - *at < UNKNOWN_FOR => {
                return GemQuote {
                    name: None,
                    price_exalted: None,
                    listings: 0,
                    fetched_at: None,
                    search_url: None,
                    icon: None,
                    problem: Some(TradeProblem::UnknownGem),
                };
            }
            _ => (None, None),
        };
        let names_failed = self
            .names_failed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some_and(|at| now() - at < NAMES_FAILED_FOR);
        if name.is_none() && names_failed {
            return GemQuote {
                name: None,
                price_exalted: None,
                listings: 0,
                fetched_at: None,
                search_url: None,
                icon: None,
                problem: Some(TradeProblem::NamesUnavailable),
            };
        }
        let none = |problem| GemQuote {
            name: name.clone(),
            price_exalted: None,
            listings: 0,
            fetched_at: None,
            search_url: search_url.clone(),
            icon: None,
            problem: Some(problem),
        };
        match self.tracked.standing(&k) {
            Standing::Refused => none(TradeProblem::NotTracked),
            Standing::TrackerDown | Standing::Silent => none(TradeProblem::Unavailable),
            Standing::Pending => none(TradeProblem::NotSearched),
            Standing::Unrecognised => none(TradeProblem::Unrecognised),
            Standing::Dormant => none(TradeProblem::Dormant),
            Standing::Ended => none(TradeProblem::Ended),
            Standing::OtherCurrency => none(TradeProblem::OtherCurrency),
            Standing::TooOld => none(TradeProblem::TooOld),
            Standing::Latest(latest) => {
                let price = match latest.outcome {
                    TrackedOutcome::Priced => latest.median,
                    _ => None,
                };
                let problem = match latest.outcome {
                    TrackedOutcome::Priced => price.is_none().then_some(TradeProblem::NoListings),
                    TrackedOutcome::NoListings => Some(TradeProblem::NoListings),
                    TrackedOutcome::Expired => Some(TradeProblem::Expired),
                    TrackedOutcome::NoRates => Some(TradeProblem::NoRates),
                    TrackedOutcome::Unknown => Some(TradeProblem::Unrecognised),
                };
                GemQuote {
                    name,
                    price_exalted: price,
                    listings: latest.total,
                    fetched_at: Some(latest.taken_at),
                    search_url,
                    icon: latest.cheapest_item.as_ref().and_then(|i| i.icon.clone()),
                    problem,
                }
            }
        }
    }

    /// A page asks about a gem: resolve its name and keep reading its price
    /// for a while. Registers nothing: that is `register_for_page`, which a
    /// page doesn't wait for.
    pub async fn note_lookup(&self, league: &League, target: &GemTarget) {
        if self.search_of(league, target).await.is_none() {
            return;
        }
        let mut looked_up = self
            .looked_up
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if looked_up.len() >= MOST_NAMES {
            looked_up.clear();
        }
        looked_up.insert(key(league, target), now());
    }
}

#[async_trait]
impl RefreshGemPrices for TrackedGemPrices {
    async fn refresh_one(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<bool, CraftServiceError> {
        self.tracked.ensure_loaded().await?;
        let Some(search) = self.search_of(league, target).await else {
            return Ok(false);
        };
        Ok(self
            .tracked
            .register_new(&key(league, target), &Self::query_of(league, &search), true)
            .await)
    }

    async fn register_for_page(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<bool, CraftServiceError> {
        let k = key(league, target);
        if !self
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(k.clone())
        {
            return Ok(false);
        }
        let done = async {
            let Some(search) = self.search_of(league, target).await else {
                return false;
            };
            self.tracked
                .register_for_page(&k, &Self::query_of(league, &search))
                .await
        }
        .await;
        self.in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&k);
        Ok(done)
    }

    async fn read_queued(&self) -> Result<(), CraftServiceError> {
        let mark = self.tracked.mark();
        let wanted = self.wanted().await?;
        Ok(self.tracked.read_pass(mark, &wanted).await?)
    }

    async fn register_queued(&self) -> Result<usize, CraftServiceError> {
        let wanted = self.wanted().await?;
        let registered = self.tracked.register_pass(&wanted).await;
        // The list needs no tracker, so an outage doesn't hold kinds back.
        self.learn_kinds(&wanted).await;
        Ok(registered?)
    }
}

impl TrackedGemPrices {
    /// Settle the kind of the wanted gems from poe2db's list of spirit gems
    /// (ADR 0019): a gem on it is a spirit gem, and a gem the trade site
    /// lists that isn't on it is a skill gem. Without a list nothing is
    /// decided, and the kinds already stored stay.
    async fn learn_kinds(&self, wanted: &[(SearchKey, Option<TrackerQuery>)]) {
        let Ok(list) = self.spirit.names().await else {
            return;
        };
        let spirit: HashSet<String> = list
            .iter()
            .filter_map(|name| GemTarget::new(&straight(name)).ok())
            .map(|t| t.key())
            .collect();
        let mut seen = HashSet::new();
        let mut gems = Vec::new();
        for (k, _) in wanted {
            let Ok(target) = GemTarget::new(&k.1) else {
                continue;
            };
            let on_the_site = matches!(self.resolved().get(k), Some(Resolved::Found(_)));
            let kind = if spirit.contains(&target.key()) {
                GemKind::Spirit
            } else if on_the_site {
                GemKind::Skill
            } else {
                continue;
            };
            if seen.insert(target.key()) {
                gems.push((target, kind));
            }
        }
        let targets: Vec<GemTarget> = gems.iter().map(|(t, _)| t.clone()).collect();
        let known = match self.kinds.find_many(&targets).await {
            Ok(known) => known,
            Err(e) => {
                warn!(error = %e, "gem kinds not read");
                return;
            }
        };
        let mut changed = false;
        for (target, kind) in gems {
            let stored = known.get(&target.key());
            if stored == Some(&kind) {
                continue;
            }
            if stored == Some(&GemKind::Spirit) {
                warn!(gem = %target, "poe2db's list no longer has a spirit gem: now a skill gem");
            }
            match self.kinds.save(&target, kind).await {
                Ok(()) => changed = true,
                Err(e) => warn!(gem = %target, error = %e, "gem kind not kept"),
            }
        }
        if changed {
            self.tracked.announce();
        }
    }

    /// The gems to keep: those of open entries first, with their queries,
    /// then those page lookups asked about lately, which only pages register.
    async fn wanted(&self) -> Result<Vec<(SearchKey, Option<TrackerQuery>)>, CraftServiceError> {
        let mut seen = std::collections::HashSet::new();
        let mut wanted = Vec::new();
        // A bought entry's gem stays wanted, so its price stays; only an
        // open entry has its search registered.
        let mut names = self.queues.custom_names().await?;
        names.sort_by_key(|(_, _, open)| !open);
        for (league, name, open) in names {
            let Some(target) = GemTarget::from_entry_name(&name) else {
                continue;
            };
            let k = key(&league, &target);
            if !seen.insert(k.clone()) {
                continue;
            }
            // A gem the names can't give a query for yet is kept, not forgotten.
            let query = if open {
                self.search_of(&league, &target)
                    .await
                    .map(|s| Self::query_of(&league, &s))
            } else {
                None
            };
            wanted.push((k, query));
        }
        let looked_up: Vec<_> = {
            let mut looked_up = self
                .looked_up
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            looked_up.retain(|_, at| now() - *at < LOOKED_UP_FOR);
            looked_up.keys().cloned().collect()
        };
        for k in looked_up {
            if !seen.insert(k.clone()) {
                continue;
            }
            wanted.push((k, None));
        }
        Ok(wanted)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;
    use crate::port::outbound::events::RecordedEvents;
    use crate::port::outbound::spirit_gems::{SpiritGems, SpiritGemsError};
    use crate::port::outbound::tracker::{
        TrackedItem, TrackedPrice, TrackedSearch, TrackedState, TrackerId,
    };
    use crate::port::outbound::trade::TradeError;
    use crate::testing::{FakeTracker, MemGemKinds, MemQueues, MemTrackedSearches};
    use crate::usecase::tracked::RegistrationGate;

    #[derive(Default)]
    struct CountingNames(AtomicU32);

    #[async_trait]
    impl GemSearches for CountingNames {
        async fn find(
            &self,
            _: &League,
            target: &GemTarget,
        ) -> Result<Option<GemSearch>, TradeError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(Some(search(target.name())))
        }
    }

    struct NoSpiritList;

    #[async_trait]
    impl SpiritGems for NoSpiritList {
        async fn names(&self) -> Result<Arc<HashSet<String>>, SpiritGemsError> {
            Err(SpiritGemsError("down".into()))
        }
    }

    fn search(name: &str) -> GemSearch {
        GemSearch {
            name: name.into(),
            query: format!("query of {name}"),
            url: format!("https://trade.test/{name}"),
        }
    }

    fn league() -> League {
        League::new("Standard").unwrap()
    }

    fn gem(name: &str) -> GemTarget {
        GemTarget::new(name).unwrap()
    }

    struct Rig {
        gems: TrackedGemPrices,
        names: Arc<CountingNames>,
        tracker: Arc<FakeTracker>,
    }

    fn rig() -> Rig {
        let names = Arc::new(CountingNames::default());
        let tracker = Arc::new(FakeTracker::default());
        let gems = TrackedGemPrices::new(
            tracker.clone(),
            Arc::new(MemTrackedSearches::default()),
            GemSources {
                names: names.clone(),
                spirit: Arc::new(NoSpiritList),
                kinds: Arc::new(MemGemKinds::default()),
            },
            Arc::new(MemQueues::default()),
            Arc::new(RecordedEvents::default()),
            Pacing {
                register_limit: 10,
                fresh_for: Duration::minutes(15),
                gate: RegistrationGate::new(),
            },
        );
        Rig {
            gems,
            names,
            tracker,
        }
    }

    impl Rig {
        fn asked(&self) -> u32 {
            self.names.0.load(Ordering::SeqCst)
        }
    }

    fn many_found(n: usize) -> HashMap<SearchKey, Resolved> {
        (0..n)
            .map(|i| {
                (
                    ("Standard".to_string(), format!("g{i}")),
                    Resolved::Found(search("x")),
                )
            })
            .collect()
    }

    fn many_unknown(n: usize) -> HashMap<SearchKey, Resolved> {
        (0..n)
            .map(|i| {
                (
                    ("Standard".to_string(), format!("g{i}")),
                    Resolved::Unknown(now()),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn a_gem_the_trade_site_knows_is_asked_about_once() {
        let r = rig();
        let first = r.gems.search_of(&league(), &gem("Spark")).await;
        assert_eq!(first, Some(search("Spark")));
        assert_eq!(r.gems.search_of(&league(), &gem("Spark")).await, first);
        assert_eq!(r.asked(), 1);
    }

    #[tokio::test]
    async fn a_gem_the_trade_site_lacked_is_asked_about_again_after_six_hours() {
        let r = rig();
        let k = key(&league(), &gem("Spark"));
        r.gems
            .resolved()
            .insert(k.clone(), Resolved::Unknown(now()));
        assert_eq!(r.gems.search_of(&league(), &gem("Spark")).await, None);
        assert_eq!(r.asked(), 0, "remembered as unknown");
        assert_eq!(
            r.gems.quote(&league(), &gem("Spark")).problem,
            Some(TradeProblem::UnknownGem)
        );
        r.gems
            .resolved()
            .insert(k, Resolved::Unknown(now() - Duration::hours(7)));
        assert_ne!(
            r.gems.quote(&league(), &gem("Spark")).problem,
            Some(TradeProblem::UnknownGem),
            "the old answer no longer stands"
        );
        assert_eq!(
            r.gems.search_of(&league(), &gem("Spark")).await,
            Some(search("Spark"))
        );
        assert_eq!(r.asked(), 1);
    }

    #[tokio::test]
    async fn the_remembered_names_are_trimmed_when_there_are_too_many() {
        let r = rig();
        *r.gems.resolved() = many_unknown(MOST_NAMES);
        r.gems.search_of(&league(), &gem("Spark")).await;
        assert_eq!(r.gems.resolved().len(), 1, "what people typed is forgotten");

        *r.gems.resolved() = many_found(MOST_NAMES - 1);
        r.gems.resolved().extend(
            many_unknown(MOST_NAMES + 5)
                .into_iter()
                .map(|(k, v)| (("Other".into(), k.1), v)),
        );
        r.gems.search_of(&league(), &gem("Spark")).await;
        assert_eq!(r.gems.resolved().len(), MOST_NAMES, "the gems stay");

        *r.gems.resolved() = many_found(MOST_NAMES);
        r.gems.search_of(&league(), &gem("Arc")).await;
        assert_eq!(r.gems.resolved().len(), 1, "all of them if need be");
    }

    #[tokio::test]
    async fn looked_up_gems_are_forgotten_when_there_are_too_many() {
        let r = rig();
        for i in 0..MOST_NAMES {
            r.gems
                .looked_up
                .lock()
                .unwrap()
                .insert(("Standard".to_string(), format!("g{i}")), now());
        }
        r.gems.note_lookup(&league(), &gem("Spark")).await;
        assert_eq!(r.gems.looked_up.lock().unwrap().len(), 1);
        r.gems.note_lookup(&league(), &gem("Arc")).await;
        assert_eq!(r.gems.looked_up.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn remembered_images_are_forgotten_when_there_are_too_many() {
        let r = rig();
        let icon = ItemIcon::parse("https://web.poecdn.com/a.png").unwrap();
        r.tracker.registers.lock().unwrap().insert(
            "query of Spark".into(),
            Ok(TrackedSearch {
                id: TrackerId::parse("1e78fd4b61b6b51320a9c4d1aa774b54").unwrap(),
                state: TrackedState::Active,
                latest: Some(TrackedPrice {
                    taken_at: now(),
                    outcome: crate::port::outbound::tracker::TrackedOutcome::Priced,
                    median: Some(2.0),
                    cheapest: Some(2.0),
                    total: 1,
                    currency: "exalted".into(),
                    cheapest_item: Some(TrackedItem {
                        name: None,
                        type_line: "Spark".into(),
                        base_type: None,
                        rarity: None,
                        icon: Some(icon.clone()),
                    }),
                }),
                next_refresh_at: None,
            }),
        );
        let target = gem("Spark");
        r.gems.search_of(&league(), &target).await;
        r.gems
            .tracked
            .register_new(
                &key(&league(), &target),
                &TrackedGemPrices::query_of(&league(), &search("Spark")),
                true,
            )
            .await;
        let other = || ("Standard".to_string(), "other".to_string());
        r.gems.icons.lock().unwrap().insert(other(), icon.clone());
        assert_eq!(r.gems.quote(&league(), &target).icon, Some(icon.clone()));
        assert_eq!(r.gems.icons.lock().unwrap().len(), 2, "room for both");
        {
            let mut icons = r.gems.icons.lock().unwrap();
            icons.clear();
            icons.extend(
                (0..MOST_REMEMBERED)
                    .map(|i| (("Standard".to_string(), format!("g{i}")), icon.clone())),
            );
        }
        r.gems.quote(&league(), &target);
        assert_eq!(r.gems.icons.lock().unwrap().len(), 1);
    }
}
