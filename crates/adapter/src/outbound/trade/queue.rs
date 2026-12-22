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
    GemListings, SearchListings, TradeError, TradeSearch,
};
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::league::League;
use poe_queue_domain::trade::{TradeRequest, TradeSearchLink};

use super::limits::LimitState;
use super::with_jitter;

/// Pending requests (waiting or running) when none is configured.
pub const DEFAULT_QUEUE_SIZE: usize = 200;
/// How often a request waits for a rate limit to lift before giving up.
const MAX_LIMIT_HOLDS: u32 = 3;
/// The longest the queue holds itself for a rate limit. A longer one (a
/// penalty of minutes or hours) is reported to the caller instead, who tries
/// again later, as nobody should wait that long behind it.
const MAX_HOLD: Duration = Duration::from_secs(120);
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

struct Pending {
    waiters: Vec<oneshot::Sender<Reply>>,
    queued_at: Instant,
}

#[derive(Default)]
struct State {
    /// Requests not yet taken by the worker, oldest first.
    order: VecDeque<TradeRequest>,
    /// Every request waiting or running, with who waits for it.
    pending: HashMap<TradeRequest, Pending>,
    paused_until: Option<Instant>,
    waited_ms: Vec<u64>,
}

struct Shared<U> {
    upstream: U,
    capacity: usize,
    state: Mutex<State>,
    wake: Notify,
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
    pub fn new(client: super::PoeTradeClient, capacity: usize) -> Self {
        Self::with_upstream(client, capacity)
    }
}

impl<U: Upstream> QueuedTradeSearch<U> {
    pub fn with_upstream(upstream: U, capacity: usize) -> Self {
        let shared = Arc::new(Shared {
            upstream,
            capacity: capacity.max(1),
            state: Mutex::new(State::default()),
            wake: Notify::new(),
        });
        tokio::spawn(supervise(shared.clone()));
        Self { shared }
    }

    async fn submit(&self, request: TradeRequest) -> Reply {
        let shared = &self.shared;
        let reply = {
            let mut state = shared.state();
            let (tx, rx) = oneshot::channel();
            if let Some(pending) = state.pending.get_mut(&request) {
                pending.waiters.push(tx);
            } else if state.pending.len() >= shared.capacity {
                let (depth, oldest) = depth_and_oldest(&state);
                let paused = paused_for(&state);
                drop(state);
                let limit = shared.upstream.limit_state();
                tracing::warn!(
                    reason = "full",
                    queue_depth = depth,
                    oldest_age_ms = oldest,
                    rule = limit.as_ref().map_or("none", |l| l.rule.as_str()),
                    rule_state = limit.as_ref().map_or("none", |l| l.state.as_str()),
                    paused_for_secs = paused,
                    "trade request refused"
                );
                return Err(TradeError::QueueFull);
            } else {
                state.order.push_back(request.clone());
                state.pending.insert(
                    request,
                    Pending {
                        waiters: vec![tx],
                        queued_at: Instant::now(),
                    },
                );
                shared.wake.notify_one();
            }
            rx
        };
        reply
            .await
            .unwrap_or_else(|_| Err(TradeError::Unavailable("trade queue stopped".into())))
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

/// The next request that someone still waits for.
async fn take<U: Upstream>(shared: &Shared<U>) -> TradeRequest {
    loop {
        {
            let mut state = shared.state();
            while let Some(request) = state.order.pop_front() {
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
                return request;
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
        state.order.clear();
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
        let request = take(&shared).await;
        let reply = send(&shared, &request).await;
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
        queue_depth = state.pending.len(),
        requests = waits.len(),
        wait_p50_ms = waits.get(waits.len() / 2).copied().unwrap_or(0),
        wait_max_ms = waits.last().copied().unwrap_or(0),
        "trade queue statistics"
    );
}

/// Run one request, waiting out rate limits.
/// `None` when nobody waits for it any more.
async fn send<U: Upstream>(shared: &Shared<U>, request: &TradeRequest) -> Option<Reply> {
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
                pause(shared, Duration::from_secs(retry_after_secs)).await;
            }
            reply => return Some(reply),
        }
    }
}

/// Hold the whole queue until a rate limit lifts.
async fn pause<U: Upstream>(shared: &Shared<U>, wait: Duration) {
    let wait = with_jitter(wait);
    shared.state().paused_until = Instant::now().checked_add(wait);
    let limit = shared.upstream.limit_state();
    tracing::info!(
        paused_for_secs = wait.as_secs(),
        rule = limit.as_ref().map_or("none", |l| l.rule.as_str()),
        rule_state = limit.as_ref().map_or("none", |l| l.state.as_str()),
        "trade queue paused by a rate limit"
    );
    tokio::time::sleep(wait).await;
    shared.state().paused_until = None;
    tracing::info!("trade queue resumed");
}

#[async_trait]
impl<U: Upstream> TradeSearch for QueuedTradeSearch<U> {
    async fn gem_listings(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<GemListings, TradeError> {
        let request = TradeRequest::Gem {
            league: league.clone(),
            target: target.clone(),
        };
        match self.submit(request).await? {
            Outcome::Gem(listings) => Ok(listings),
            Outcome::Link(_) => Err(TradeError::InvalidResponse("wrong answer".into())),
        }
    }

    async fn link_listings(&self, link: &TradeSearchLink) -> Result<SearchListings, TradeError> {
        match self.submit(TradeRequest::Link(link.clone())).await? {
            Outcome::Link(listings) => Ok(listings),
            Outcome::Gem(_) => Err(TradeError::InvalidResponse("wrong answer".into())),
        }
    }

    fn link_category(&self, link: &TradeSearchLink) -> Option<ItemCategory> {
        self.shared.upstream.link_category(link)
    }
}

#[cfg(test)]
mod tests;
