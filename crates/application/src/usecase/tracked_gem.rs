//! 21/20 gem buy prices from poe-trade-tracker, and only from it (ADR 0018).
//!
//! The gem's search is the one the trade site would run (see `GemSearches`),
//! registered with the tracker by query. Prices are read through the same
//! sync as trade links; a gem the trade site doesn't know is never registered.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::league::League;
use poe_queue_domain::time::{Duration, Timestamp, now};
use tracing::warn;

use super::tracked::{Standing, Tracked};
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
    /// Gems asked about on a page, and the league and name to read them by.
    looked_up: Mutex<HashMap<SearchKey, (Timestamp, League, GemTarget)>>,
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
        register_limit: usize,
        fresh_for: Duration,
    ) -> Self {
        Self {
            tracked: Tracked::new(
                SearchKind::Gem,
                tracker,
                searches,
                events,
                register_limit,
                fresh_for,
            ),
            gems,
            queues,
            resolved: Mutex::new(HashMap::new()),
            looked_up: Mutex::new(HashMap::new()),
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
                let mut resolved = self.resolved();
                if resolved.len() >= MOST_NAMES {
                    resolved.clear();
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

    /// Register a gem's search for a page that waits on it, unless a pass is
    /// busy registering. Whether it registered.
    pub async fn ensure(&self, league: &League, target: &GemTarget) -> bool {
        let Some(search) = self.search_of(league, target).await else {
            return false;
        };
        {
            let mut looked_up = self
                .looked_up
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if looked_up.len() >= MOST_NAMES {
                looked_up.clear();
            }
            looked_up.insert(key(league, target), (now(), league.clone(), target.clone()));
        }
        self.tracked
            .register_new(
                &key(league, target),
                &Self::query_of(league, &search),
                false,
            )
            .await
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
        // An entry just added: wait for a pass that is registering.
        Ok(self
            .tracked
            .register_new(&key(league, target), &Self::query_of(league, &search), true)
            .await)
    }

    async fn refresh_queued(&self) -> Result<usize, CraftServiceError> {
        let mut seen = std::collections::HashSet::new();
        let mut wanted = Vec::new();
        for (league, name) in self.queues.open_custom_names().await? {
            let Some(target) = GemTarget::from_entry_name(&name) else {
                continue;
            };
            let k = key(&league, &target);
            if !seen.insert(k.clone()) {
                continue;
            }
            // A gem the names can't give a query for yet is kept, not forgotten.
            let query = self
                .search_of(&league, &target)
                .await
                .map(|s| Self::query_of(&league, &s));
            wanted.push((k, query));
        }
        let looked_up: Vec<_> = {
            let mut looked_up = self
                .looked_up
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            looked_up.retain(|_, (at, ..)| now() - *at < LOOKED_UP_FOR);
            looked_up
                .iter()
                .map(|(k, (_, l, t))| (k.clone(), l.clone(), t.clone()))
                .collect()
        };
        for (k, league, target) in looked_up {
            if !seen.insert(k.clone()) {
                continue;
            }
            let query = self
                .search_of(&league, &target)
                .await
                .map(|s| Self::query_of(&league, &s));
            wanted.push((k, query));
        }
        Ok(self.tracked.pass(wanted).await?)
    }
}
