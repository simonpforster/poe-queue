//! The queue in front of the trade site (ADR 0015): every request waits its
//! turn, in order, and one worker sends them one at a time, so the site's
//! limits are kept by construction. Identical requests wait once.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::{Notify, oneshot};
use tokio::time::Instant;

use poe_queue_application::port::outbound::trade::{
    GemListings, LinkCategories, SearchListings, TradeError, TradePriority, TradeSearch,
};
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::league::League;
use poe_queue_domain::trade::{TradeRequest, TradeSearchLink};

use super::limits::LimitState;
use super::with_jitter;

/// How often a request waits for a rate limit to lift before giving up.
const MAX_LIMIT_HOLDS: u32 = 3;
/// The longest the queue holds itself for a rate limit. A longer one (a
/// penalty of minutes or hours) is reported to the caller instead, who tries
/// again later, as nobody should wait that long behind it.
const MAX_HOLD: Duration = Duration::from_secs(120);
/// The pace the queue is assumed to keep, for telling callers when to try
/// again: about one search per 10s, which is what the limits advertised in
/// ADR 0011 allow over their longest window.
const SECS_PER_REQUEST: u64 = 10;
/// How often queue statistics are logged, while requests keep coming.
const STATS_EVERY: Duration = Duration::from_secs(60);

/// What the site answered, by request kind.
#[derive(Debug, Clone)]
pub enum Outcome {
    Gem(GemListings),
    Link(SearchListings),
}

type Reply = Result<Outcome, TradeError>;

/// What the queue sends: the trade client, or a stand-in in tests.
#[async_trait]
pub trait Upstream: Send + Sync + 'static {
    async fn run(&self, request: &TradeRequest) -> Reply;
    fn link_category(&self, link: &TradeSearchLink) -> Option<ItemCategory>;
    /// The fullest rate-limit window, for logs.
    fn limit_state(&self) -> Option<LimitState>;
}

/// Interactive requests go first; each lane is first come, first served.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lane {
    Interactive,
    Background,
}

impl Lane {
    fn of(priority: TradePriority) -> Self {
        match priority {
            TradePriority::Waiting | TradePriority::Interactive => Self::Interactive,
            TradePriority::Background => Self::Background,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Interactive => "interactive",
            Self::Background => "background",
        }
    }
}

struct Pending {
    waiters: Vec<oneshot::Sender<Reply>>,
    queued_at: Instant,
    lane: Lane,
}

#[derive(Default)]
struct State {
    /// Requests not yet taken by the worker, oldest first.
    interactive: VecDeque<TradeRequest>,
    background: VecDeque<TradeRequest>,
    /// Every request waiting or running, with who waits for it.
    pending: HashMap<TradeRequest, Pending>,
    paused_until: Option<Instant>,
    waited_ms: Vec<u64>,
}

struct Shared<U> {
    upstream: U,
    capacity: usize,
    page_wait: Duration,
    state: Mutex<State>,
    wake: Notify,
}

impl<U: Upstream> Shared<U> {
    /// Log a refused or given up request with what the queue looks like.
    fn warn_refused(&self, reason: &str, lane: Lane, message: &str) {
        let (depth, oldest, paused) = {
            let state = self.state();
            let (depth, oldest) = depth_and_oldest(&state);
            (depth, oldest, paused_for(&state))
        };
        let limit = self.upstream.limit_state();
        tracing::warn!(
            reason,
            lane = lane.name(),
            queue_depth = depth,
            oldest_age_ms = oldest,
            rule = limit.as_ref().map_or("none", |l| l.rule.as_str()),
            rule_state = limit.as_ref().map_or("none", |l| l.state.as_str()),
            paused_for_secs = paused,
            "{message}"
        );
    }
}

impl<U> Shared<U> {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A [`TradeSearch`] that sends its requests through the queue.
pub struct QueuedTradeSearch<U: 'static = super::PoeTradeClient> {
    shared: Arc<Shared<U>>,
}

impl QueuedTradeSearch {
    /// Start the worker. Needs a running tokio runtime.
    #[must_use]
    pub fn new(client: super::PoeTradeClient, capacity: usize, page_wait: Duration) -> Self {
        Self::with_upstream(client, capacity, page_wait)
    }
}

impl<U: Upstream> QueuedTradeSearch<U> {
    pub fn with_upstream(upstream: U, capacity: usize, page_wait: Duration) -> Self {
        let shared = Arc::new(Shared {
            upstream,
            capacity: capacity.max(1),
            page_wait,
            state: Mutex::new(State::default()),
            wake: Notify::new(),
        });
        tokio::spawn(supervise(shared.clone()));
        Self { shared }
    }

    async fn submit(&self, request: TradeRequest, priority: TradePriority) -> Reply {
        let shared = &self.shared;
        let lane = Lane::of(priority);
        let reply = {
            let mut state = shared.state();
            let (tx, rx) = oneshot::channel();
            // Background requests leave a quarter of the queue to people.
            let room = match lane {
                Lane::Interactive => shared.capacity,
                Lane::Background => shared.capacity - shared.capacity / 4,
            };
            if let Some(pending) = state.pending.get_mut(&request) {
                pending.waiters.push(tx);
                // Someone now wants what a refresh was going to fetch.
                if lane == Lane::Interactive && pending.lane == Lane::Background {
                    pending.lane = Lane::Interactive;
                    if state.background.contains(&request) {
                        state.background.retain(|r| *r != request);
                        state.interactive.push_back(request);
                    }
                }
            } else if state.pending.len() >= room {
                drop(state);
                shared.warn_refused("full", lane, "trade request refused");
                return Err(TradeError::QueueFull);
            } else {
                match lane {
                    Lane::Interactive => state.interactive.push_back(request.clone()),
                    Lane::Background => state.background.push_back(request.clone()),
                }
                state.pending.insert(
                    request,
                    Pending {
                        waiters: vec![tx],
                        queued_at: Instant::now(),
                        lane,
                    },
                );
                shared.wake.notify_one();
            }
            rx
        };
        let stopped = || Err(TradeError::Unavailable("trade queue stopped".into()));
        if priority != TradePriority::Waiting {
            return reply.await.unwrap_or_else(|_| stopped());
        }
        // A page waits on this one: it is dropped, and the page told to try
        // again, rather than left hanging.
        if let Ok(reply) = tokio::time::timeout(shared.page_wait, reply).await {
            return reply.unwrap_or_else(|_| stopped());
        }
        shared.warn_refused("max_wait", lane, "trade request waited too long");
        let ahead = shared.state().pending.len() as u64;
        Err(TradeError::RateLimited {
            retry_after_secs: (ahead * SECS_PER_REQUEST).max(SECS_PER_REQUEST),
        })
    }
}

fn depth_and_oldest(state: &State) -> (usize, u64) {
    let oldest = state
        .pending
        .values()
        .map(|p| p.queued_at)
        .min()
        .map_or(0, |at| millis(at.elapsed()));
    (state.pending.len(), oldest)
}

fn paused_for(state: &State) -> u64 {
    state.paused_until.map_or(0, |until| {
        until.saturating_duration_since(Instant::now()).as_secs()
    })
}

fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// The next request that someone still waits for, interactive ones first.
async fn take<U: Upstream>(shared: &Shared<U>) -> (TradeRequest, Lane) {
    loop {
        {
            let mut state = shared.state();
            while let Some(request) = state
                .interactive
                .pop_front()
                .or_else(|| state.background.pop_front())
            {
                let Some(pending) = state.pending.get_mut(&request) else {
                    continue;
                };
                // Callers that gave up (a page closed, a task dropped) don't
                // cost the site a request.
                pending.waiters.retain(|w| !w.is_closed());
                if pending.waiters.is_empty() {
                    state.pending.remove(&request);
                    continue;
                }
                let lane = pending.lane;
                return (request, lane);
            }
        }
        shared.wake.notified().await;
    }
}

/// Keep the worker alive: if a request panics, the ones waiting fail and the
/// worker starts again, rather than every price stalling.
async fn supervise<U: Upstream>(shared: Arc<Shared<U>>) {
    while tokio::spawn(work(shared.clone())).await.is_err() {
        tracing::error!("trade queue worker panicked; failing its requests and restarting");
        let mut state = shared.state();
        state.interactive.clear();
        state.background.clear();
        state.pending.clear();
        state.paused_until = None;
    }
}

fn nobody_waits<U>(shared: &Shared<U>, request: &TradeRequest) -> bool {
    shared
        .state()
        .pending
        .get(request)
        .is_none_or(|p| p.waiters.iter().all(oneshot::Sender::is_closed))
}

async fn work<U: Upstream>(shared: Arc<Shared<U>>) {
    let mut reported = Instant::now();
    loop {
        let (request, lane) = take(&shared).await;
        let reply = send(&shared, &request, lane).await;
        let (waiters, waited, depth) = {
            let mut state = shared.state();
            let Some(pending) = state.pending.remove(&request) else {
                continue;
            };
            let waited = millis(pending.queued_at.elapsed());
            state.waited_ms.push(waited);
            (pending.waiters, waited, state.pending.len())
        };
        tracing::debug!(
            lane = lane.name(),
            waited_ms = waited,
            queue_depth = depth,
            "trade request done"
        );
        if let Some(reply) = reply {
            for waiter in waiters {
                let _ = waiter.send(reply.clone());
            }
        }
        if reported.elapsed() >= STATS_EVERY {
            reported = Instant::now();
            report(&shared);
        }
    }
}

fn report<U>(shared: &Shared<U>) {
    let mut state = shared.state();
    let mut waits = std::mem::take(&mut state.waited_ms);
    waits.sort_unstable();
    tracing::debug!(
        lane = "all",
        queue_depth = state.pending.len(),
        requests = waits.len(),
        wait_p50_ms = waits.get(waits.len() / 2).copied().unwrap_or(0),
        wait_max_ms = waits.last().copied().unwrap_or(0),
        "trade queue statistics"
    );
}

/// Run one request, waiting out rate limits.
/// `None` when nobody waits for it any more.
async fn send<U: Upstream>(
    shared: &Shared<U>,
    request: &TradeRequest,
    lane: Lane,
) -> Option<Reply> {
    let mut holds = 0;
    loop {
        let reply = shared.upstream.run(request).await;
        if nobody_waits(shared, request) {
            return None;
        }
        match reply {
            Err(TradeError::RateLimited { retry_after_secs })
                if holds < MAX_LIMIT_HOLDS && Duration::from_secs(retry_after_secs) <= MAX_HOLD =>
            {
                holds += 1;
                pause(shared, Duration::from_secs(retry_after_secs), lane).await;
            }
            reply => return Some(reply),
        }
    }
}

/// Hold the whole queue until a rate limit lifts.
async fn pause<U: Upstream>(shared: &Shared<U>, wait: Duration, lane: Lane) {
    let wait = with_jitter(wait);
    shared.state().paused_until = Instant::now().checked_add(wait);
    let limit = shared.upstream.limit_state();
    tracing::info!(
        lane = lane.name(),
        paused_for_secs = wait.as_secs(),
        rule = limit.as_ref().map_or("none", |l| l.rule.as_str()),
        rule_state = limit.as_ref().map_or("none", |l| l.state.as_str()),
        "trade queue paused by a rate limit"
    );
    tokio::time::sleep(wait).await;
    shared.state().paused_until = None;
    tracing::info!(lane = lane.name(), "trade queue resumed");
}

#[async_trait]
impl<U: Upstream> TradeSearch for QueuedTradeSearch<U> {
    async fn gem_listings(
        &self,
        league: &League,
        target: &GemTarget,
        priority: TradePriority,
    ) -> Result<GemListings, TradeError> {
        let request = TradeRequest::Gem {
            league: league.clone(),
            target: target.clone(),
        };
        match self.submit(request, priority).await? {
            Outcome::Gem(listings) => Ok(listings),
            Outcome::Link(_) => Err(TradeError::InvalidResponse("wrong answer".into())),
        }
    }

    async fn link_listings(
        &self,
        link: &TradeSearchLink,
        priority: TradePriority,
    ) -> Result<SearchListings, TradeError> {
        match self
            .submit(TradeRequest::Link(link.clone()), priority)
            .await?
        {
            Outcome::Link(listings) => Ok(listings),
            Outcome::Gem(_) => Err(TradeError::InvalidResponse("wrong answer".into())),
        }
    }

    fn link_category(&self, link: &TradeSearchLink) -> Option<ItemCategory> {
        self.shared.upstream.link_category(link)
    }
}

/// Read from the link itself; nothing is sent to the site.
impl<U: Upstream> LinkCategories for QueuedTradeSearch<U> {
    fn category(&self, link: &TradeSearchLink) -> Option<ItemCategory> {
        self.shared.upstream.link_category(link)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fuzz_tests;
