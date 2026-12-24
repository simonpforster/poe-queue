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

use super::tracked::{ItemRead, Pacing, Standing, Tracked};
use crate::port::inbound::crafting::{CraftServiceError, RefreshGemPrices, TradeProblem};
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::gem_kind_repo::GemKindRepository;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::tracked_search_repo::{SearchKey, SearchKind, TrackedSearchRepository};
use crate::port::outbound::tracker::{
    PriceTracker, Realm, TrackedItem, TrackedOutcome, TrackerError, TrackerQuery,
};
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
/// Most gems whose kind is read from the tracker in one pass.
const KINDS_PER_PASS: usize = 20;
/// How long a gem whose kind could not be settled is left alone.
const KIND_RETRY_AFTER: Duration = Duration::hours(1);
/// Gems remembered with a retry time or an image, before they are forgotten.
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

pub struct TrackedGemPrices {
    tracked: Tracked,
    gems: Arc<dyn GemSearches>,
    queues: Arc<dyn QueueRepository>,
    kinds: Arc<dyn GemKindRepository>,
    resolved: Mutex<HashMap<SearchKey, Resolved>>,
    /// Gems asked about on a page, and when.
    looked_up: Mutex<HashMap<SearchKey, Timestamp>>,
    /// Page registrations under way, so one gem asked for again and again
    /// is registered once.
    in_flight: Mutex<HashSet<SearchKey>>,
    /// When the gem names last failed to load, if they have since not loaded.
    names_failed: Mutex<Option<Timestamp>>,
    /// Gems whose kind could not be settled, until when they are left alone.
    kind_retry: Mutex<HashMap<String, Timestamp>>,
    /// The last image each gem's cheapest listing showed, kept while there is
    /// no fresh snapshot (ADR 0013).
    icons: Mutex<HashMap<SearchKey, ItemIcon>>,
}

fn key(league: &League, target: &GemTarget) -> SearchKey {
    (league.as_str().to_string(), target.key())
}

impl TrackedGemPrices {
    pub fn new(
        tracker: Arc<dyn PriceTracker>,
        searches: Arc<dyn TrackedSearchRepository>,
        gems: Arc<dyn GemSearches>,
        queues: Arc<dyn QueueRepository>,
        kinds: Arc<dyn GemKindRepository>,
        events: Arc<dyn EventPublisher>,
        pacing: Pacing,
    ) -> Self {
        Self {
            tracked: Tracked::new(SearchKind::Gem, tracker, searches, events, pacing),
            gems,
            queues,
            kinds,
            resolved: Mutex::new(HashMap::new()),
            looked_up: Mutex::new(HashMap::new()),
            in_flight: Mutex::new(HashSet::new()),
            names_failed: Mutex::new(None),
            kind_retry: Mutex::new(HashMap::new()),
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
                warn!(gem = %target, error = %e, "gem names not read");
                *self
                    .names_failed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(now());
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
        let registered = self.tracked.register_pass(&wanted).await?;
        // Last, so reads and registrations are never held up by it.
        self.learn_kinds(&wanted).await;
        Ok(registered)
    }
}

/// Skill or spirit, from the cheapest listing's properties: spirit gems show
/// a `Reservation`, skill gems don't. `None` without properties to go by.
fn kind_of(item: &TrackedItem) -> Option<GemKind> {
    if item.property("Reservation").is_some() {
        return Some(GemKind::Spirit);
    }
    // Without one, only an item that is plainly a gem is a skill gem.
    let gem = item.rarity.as_deref() == Some("gem") || item.property("Level").is_some();
    (gem && !item.properties.is_empty()).then_some(GemKind::Skill)
}

impl TrackedGemPrices {
    /// Read the kind of the wanted gems that have none stored, once each: the
    /// properties are on the search, not on the batch `latest`.
    async fn learn_kinds(&self, wanted: &[(SearchKey, Option<TrackerQuery>)]) {
        // Every league's search of a gem is a candidate: one may have no listing.
        let gems: Vec<(&SearchKey, GemTarget)> = wanted
            .iter()
            .filter_map(|(k, _)| Some((k, GemTarget::new(&k.1).ok()?)))
            .collect();
        let targets: Vec<GemTarget> = gems.iter().map(|(_, t)| t.clone()).collect();
        let known = match self.kinds.find_many(&targets).await {
            Ok(known) => known,
            Err(e) => {
                warn!(error = %e, "gem kinds not read");
                return;
            }
        };
        let mut asked = 0;
        let mut learnt = false;
        let mut done = HashSet::new();
        for (k, target) in gems {
            if known.contains_key(&target.key()) || done.contains(&target.key()) {
                continue;
            }
            if self.kind_retry_pending(&target) {
                continue;
            }
            if asked >= KINDS_PER_PASS {
                break;
            }
            let item = match self.tracked.item_with_properties(k).await {
                Ok(ItemRead::Item(item)) => item,
                Ok(ItemRead::NotAsked) => continue,
                Ok(ItemRead::Empty) => {
                    asked += 1;
                    self.retry_kind_later(&target);
                    continue;
                }
                Err(TrackerError::RateLimited { .. } | TrackerError::Unavailable(_)) => break,
                Err(e) => {
                    asked += 1;
                    self.retry_kind_later(&target);
                    warn!(gem = %target, error = %e, "gem kind not read");
                    continue;
                }
            };
            asked += 1;
            let Some(kind) = kind_of(&item) else {
                self.retry_kind_later(&target);
                continue;
            };
            {
                match self.kinds.save(&target, kind).await {
                    Ok(()) => {
                        learnt = true;
                        done.insert(target.key());
                    }
                    Err(e) => warn!(gem = %target, error = %e, "gem kind not kept"),
                }
            }
        }
        if learnt {
            self.tracked.announce();
        }
    }

    fn kind_retry_pending(&self, target: &GemTarget) -> bool {
        self.kind_retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&target.key())
            .is_some_and(|until| now() < *until)
    }

    fn retry_kind_later(&self, target: &GemTarget) {
        let mut retry = self
            .kind_retry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if retry.len() >= MOST_REMEMBERED {
            retry.clear();
        }
        retry.insert(target.key(), now() + KIND_RETRY_AFTER);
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
