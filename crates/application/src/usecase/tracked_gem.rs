//! 21/20 gem buy prices from poe-trade-tracker, and only from it (ADR 0018).
//!
//! The gem's search is the one the trade site would run (see `GemSearches`),
//! registered with the tracker by query. Prices are read through the same
//! sync as trade links; a gem the trade site doesn't know is never registered.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::league::League;
use poe_queue_domain::time::{Duration, Timestamp, now};
use tracing::warn;

use super::tracked::{Pacing, Standing, Tracked};
use crate::port::inbound::crafting::{CraftServiceError, RefreshGemPrices, TradeProblem};
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::queue_repo::QueueRepository;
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
    resolved: Mutex<HashMap<SearchKey, Resolved>>,
    /// Gems asked about on a page, and when.
    looked_up: Mutex<HashMap<SearchKey, Timestamp>>,
    /// Page registrations under way, so one gem asked for again and again
    /// is registered once.
    in_flight: Mutex<HashSet<SearchKey>>,
    /// When the gem names last failed to load, if they have since not loaded.
    names_failed: Mutex<Option<Timestamp>>,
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
        events: Arc<dyn EventPublisher>,
        pacing: Pacing,
    ) -> Self {
        Self {
            tracked: Tracked::new(SearchKind::Gem, tracker, searches, events, pacing),
            gems,
            queues,
            resolved: Mutex::new(HashMap::new()),
            looked_up: Mutex::new(HashMap::new()),
            in_flight: Mutex::new(HashSet::new()),
            names_failed: Mutex::new(None),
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
        let (name, search_url) = match self.resolved().get(&k) {
            Some(Resolved::Found(s)) => (Some(s.name.clone()), Some(s.url.clone())),
            Some(Resolved::Unknown(at)) if now() - *at < UNKNOWN_FOR => {
                return GemQuote {
                    name: None,
                    price_exalted: None,
                    listings: 0,
                    fetched_at: None,
                    search_url: None,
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
                problem: Some(TradeProblem::NamesUnavailable),
            };
        }
        let none = |problem| GemQuote {
            name: name.clone(),
            price_exalted: None,
            listings: 0,
            fetched_at: None,
            search_url: search_url.clone(),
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
        Ok(self.tracked.register_pass(&wanted).await?)
    }
}

impl TrackedGemPrices {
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
