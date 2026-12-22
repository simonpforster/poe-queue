//! Official `PoE2` trade site client (ADR 0011): `POST /api/trade2/search`
//! finds listings, `GET /api/trade2/fetch` reads the cheapest ones.
//!
//! The site's rate limits are strict and it locks out clients that exceed
//! them, so every response's `X-Rate-Limit-*` headers are read and requests
//! are spaced to stay inside every window (ADR 0015), or refused here without
//! being sent when the wait is long.
//! Gem names are case-sensitive on the site; the list of gem names
//! (`/api/trade2/data/items`) is loaded once a day to match names ignoring case.
//!
//! Queue entries' trade links (ADR 0012) name a saved search. Its id is the
//! query itself, gzipped and base64url-encoded, so it is decoded here and
//! searched again with instant buyout listings only, cheapest first.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::hash::{BuildHasher, Hasher};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::StatusCode;
use tokio::sync::{Mutex, OnceCell};
use tokio::time::Instant;

use poe_queue_application::port::outbound::trade::{
    GemListings, SearchListings, TradeError, TradePriority, TradeSearch,
};
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::league::League;
use poe_queue_domain::trade::{TradeRequest, TradeSearchLink};

use crate::url::encode_component;

mod codec;
mod limits;
mod listings;
mod queue;

use codec::{decode_search_id, instant_buyout_query, query_category, search_query};
use limits::{DEFAULT_RETRY, RateLimiter};
use listings::{FetchResult, ItemData, SearchResult};
pub use queue::{DEFAULT_PAGE_WAIT, DEFAULT_QUEUE_SIZE, QueuedTradeSearch};
use queue::{Outcome, Upstream};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// The default pause between requests, whatever the limits allow.
pub const DEFAULT_MIN_REQUEST_INTERVAL: Duration = Duration::from_millis(250);
const GEM_NAMES_FOR: Duration = Duration::from_hours(24);
/// How long a failure to load the gem names is remembered.
const GEM_NAMES_RETRY: Duration = Duration::from_secs(30);
/// The fetch endpoint takes at most 10 ids.
const FETCH_LISTINGS: usize = 10;
/// The longest a request waits for a rate-limit window to clear; past that it
/// is refused with the wait, rather than holding its caller.
const MAX_INLINE_WAIT: Duration = Duration::from_secs(15);
/// Waits before sending a request again after the site failed it, each with
/// jitter. A request the site refused as wrong is never sent again: it counts
/// our mistakes against us (ADR 0015).
const RETRY_BACKOFFS: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(8)];
/// The default share of every rate-limit window kept free (ADR 0015).
pub const DEFAULT_RATE_MARGIN_PERCENT: u8 = 10;
/// Decoded search ids kept for `link_category`. Ids come from users, so the
/// cache is emptied when full rather than grown.
const MAX_CATEGORIES: usize = 2048;

/// Each endpoint has its own rate-limit policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Endpoint {
    Search,
    Fetch,
    Data,
}

pub struct PoeTradeClient {
    http: reqwest::Client,
    base_url: String,
    /// Every request goes through one queue: at least this long between any two.
    min_interval: Duration,
    last_request: Mutex<Option<Instant>>,
    limiter: std::sync::Mutex<RateLimiter>,
    retry_backoffs: [Duration; 2],
    /// The current load of the gem names, shared by every lookup that needs
    /// it. Replaced once its outcome expires.
    gem_names: std::sync::Mutex<Arc<OnceCell<GemNames>>>,
    /// What each search id looks for: boards ask on every render, and decoding
    /// an id unzips it.
    categories: std::sync::Mutex<HashMap<String, Option<ItemCategory>>>,
}

/// The outcome of loading the gem names, kept until `expires`.
struct GemNames {
    expires: Instant,
    /// Lowercase name to the site's spelling.
    names: Result<HashMap<String, String>, TradeError>,
}

impl PoeTradeClient {
    /// `contact` is added to the User-Agent, as GGG asks of API clients.
    ///
    /// # Errors
    ///
    /// Returns [`TradeError::Unavailable`] when the HTTP client can't be built.
    pub fn new(
        base_url: &str,
        contact: Option<&str>,
        min_interval: Duration,
        rate_margin_percent: u8,
    ) -> Result<Self, TradeError> {
        let mut agent = concat!("poe-queue/", env!("CARGO_PKG_VERSION")).to_string();
        if let Some(c) = contact {
            let _ = write!(agent, " (contact: {c})");
        }
        let http = reqwest::Client::builder()
            .user_agent(agent)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| TradeError::Unavailable(e.to_string()))?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            min_interval,
            last_request: Mutex::new(None),
            limiter: std::sync::Mutex::new(RateLimiter::new(rate_margin_percent)),
            retry_backoffs: RETRY_BACKOFFS,
            gem_names: std::sync::Mutex::default(),
            categories: std::sync::Mutex::default(),
        })
    }

    /// Send a request, again if the site fails it (a 5xx, or no answer).
    async fn send(
        &self,
        endpoint: Endpoint,
        mut request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, TradeError> {
        let mut failures = 0;
        loop {
            let again = request.try_clone();
            match self.send_once(endpoint, request).await {
                Err(TradeError::Unavailable(why)) if failures < self.retry_backoffs.len() => {
                    let Some(next) = again else {
                        return Err(TradeError::Unavailable(why));
                    };
                    let wait = with_jitter(self.retry_backoffs[failures]);
                    failures += 1;
                    tracing::info!(%why, retry_in_ms = wait.as_millis(), attempt = failures, "trade site failed; retrying");
                    tokio::time::sleep(wait).await;
                    request = next;
                }
                other => return other,
            }
        }
    }

    /// Send a request once the advertised limits leave room for it, or refuse
    /// it when that is further off than `MAX_INLINE_WAIT`; record the limits
    /// the response reports.
    async fn send_once(
        &self,
        endpoint: Endpoint,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, TradeError> {
        let limiter = || self.limiter.lock().unwrap_or_else(PoisonError::into_inner);
        let refused = |wait: Duration| TradeError::RateLimited {
            retry_after_secs: wait.as_secs().max(1),
        };
        let wait = limiter().delay(endpoint, Instant::now());
        if wait > MAX_INLINE_WAIT {
            return Err(refused(wait));
        }
        let sent_at = {
            // One at a time, so requests start in the order they arrived.
            let mut last = self.last_request.lock().await;
            if let Some(at) = *last {
                let wait = self.min_interval.saturating_sub(at.elapsed());
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
            }
            let start = limiter()
                .reserve(endpoint, Instant::now(), MAX_INLINE_WAIT)
                .map_err(refused)?;
            tokio::time::sleep_until(start).await;
            let sent_at = Instant::now();
            *last = Some(sent_at);
            sent_at
        };
        let response = request
            .send()
            .await
            .map_err(|e| TradeError::Unavailable(e.to_string()))?;
        let too_many = response.status() == StatusCode::TOO_MANY_REQUESTS;
        let pause = limiter().observe(
            endpoint,
            sent_at,
            Instant::now(),
            too_many,
            response.headers(),
        );
        if let Some(pause) = pause {
            tracing::info!(
                ?endpoint,
                secs = pause.as_secs(),
                "trade rate limit reached; pausing"
            );
        }
        if too_many {
            return Err(refused(pause.unwrap_or(DEFAULT_RETRY)));
        }
        if response.status().is_server_error() {
            return Err(TradeError::Unavailable(format!(
                "{} returned {}",
                response.url(),
                response.status()
            )));
        }
        Ok(response)
    }

    /// The site's spelling of a gem name, matched ignoring case.
    async fn gem_name(&self, name: &str) -> Result<Option<String>, TradeError> {
        let load = {
            let mut current = self
                .gem_names
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if current.get().is_some_and(|n| n.expires <= Instant::now()) {
                *current = Arc::default();
            }
            current.clone()
        };
        let loaded = load.get_or_init(|| self.load_gem_names()).await;
        match &loaded.names {
            Ok(names) => Ok(names.get(&name.to_lowercase()).cloned()),
            Err(e) => Err(e.clone()),
        }
    }

    async fn load_gem_names(&self) -> GemNames {
        let url = format!("{}/api/trade2/data/items", self.base_url);
        let names = async {
            let response = self.send(Endpoint::Data, self.http.get(&url)).await?;
            let data: ItemData = json_body(response).await?;
            Ok(data.gem_names())
        }
        .await;
        let keep_for = match &names {
            Ok(_) => GEM_NAMES_FOR,
            // `send` refuses these itself, with the time left.
            Err(TradeError::RateLimited { .. }) => Duration::ZERO,
            Err(_) => GEM_NAMES_RETRY,
        };
        GemNames {
            expires: Instant::now() + keep_for,
            names,
        }
    }

    /// Fetch the first listings of a search, when it found any.
    async fn fetch_first(&self, found: &SearchResult) -> Result<Option<FetchResult>, TradeError> {
        let ids: Vec<&str> = found
            .result
            .iter()
            .take(FETCH_LISTINGS)
            .map(String::as_str)
            .collect();
        if ids.is_empty() {
            return Ok(None);
        }
        let url = format!(
            "{}/api/trade2/fetch/{}?query={}",
            self.base_url,
            ids.join(","),
            found.id
        );
        let response = self.send(Endpoint::Fetch, self.http.get(&url)).await?;
        json_body(response).await.map(Some)
    }
}

#[async_trait]
impl Upstream for PoeTradeClient {
    async fn run(&self, request: &TradeRequest) -> Result<Outcome, TradeError> {
        match request {
            TradeRequest::Gem { league, target } => self
                .gem_listings(league, target, TradePriority::Background)
                .await
                .map(Outcome::Gem),
            TradeRequest::Link(link) => self
                .link_listings(link, TradePriority::Background)
                .await
                .map(Outcome::Link),
        }
    }

    fn link_category(&self, link: &TradeSearchLink) -> Option<ItemCategory> {
        TradeSearch::link_category(self, link)
    }

    fn limit_state(&self) -> Option<limits::LimitState> {
        let limiter = self.limiter.lock().unwrap_or_else(PoisonError::into_inner);
        limiter.tightest(Instant::now())
    }
}

#[async_trait]
impl TradeSearch for PoeTradeClient {
    async fn gem_listings(
        &self,
        league: &League,
        target: &GemTarget,
        _: TradePriority,
    ) -> Result<GemListings, TradeError> {
        let name = self
            .gem_name(target.name())
            .await?
            .ok_or(TradeError::UnknownGem)?;
        let league_path = encode_component(league.as_str());
        let url = format!("{}/api/trade2/search/poe2/{league_path}", self.base_url);
        let request = self.http.post(&url).json(&search_query(&name));
        let response = self.send(Endpoint::Search, request).await?;
        if response.status() == StatusCode::BAD_REQUEST {
            // Unknown names are caught above; this is the site disagreeing.
            let body = response.text().await.unwrap_or_default();
            if body.contains("Unknown item base type") {
                return Err(TradeError::UnknownGem);
            }
            return Err(TradeError::InvalidResponse(body));
        }
        let found: SearchResult = json_body(response).await?;
        let search_url = format!(
            "{}/trade2/search/poe2/{league_path}/{}",
            self.base_url, found.id
        );
        let fetched = self
            .fetch_first(&found)
            .await?
            .map_or_default(FetchResult::into_listings);
        Ok(GemListings {
            name,
            kind: fetched.kind,
            total: found.total,
            listings: fetched.listings,
            search_url,
            icon: fetched.icon,
        })
    }

    async fn link_listings(
        &self,
        link: &TradeSearchLink,
        _: TradePriority,
    ) -> Result<SearchListings, TradeError> {
        let query = decode_search_id(link.search_id()).ok_or(TradeError::SearchExpired)?;
        let league_path = encode_component(link.league().as_str());
        let url = format!("{}/api/trade2/search/poe2/{league_path}", self.base_url);
        let request = self.http.post(&url).json(&instant_buyout_query(query));
        let response = self.send(Endpoint::Search, request).await?;
        if response.status() == StatusCode::BAD_REQUEST {
            // The site no longer accepts the query, e.g. an unknown stat.
            let body = response.text().await.unwrap_or_default();
            tracing::info!(search = link.search_id(), %body, "trade site rejected a linked search");
            return Err(TradeError::SearchExpired);
        }
        let found: SearchResult = json_body(response).await?;
        let fetched = self
            .fetch_first(&found)
            .await?
            .map_or_default(FetchResult::into_listings);
        Ok(SearchListings {
            total: found.total,
            listings: fetched.listings,
            icon: fetched.icon,
            unique_name: fetched.unique_name,
        })
    }

    fn link_category(&self, link: &TradeSearchLink) -> Option<ItemCategory> {
        let id = link.search_id();
        let mut cache = self.categories.lock().expect("category cache poisoned");
        if let Some(found) = cache.get(id) {
            return *found;
        }
        let category = decode_search_id(id).and_then(|q| query_category(&q));
        if cache.len() >= MAX_CATEGORIES {
            cache.clear();
        }
        cache.insert(id.to_string(), category);
        category
    }
}

/// `base` plus up to a quarter more, so waits don't line up.
fn with_jitter(base: Duration) -> Duration {
    let bits = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    base + base.mul_f64(f64::from(u32::try_from(bits % 1000).unwrap_or(0)) / 4000.0)
}

async fn json_body<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, TradeError> {
    let status = response.status();
    if !status.is_success() {
        let what = format!("{} returned {status}", response.url());
        // Only the site failing is worth trying again: it counts our
        // mistakes against us (ADR 0015).
        return Err(if status.is_server_error() {
            TradeError::Unavailable(what)
        } else {
            TradeError::InvalidResponse(what)
        });
    }
    response
        .json()
        .await
        .map_err(|e| TradeError::InvalidResponse(e.to_string()))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::codec::DIVINE_ORB_SEARCH;
    use super::*;

    #[tokio::test]
    async fn requests_keep_the_minimum_interval() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0; 1024];
                let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut buf).await;
                let reply = b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
                let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, reply).await;
            }
        });
        let gap = Duration::from_millis(300);
        let client = PoeTradeClient::new(&base, None, gap, DEFAULT_RATE_MARGIN_PERCENT).unwrap();
        let started = Instant::now();
        for _ in 0..3 {
            client
                .send(Endpoint::Search, client.http.get(&base))
                .await
                .unwrap();
        }
        assert!(started.elapsed() >= gap * 2, "{:?}", started.elapsed());
    }

    /// A site that answers 200 with these rate-limit headers and counts the
    /// requests it gets.
    async fn limited_site(limit: &'static str, state: &'static str) -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = hits.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                seen.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0; 1024];
                let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut buf).await;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: 0\r\nconnection: close\r\n\
                     x-rate-limit-policy: test\r\nx-rate-limit-rules: Ip\r\n\
                     x-rate-limit-ip: {limit}\r\nx-rate-limit-ip-state: {state}\r\n\r\n"
                );
                let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, reply.as_bytes()).await;
            }
        });
        (base, hits)
    }

    /// A site that answers with these statuses in turn, then 200, and counts
    /// the requests it gets.
    async fn failing_site(statuses: &'static [u16]) -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = hits.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let n = seen.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0; 1024];
                let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut buf).await;
                let status = statuses.get(n).copied().unwrap_or(200);
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                );
                let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, reply.as_bytes()).await;
            }
        });
        (base, hits)
    }

    fn quick_retries(base: &str) -> PoeTradeClient {
        let mut client =
            PoeTradeClient::new(base, None, Duration::ZERO, DEFAULT_RATE_MARGIN_PERCENT).unwrap();
        client.retry_backoffs = [Duration::from_millis(20), Duration::from_millis(40)];
        client
    }

    #[tokio::test]
    async fn a_failing_site_is_asked_again_a_couple_of_times() {
        let (base, hits) = failing_site(&[502, 503]).await;
        let client = quick_retries(&base);
        let response = client
            .send(Endpoint::Search, client.http.get(&base))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(hits.load(Ordering::SeqCst), 3);

        let (base, hits) = failing_site(&[500; 5]).await;
        let client = quick_retries(&base);
        let error = client
            .send(Endpoint::Search, client.http.get(&base))
            .await
            .unwrap_err();
        assert!(matches!(error, TradeError::Unavailable(_)), "{error:?}");
        assert_eq!(hits.load(Ordering::SeqCst), 3, "the first try and two more");
    }

    #[tokio::test]
    async fn a_request_the_site_calls_wrong_is_not_sent_again() {
        let (base, hits) = failing_site(&[404; 5]).await;
        let client = quick_retries(&base);
        let response = client
            .send(Endpoint::Search, client.http.get(&base))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn requests_wait_for_the_window_to_have_room() {
        let (base, hits) = limited_site("2:1:60", "1:1:0").await;
        let client =
            PoeTradeClient::new(&base, None, Duration::ZERO, DEFAULT_RATE_MARGIN_PERCENT).unwrap();
        let started = Instant::now();
        for _ in 0..3 {
            client
                .send(Endpoint::Search, client.http.get(&base))
                .await
                .unwrap();
        }
        // Two per second with one kept free: each request waits for the last
        // one's window to pass.
        assert!(
            started.elapsed() >= Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(hits.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn a_long_wait_is_refused_without_sending() {
        let (base, hits) = limited_site("2:60:60", "2:60:0").await;
        let client =
            PoeTradeClient::new(&base, None, Duration::ZERO, DEFAULT_RATE_MARGIN_PERCENT).unwrap();
        client
            .send(Endpoint::Search, client.http.get(&base))
            .await
            .unwrap();
        let refused = client
            .send(Endpoint::Search, client.http.get(&base))
            .await
            .unwrap_err();
        assert!(
            matches!(refused, TradeError::RateLimited { retry_after_secs } if (58..=60).contains(&retry_after_secs)),
            "{refused:?}"
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn link_categories_are_decoded_once_and_the_cache_stays_small() {
        let client = PoeTradeClient::new(
            "http://trade.test",
            None,
            DEFAULT_MIN_REQUEST_INTERVAL,
            DEFAULT_RATE_MARGIN_PERCENT,
        )
        .unwrap();
        let url =
            format!("https://www.pathofexile.com/trade2/search/poe2/Standard/{DIVINE_ORB_SEARCH}");
        let link = TradeSearchLink::parse(&url).unwrap();
        let first = TradeSearch::link_category(&client, &link);
        assert_eq!(TradeSearch::link_category(&client, &link), first);
        assert_eq!(client.categories.lock().unwrap().len(), 1);
        for n in 0..MAX_CATEGORIES + 10 {
            let url = format!("https://www.pathofexile.com/trade2/search/poe2/Standard/id{n}");
            TradeSearch::link_category(&client, &TradeSearchLink::parse(&url).unwrap());
        }
        assert!(client.categories.lock().unwrap().len() <= MAX_CATEGORIES);
    }
}

#[cfg(test)]
mod fuzz_tests;
