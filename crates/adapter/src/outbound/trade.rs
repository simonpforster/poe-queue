//! Official PoE2 trade site client (ADR 0011): `POST /api/trade2/search`
//! finds listings, `GET /api/trade2/fetch` reads the cheapest ones.
//!
//! The site's rate limits are strict and it locks out clients that exceed
//! them, so every response's `X-Rate-Limit-*` headers are read and, once a
//! window is full, further requests are refused here without being sent.
//! Gem names are case-sensitive on the site; the list of gem names
//! (`/api/trade2/data/items`) is loaded once a day to match names ignoring case.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use reqwest::header::HeaderMap;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::Mutex;

use poe_queue_application::port::outbound::trade::{
    GemListings, TradeError, TradeListing, TradeSearch,
};
use poe_queue_domain::crafting::gem::{GemKind, GemTarget};
use poe_queue_domain::league::League;

use super::pricing::poe2scout::encode_path_segment;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// At least this long between requests, whatever the limits allow.
const MIN_REQUEST_INTERVAL: Duration = Duration::from_secs(1);
const GEM_NAMES_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// The fetch endpoint takes at most 10 ids.
const FETCH_LISTINGS: usize = 10;
/// Default wait after a 429 without `Retry-After`.
const DEFAULT_RETRY: Duration = Duration::from_secs(60);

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
    last_request: Mutex<Option<Instant>>,
    blocked_until: Mutex<HashMap<Endpoint, Instant>>,
    /// Lowercase name to the site's spelling, and when it was loaded.
    gem_names: Mutex<Option<(Instant, HashMap<String, String>)>>,
}

impl PoeTradeClient {
    /// `contact` is added to the User-Agent, as GGG asks of API clients.
    pub fn new(base_url: String, contact: Option<&str>) -> Result<Self, TradeError> {
        let mut agent = concat!("poe-queue/", env!("CARGO_PKG_VERSION")).to_string();
        if let Some(c) = contact {
            agent.push_str(&format!(" (contact: {c})"));
        }
        let http = reqwest::Client::builder()
            .user_agent(agent)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| TradeError::Unavailable(e.to_string()))?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            last_request: Mutex::new(None),
            blocked_until: Mutex::new(HashMap::new()),
            gem_names: Mutex::new(None),
        })
    }

    /// Send a request unless its endpoint is at the limit; record the limits
    /// the response reports.
    async fn send(
        &self,
        endpoint: Endpoint,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, TradeError> {
        if let Some(until) = self.blocked_until.lock().await.get(&endpoint) {
            let left = until.saturating_duration_since(Instant::now());
            if !left.is_zero() {
                return Err(TradeError::RateLimited {
                    retry_after_secs: left.as_secs().max(1),
                });
            }
        }
        {
            let mut last = self.last_request.lock().await;
            if let Some(at) = *last {
                let wait = MIN_REQUEST_INTERVAL.saturating_sub(at.elapsed());
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
            }
            *last = Some(Instant::now());
        }
        let response = request
            .send()
            .await
            .map_err(|e| TradeError::Unavailable(e.to_string()))?;
        let wait = if response.status() == StatusCode::TOO_MANY_REQUESTS {
            Some(retry_after(response.headers()).unwrap_or(DEFAULT_RETRY))
        } else {
            wait_for_limits(response.headers())
        };
        if let Some(wait) = wait {
            tracing::info!(
                ?endpoint,
                secs = wait.as_secs(),
                "trade rate limit reached; pausing"
            );
            self.blocked_until
                .lock()
                .await
                .insert(endpoint, Instant::now() + wait);
        }
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            return Err(TradeError::RateLimited {
                retry_after_secs: wait.unwrap_or(DEFAULT_RETRY).as_secs(),
            });
        }
        Ok(response)
    }

    /// The site's spelling of a gem name, matched ignoring case.
    async fn gem_name(&self, name: &str) -> Result<Option<String>, TradeError> {
        let mut cached = self.gem_names.lock().await;
        let fresh = cached
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() < GEM_NAMES_FOR);
        if !fresh {
            let url = format!("{}/api/trade2/data/items", self.base_url);
            let response = self.send(Endpoint::Data, self.http.get(&url)).await?;
            let data: ItemData = json_body(response).await?;
            *cached = Some((Instant::now(), data.gem_names()));
        }
        Ok(cached
            .as_ref()
            .and_then(|(_, names)| names.get(&name.to_lowercase()).cloned()))
    }
}

#[async_trait]
impl TradeSearch for PoeTradeClient {
    async fn gem_listings(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<GemListings, TradeError> {
        let name = self
            .gem_name(target.name())
            .await?
            .ok_or(TradeError::UnknownGem)?;
        let league_path = encode_path_segment(league.as_str());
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
        let mut listings = GemListings {
            name,
            kind: None,
            total: found.total,
            listings: vec![],
            search_url,
        };
        let ids: Vec<&str> = found
            .result
            .iter()
            .take(FETCH_LISTINGS)
            .map(String::as_str)
            .collect();
        if ids.is_empty() {
            return Ok(listings);
        }
        let url = format!(
            "{}/api/trade2/fetch/{}?query={}",
            self.base_url,
            ids.join(","),
            found.id
        );
        let response = self.send(Endpoint::Fetch, self.http.get(&url)).await?;
        let fetched: FetchResult = json_body(response).await?;
        (listings.kind, listings.listings) = fetched.into_listings();
        Ok(listings)
    }
}

async fn json_body<T: serde::de::DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, TradeError> {
    let status = response.status();
    if !status.is_success() {
        return Err(TradeError::Unavailable(format!(
            "{} returned {status}",
            response.url()
        )));
    }
    response
        .json()
        .await
        .map_err(|e| TradeError::InvalidResponse(e.to_string()))
}

/// Instant buyout listings of the gem (not in-person trade), corrupted, level 21+, 20%+ quality, five
/// support sockets, cheapest first.
fn search_query(name: &str) -> serde_json::Value {
    json!({
        "query": {
            "status": { "option": "securable" },
            "type": name,
            "filters": {
                "misc_filters": { "filters": {
                    "gem_level": { "min": 21 },
                    "gem_sockets": { "min": 5 },
                    "corrupted": { "option": "true" }
                }},
                "type_filters": { "filters": { "quality": { "min": 20 } } }
            }
        },
        "sort": { "price": "asc" }
    })
}

/// How long to pause an endpoint, from its rate-limit headers: e.g. rules
/// `Ip`, limits `5:10:60,15:60:300` (max hits : window secs : penalty) and
/// state `5:10:0,7:60:0` (hits : window : secs restricted). A full window
/// pauses until it ends; a restriction until it's lifted.
fn wait_for_limits(headers: &HeaderMap) -> Option<Duration> {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let triples = |s: &str| -> Vec<[u64; 3]> {
        s.split(',')
            .filter_map(|t| {
                let mut parts = t.trim().split(':').map(|n| n.parse::<u64>().ok());
                Some([parts.next()??, parts.next()??, parts.next()??])
            })
            .collect()
    };
    let mut wait = 0;
    for rule in header("x-rate-limit-rules")?.split(',') {
        let rule = rule.trim().to_ascii_lowercase();
        let limits = triples(header(&format!("x-rate-limit-{rule}")).unwrap_or(""));
        let states = triples(header(&format!("x-rate-limit-{rule}-state")).unwrap_or(""));
        for ([max, window, _], [hits, _, restricted]) in limits.into_iter().zip(states) {
            if restricted > 0 {
                wait = wait.max(restricted);
            } else if hits >= max {
                wait = wait.max(window);
            }
        }
    }
    (wait > 0).then(|| Duration::from_secs(wait))
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get("retry-after")?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
        .map(Duration::from_secs)
}

#[derive(Deserialize)]
struct ItemData {
    result: Vec<ItemCategory>,
}

#[derive(Deserialize)]
struct ItemCategory {
    id: String,
    entries: Vec<ItemEntry>,
}

#[derive(Deserialize)]
struct ItemEntry {
    #[serde(rename = "type")]
    item_type: String,
}

impl ItemData {
    fn gem_names(self) -> HashMap<String, String> {
        self.result
            .into_iter()
            .filter(|c| c.id == "gem")
            .flat_map(|c| c.entries)
            .map(|e| (e.item_type.to_lowercase(), e.item_type))
            .collect()
    }
}

#[derive(Deserialize)]
struct SearchResult {
    id: String,
    #[serde(default)]
    total: u32,
    #[serde(default)]
    result: Vec<String>,
}

#[derive(Deserialize)]
struct FetchResult {
    /// `null` for listings removed since the search.
    result: Vec<Option<Fetched>>,
}

#[derive(Deserialize)]
struct Fetched {
    listing: Listing,
    item: Item,
}

#[derive(Deserialize)]
struct Listing {
    price: Option<ListingPrice>,
}

#[derive(Deserialize)]
struct ListingPrice {
    amount: f64,
    currency: String,
}

#[derive(Deserialize)]
struct Item {
    #[serde(default)]
    properties: Vec<Property>,
}

#[derive(Deserialize)]
struct Property {
    name: String,
}

impl FetchResult {
    /// Spirit gems show a `Reservation` property (`30 [Spirit]`); skill gems don't.
    fn into_listings(self) -> (Option<GemKind>, Vec<TradeListing>) {
        let mut kind = None;
        let mut listings = vec![];
        for f in self.result.into_iter().flatten() {
            let spirit = f.item.properties.iter().any(|p| p.name == "Reservation");
            kind = Some(if spirit {
                GemKind::Spirit
            } else {
                GemKind::Skill
            });
            if let Some(p) = f.listing.price {
                listings.push(TradeListing {
                    amount: p.amount,
                    currency: p.currency,
                });
            }
        }
        (kind, listings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, v.parse().unwrap());
        }
        h
    }

    #[test]
    fn full_windows_and_restrictions_pause_requests() {
        let rules = ("x-rate-limit-rules", "Ip");
        let limits = ("x-rate-limit-ip", "5:10:60,15:60:300,30:300:1800");
        let ok = headers(&[
            rules,
            limits,
            ("x-rate-limit-ip-state", "1:10:0,4:60:0,4:300:0"),
        ]);
        assert_eq!(wait_for_limits(&ok), None);
        let full = headers(&[
            rules,
            limits,
            ("x-rate-limit-ip-state", "5:10:0,15:60:0,15:300:0"),
        ]);
        assert_eq!(
            wait_for_limits(&full),
            Some(Duration::from_secs(60)),
            "the longest full window"
        );
        let locked = headers(&[
            rules,
            limits,
            ("x-rate-limit-ip-state", "6:10:60,6:60:0,6:300:0"),
        ]);
        assert_eq!(wait_for_limits(&locked), Some(Duration::from_secs(60)));
        assert_eq!(wait_for_limits(&HeaderMap::new()), None);
        assert_eq!(
            retry_after(&headers(&[("retry-after", "42")])),
            Some(Duration::from_secs(42))
        );
    }

    #[test]
    fn gem_names_come_from_the_gem_category() {
        let data: ItemData = serde_json::from_str(
            r#"{"result":[{"id":"gem","label":"Gems","entries":[{"type":"Spark"},{"type":"Herald of Ice"}]},
                {"id":"currency","label":"Currency","entries":[{"type":"Divine Orb"}]}]}"#,
        )
        .unwrap();
        let names = data.gem_names();
        assert_eq!(
            names.get("herald of ice").map(String::as_str),
            Some("Herald of Ice")
        );
        assert!(!names.contains_key("divine orb"));
    }

    #[test]
    fn fetched_listings_give_prices_and_gem_kind() {
        let fetched: FetchResult = serde_json::from_str(
            r#"{"result":[
              {"id":"a","listing":{"price":{"type":"~b/o","amount":220,"currency":"chaos"}},
               "item":{"typeLine":"Herald of Ice","properties":[{"name":"Level","values":[["21",1]]},
                 {"name":"Reservation","values":[["30 [Spirit]",0]]}]}},
              null,
              {"id":"b","listing":{"price":{"type":"~b/o","amount":10,"currency":"divine"}},
               "item":{"properties":[]}},
              {"id":"c","listing":{},"item":{}}
            ]}"#,
        )
        .unwrap();
        let (kind, listings) = fetched.into_listings();
        assert_eq!(
            kind,
            Some(GemKind::Skill),
            "the last listing decides; all match one gem"
        );
        assert_eq!(
            listings,
            [
                TradeListing {
                    amount: 220.0,
                    currency: "chaos".into()
                },
                TradeListing {
                    amount: 10.0,
                    currency: "divine".into()
                },
            ]
        );
    }

    #[test]
    fn search_asks_for_corrupted_five_socket_21_20() {
        let q = search_query("Spark");
        assert_eq!(
            q["query"]["status"]["option"], "securable",
            "instant buyout only"
        );
        assert_eq!(q["query"]["type"], "Spark");
        let misc = &q["query"]["filters"]["misc_filters"]["filters"];
        assert_eq!(misc["gem_level"]["min"], 21);
        assert_eq!(misc["gem_sockets"]["min"], 5);
        assert_eq!(misc["corrupted"]["option"], "true");
        assert_eq!(
            q["query"]["filters"]["type_filters"]["filters"]["quality"]["min"],
            20
        );
    }
}
