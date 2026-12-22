//! Official PoE2 trade site client (ADR 0011): `POST /api/trade2/search`
//! finds listings, `GET /api/trade2/fetch` reads the cheapest ones.
//!
//! The site's rate limits are strict and it locks out clients that exceed
//! them, so every response's `X-Rate-Limit-*` headers are read and, once a
//! window is full, further requests are refused here without being sent.
//! Gem names are case-sensitive on the site; the list of gem names
//! (`/api/trade2/data/items`) is loaded once a day to match names ignoring case.
//!
//! Queue entries' trade links (ADR 0012) name a saved search. Its id is the
//! query itself, gzipped and base64url-encoded, so it is decoded here and
//! searched again with instant buyout listings only, cheapest first.

use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use base64::Engine;
use reqwest::header::HeaderMap;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::json;
use tokio::sync::{Mutex, OnceCell};

use poe_queue_application::port::outbound::trade::{
    GemListings, SearchListings, TradeError, TradeListing, TradeSearch,
};
use poe_queue_domain::crafting::gem::{GemKind, GemTarget};
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::league::League;
use poe_queue_domain::trade::TradeSearchLink;

use super::pricing::poe2scout::encode_path_segment;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// At least this long between requests, whatever the limits allow.
const MIN_REQUEST_INTERVAL: Duration = Duration::from_secs(1);
const GEM_NAMES_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a failure to load the gem names is remembered.
const GEM_NAMES_RETRY: Duration = Duration::from_secs(30);
/// The fetch endpoint takes at most 10 ids.
const FETCH_LISTINGS: usize = 10;
/// Default wait after a 429 without `Retry-After`.
const DEFAULT_RETRY: Duration = Duration::from_secs(60);
/// The longest pause taken from a response's headers, whatever they say.
const MAX_WAIT: Duration = Duration::from_secs(24 * 60 * 60);
/// A decoded search id larger than this is refused rather than inflated.
const MAX_QUERY_BYTES: u64 = 64 * 1024;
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
    last_request: Mutex<Option<Instant>>,
    blocked_until: Mutex<HashMap<Endpoint, Instant>>,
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
            gem_names: std::sync::Mutex::default(),
            categories: std::sync::Mutex::default(),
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
            if let Some(until) = Instant::now().checked_add(wait) {
                self.blocked_until.lock().await.insert(endpoint, until);
            }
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
        let fetched = self
            .fetch_first(&found)
            .await?
            .map(FetchResult::into_listings)
            .unwrap_or_default();
        Ok(GemListings {
            name,
            kind: fetched.kind,
            total: found.total,
            listings: fetched.listings,
            search_url,
            icon: fetched.icon,
        })
    }

    async fn link_listings(&self, link: &TradeSearchLink) -> Result<SearchListings, TradeError> {
        let query = decode_search_id(link.search_id()).ok_or(TradeError::SearchExpired)?;
        let league_path = encode_path_segment(link.league().as_str());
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
            .map(FetchResult::into_listings)
            .unwrap_or_default();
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

/// The query a search id holds: current ids are the query JSON, gzipped and
/// base64url-encoded (`H4sI…`). `None` for any other id, or one that doesn't
/// decode to a JSON object.
fn decode_search_id(id: &str) -> Option<serde_json::Value> {
    let gzipped = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(id.trim_end_matches('='))
        .ok()?;
    let mut json = Vec::new();
    flate2::read::GzDecoder::new(gzipped.as_slice())
        .take(MAX_QUERY_BYTES + 1)
        .read_to_end(&mut json)
        .ok()?;
    if json.len() as u64 > MAX_QUERY_BYTES {
        return None;
    }
    serde_json::from_slice::<serde_json::Value>(&json)
        .ok()
        .filter(serde_json::Value::is_object)
}

/// The kind of item a query looks for: its category filter, else its base
/// type. The site writes a type as text, or as an object for variants.
fn query_category(query: &serde_json::Value) -> Option<ItemCategory> {
    query
        .pointer("/filters/type_filters/filters/category/option")
        .and_then(|o| o.as_str())
        .and_then(ItemCategory::from_trade_filter)
        .or_else(|| {
            let base = &query["type"];
            let base = base.as_str().or_else(|| base["option"].as_str())?;
            ItemCategory::from_name(base)
        })
}

/// A saved query, limited to instant buyout listings (`securable`; `online`
/// would include in-person trades) whatever status it was saved with, and
/// sorted cheapest first.
fn instant_buyout_query(mut query: serde_json::Value) -> serde_json::Value {
    query["status"] = json!({ "option": "securable" });
    json!({ "query": query, "sort": { "price": "asc" } })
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
    (wait > 0).then(|| Duration::from_secs(wait).min(MAX_WAIT))
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get("retry-after")?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
        .map(|secs| Duration::from_secs(secs).min(MAX_WAIT))
}

#[derive(Deserialize)]
struct ItemData {
    result: Vec<ItemDataCategory>,
}

#[derive(Deserialize)]
struct ItemDataCategory {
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
    /// `null` for listings removed since the search. Each is parsed on its
    /// own, so a malformed one doesn't lose the rest.
    result: Vec<Option<serde_json::Value>>,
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
    /// The item's image on the game's image server.
    icon: Option<String>,
    /// Uniques' and rares' own name; empty for other items.
    #[serde(default)]
    name: String,
    /// `Normal`, `Magic`, `Rare`, `Unique` and so on.
    rarity: Option<String>,
}

#[derive(Deserialize)]
struct Property {
    name: String,
}

/// What the fetched listings tell us, out of the site's API shape.
#[derive(Default)]
struct FetchedListings {
    kind: Option<GemKind>,
    listings: Vec<TradeListing>,
    /// From the cheapest listing with an image on the game's image server.
    icon: Option<ItemIcon>,
    /// The cheapest listing's name, when it is a unique.
    unique_name: Option<String>,
}

impl FetchResult {
    /// Listings come cheapest first. Spirit gems show a `Reservation`
    /// property (`30 [Spirit]`); skill gems don't.
    fn into_listings(self) -> FetchedListings {
        let mut out = FetchedListings::default();
        let returned: Vec<_> = self.result.into_iter().flatten().collect();
        let count = returned.len();
        let parsed: Vec<Fetched> = returned
            .into_iter()
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect();
        if parsed.len() < count {
            tracing::warn!(
                skipped = count - parsed.len(),
                of = count,
                "skipped malformed trade listings"
            );
        }
        for (i, f) in parsed.into_iter().enumerate() {
            let spirit = f.item.properties.iter().any(|p| p.name == "Reservation");
            out.kind = Some(if spirit {
                GemKind::Spirit
            } else {
                GemKind::Skill
            });
            if out.icon.is_none() {
                out.icon = f.item.icon.as_deref().and_then(ItemIcon::parse);
            }
            let unique = f.item.rarity.as_deref() == Some("Unique");
            if i == 0 && unique && !f.item.name.trim().is_empty() {
                out.unique_name = Some(f.item.name.trim().to_string());
            }
            if let Some(p) = f.listing.price {
                out.listings.push(TradeListing {
                    amount: p.amount,
                    currency: p.currency,
                });
            }
        }
        out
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
    fn huge_waits_are_capped() {
        let max = u64::MAX.to_string();
        assert_eq!(
            retry_after(&headers(&[("retry-after", &max)])),
            Some(MAX_WAIT)
        );
        let restricted = headers(&[
            ("x-rate-limit-rules", "Ip"),
            ("x-rate-limit-ip", "5:10:60"),
            ("x-rate-limit-ip-state", &format!("6:10:{max}")),
        ]);
        assert_eq!(wait_for_limits(&restricted), Some(MAX_WAIT));
    }

    #[test]
    fn queries_say_what_kind_of_item_they_look_for() {
        let by_filter = json!({ "filters": { "type_filters": { "filters": {
            "category": { "option": "armour.boots" }
        }}}});
        assert_eq!(query_category(&by_filter), Some(ItemCategory::Boots));
        let by_type = json!({ "type": "Sapphire Ring" });
        assert_eq!(query_category(&by_type), Some(ItemCategory::Ring));
        let variant = json!({ "type": { "option": "Heavy Belt", "discriminator": "x" } });
        assert_eq!(query_category(&variant), Some(ItemCategory::Belt));
        assert_eq!(query_category(&json!({ "stats": [] })), None);
        assert_eq!(query_category(&json!({ "type": 3, "filters": [] })), None);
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
        let FetchedListings {
            kind,
            listings,
            icon,
            unique_name,
        } = fetched.into_listings();
        assert_eq!(icon, None, "no listing has an image");
        assert_eq!(unique_name, None);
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
    fn malformed_listings_are_skipped() {
        let good = json!({"listing": {"price": {"amount": 1, "currency": "divine"}}, "item": {}});
        for bad in [
            json!({"listing": {"price": {"amount": 1, "currency": null}}, "item": {}}),
            json!({"listing": {}, "item": {"properties": null}}),
            json!({"listing": {}, "item": {"name": null}}),
            json!({"listing": {}}),
            json!("gone"),
        ] {
            let body = json!({ "result": [bad, good] });
            let fetched: FetchResult = serde_json::from_value(body).unwrap();
            assert_eq!(fetched.into_listings().listings.len(), 1, "{bad}");
        }
    }

    #[test]
    fn the_cheapest_listing_with_an_image_gives_the_icon() {
        let fetched: FetchResult = serde_json::from_str(
            r#"{"result":[
              null,
              {"id":"a","listing":{"price":{"amount":1,"currency":"divine"}},
               "item":{"rarity":"Unique","name":"Headhunter","typeLine":"Heavy Belt",
                 "icon":"https://evil.test/hh.png"}},
              {"id":"b","listing":{"price":{"amount":2,"currency":"divine"}},
               "item":{"rarity":"Unique","name":"Headhunter","typeLine":"Heavy Belt",
                 "icon":"https://web.poecdn.com/gen/image/hh.png"}},
              {"id":"c","listing":{"price":{"amount":3,"currency":"divine"}},
               "item":{"icon":"https://web.poecdn.com/gen/image/other.png"}}
            ]}"#,
        )
        .unwrap();
        let out = fetched.into_listings();
        assert_eq!(
            out.icon.as_ref().map(ItemIcon::as_str),
            Some("https://web.poecdn.com/gen/image/hh.png"),
            "images off the game's image server are skipped"
        );
        assert_eq!(out.unique_name.as_deref(), Some("Headhunter"));
        assert_eq!(out.listings.len(), 3);
    }

    #[test]
    fn only_uniques_give_a_name() {
        let fetched: FetchResult = serde_json::from_str(
            r#"{"result":[
              {"id":"a","listing":{"price":{"amount":1,"currency":"divine"}},
               "item":{"rarity":"Rare","name":"Doom Loop","typeLine":"Sapphire Ring",
                 "icon":"https://web.poecdn.com/gen/image/ring.png"}},
              {"id":"b","listing":{"price":{"amount":2,"currency":"divine"}},
               "item":{"rarity":"Unique","name":"Ventor's Gamble","typeLine":"Gold Ring"}}
            ]}"#,
        )
        .unwrap();
        let out = fetched.into_listings();
        assert_eq!(out.unique_name, None, "rare names are random");
        assert!(out.icon.is_some());
    }

    /// The id the site gave in December 2026 for
    /// `{"query":{"status":{"option":"online"},"type":"Divine Orb"}}`.
    const DIVINE_ORB_SEARCH: &str =
        "H4sIAAAAAAAAA6tWKi5JLCktVrKqVsovKMnMz1OyUsrPy8nMS1Wq1VEqqSxIBQq4ZJYBBRT8i5KUagEn-4_fMgAAAA";

    #[test]
    fn search_ids_decode_to_their_query() {
        assert_eq!(
            decode_search_id(DIVINE_ORB_SEARCH),
            Some(json!({ "status": { "option": "online" }, "type": "Divine Orb" }))
        );
        for unreadable in ["Ab3LSL5Fq", "", "H4sI", "!!"] {
            assert_eq!(decode_search_id(unreadable), None, "{unreadable}");
        }
    }

    #[test]
    fn link_categories_are_decoded_once_and_the_cache_stays_small() {
        let client = PoeTradeClient::new("http://trade.test".into(), None).unwrap();
        let url =
            format!("https://www.pathofexile.com/trade2/search/poe2/Standard/{DIVINE_ORB_SEARCH}");
        let link = TradeSearchLink::parse(&url).unwrap();
        let first = client.link_category(&link);
        assert_eq!(client.link_category(&link), first);
        assert_eq!(client.categories.lock().unwrap().len(), 1);
        for n in 0..MAX_CATEGORIES + 10 {
            let url = format!("https://www.pathofexile.com/trade2/search/poe2/Standard/id{n}");
            client.link_category(&TradeSearchLink::parse(&url).unwrap());
        }
        assert!(client.categories.lock().unwrap().len() <= MAX_CATEGORIES);
    }

    #[test]
    fn oversized_queries_are_refused() {
        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        let big = format!("{{\"type\":\"{}\"}}", "a".repeat(MAX_QUERY_BYTES as usize));
        gz.write_all(big.as_bytes()).unwrap();
        let id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(gz.finish().unwrap());
        assert_eq!(decode_search_id(&id), None);
    }

    #[test]
    fn linked_searches_are_instant_buyout_cheapest_first() {
        let q = instant_buyout_query(json!({
            "status": { "option": "any" },
            "type": "Sapphire Ring",
            "filters": { "trade_filters": { "filters": { "price": { "max": 5 } } } }
        }));
        assert_eq!(q["query"]["status"]["option"], "securable");
        assert_eq!(q["query"]["type"], "Sapphire Ring");
        assert_eq!(
            q["query"]["filters"]["trade_filters"]["filters"]["price"]["max"], 5,
            "the saved filters are kept"
        );
        assert_eq!(q["sort"]["price"], "asc");
        let no_status = instant_buyout_query(json!({ "type": "Ruby" }));
        assert_eq!(no_status["query"]["status"]["option"], "securable");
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

#[cfg(test)]
mod fuzz_tests;
