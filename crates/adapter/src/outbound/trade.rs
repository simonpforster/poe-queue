//! What poe-queue still asks the official `PoE2` trade site (ADR 0018): the
//! list of gem names, once a day (`GET /api/trade2/data/items`), so a gem
//! entry's name can be spelled the way the site wants it. Searching and
//! pricing are the price tracker's.
//!
//! Gem names are case-sensitive on the site, so the list is kept to match
//! names ignoring case. Queue entries' trade links (ADR 0012) hold their
//! query in the search id, gzipped and base64url-encoded; it is decoded here,
//! locally, to tell what kind of item a link looks for.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Arc, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::StatusCode;
use serde::Deserialize;
use tokio::sync::OnceCell;
use tokio::time::Instant;

use poe_queue_application::port::outbound::trade::{
    GemSearch, GemSearches, LinkCategories, TradeError,
};
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::league::League;
use poe_queue_domain::trade::TradeSearchLink;

use crate::url::encode_component;

mod codec;

use codec::{decode_search_id, query_category, search_query};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const GEM_NAMES_FOR: Duration = Duration::from_hours(24);
/// How long a failure to load the gem names is remembered.
const GEM_NAMES_RETRY: Duration = Duration::from_secs(30);
/// What a refused request is told to wait when the site says nothing more.
const DEFAULT_RETRY_SECS: u64 = 60;
/// Decoded search ids kept for `category`. Ids come from users, so the cache
/// is emptied when full rather than grown.
const MAX_CATEGORIES: usize = 2048;

pub struct PoeTradeClient {
    http: reqwest::Client,
    base_url: String,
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

impl PoeTradeClient {
    /// `contact` is added to the User-Agent, as GGG asks of API clients.
    ///
    /// # Errors
    ///
    /// Returns [`TradeError::Unavailable`] when the HTTP client can't be built.
    pub fn new(base_url: &str, contact: Option<&str>) -> Result<Self, TradeError> {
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
            gem_names: std::sync::Mutex::default(),
            categories: std::sync::Mutex::default(),
        })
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
        let names = self.fetch_gem_names().await;
        let keep_for = match &names {
            Ok(_) => GEM_NAMES_FOR,
            Err(TradeError::RateLimited { retry_after_secs }) => {
                GEM_NAMES_RETRY.max(Duration::from_secs(*retry_after_secs).min(GEM_NAMES_FOR))
            }
            Err(_) => GEM_NAMES_RETRY,
        };
        GemNames {
            expires: Instant::now() + keep_for,
            names,
        }
    }

    async fn fetch_gem_names(&self) -> Result<HashMap<String, String>, TradeError> {
        let url = format!("{}/api/trade2/data/items", self.base_url);
        let response = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| TradeError::Unavailable(e.to_string()))?;
        let status = response.status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry_after_secs = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_RETRY_SECS);
            return Err(TradeError::RateLimited { retry_after_secs });
        }
        if status.is_server_error() {
            return Err(TradeError::Unavailable(format!("{url} returned {status}")));
        }
        if !status.is_success() {
            return Err(TradeError::InvalidResponse(format!(
                "{url} returned {status}"
            )));
        }
        let data: ItemData = response
            .json()
            .await
            .map_err(|e| TradeError::InvalidResponse(e.to_string()))?;
        Ok(data.gem_names())
    }
}

#[async_trait]
impl GemSearches for PoeTradeClient {
    async fn find(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<Option<GemSearch>, TradeError> {
        let Some(name) = self.gem_name(target.name()).await? else {
            return Ok(None);
        };
        let query = search_query(&name);
        // The site opens a search written into the address, too.
        let url = format!(
            "{}/trade2/search/poe2/{}?q={}",
            self.base_url,
            encode_component(league.as_str()),
            encode_component(&serde_json::json!({ "query": query }).to_string())
        );
        Ok(Some(GemSearch {
            name,
            query: query.to_string(),
            url,
        }))
    }
}

impl LinkCategories for PoeTradeClient {
    fn category(&self, link: &TradeSearchLink) -> Option<ItemCategory> {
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::codec::DIVINE_ORB_SEARCH;
    use super::*;

    const ITEMS: &str = r#"{"result":[{"id":"gem","label":"Gems","entries":[{"type":"Spark"},{"type":"Herald of Ice"}]},
        {"id":"currency","label":"Currency","entries":[{"type":"Divine Orb"}]}]}"#;

    /// A site that answers each request with the next of these `(status,
    /// body)`, the last one for any more, and counts the requests.
    async fn site(answers: &'static [(u16, &'static str)]) -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let seen = hits.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let n = seen.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0; 2048];
                let _ = tokio::io::AsyncReadExt::read(&mut socket, &mut buf).await;
                let (status, body) = answers[n.min(answers.len() - 1)];
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, reply.as_bytes()).await;
            }
        });
        (base, hits)
    }

    fn standard() -> League {
        League::standard()
    }

    #[tokio::test]
    async fn a_gem_gets_the_trade_sites_spelling_and_its_search() {
        let (base, hits) = site(&[(200, ITEMS)]).await;
        let client = PoeTradeClient::new(&base, None).unwrap();
        let target = GemTarget::new("herald of ice").unwrap();
        let found = client.find(&standard(), &target).await.unwrap().unwrap();
        assert_eq!(found.name, "Herald of Ice");
        let query: serde_json::Value = serde_json::from_str(&found.query).unwrap();
        assert_eq!(query["type"], "Herald of Ice");
        assert_eq!(query["status"]["option"], "securable");
        assert!(
            found
                .url
                .starts_with(&format!("{base}/trade2/search/poe2/Standard?q=%7B")),
            "{}",
            found.url
        );
        // The list is kept for a day.
        let none = client
            .find(&standard(), &GemTarget::new("Mageblood").unwrap())
            .await
            .unwrap();
        assert_eq!(none, None);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_failed_load_is_tried_again_later_not_at_once() {
        let (base, hits) = site(&[(503, "")]).await;
        let client = PoeTradeClient::new(&base, None).unwrap();
        let target = GemTarget::new("Spark").unwrap();
        for _ in 0..3 {
            let error = client.find(&standard(), &target).await.unwrap_err();
            assert!(matches!(error, TradeError::Unavailable(_)), "{error:?}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1, "remembered for a while");
    }

    #[tokio::test]
    async fn a_refusal_says_how_long_to_wait() {
        let (base, _) = site(&[(429, "")]).await;
        let client = PoeTradeClient::new(&base, None).unwrap();
        let error = client
            .find(&standard(), &GemTarget::new("Spark").unwrap())
            .await
            .unwrap_err();
        assert_eq!(
            error,
            TradeError::RateLimited {
                retry_after_secs: DEFAULT_RETRY_SECS
            }
        );
    }

    #[test]
    fn gem_names_come_from_the_gem_category() {
        let data: ItemData = serde_json::from_str(ITEMS).unwrap();
        let names = data.gem_names();
        assert_eq!(
            names.get("herald of ice").map(String::as_str),
            Some("Herald of Ice")
        );
        assert!(!names.contains_key("divine orb"));
    }

    #[test]
    fn link_categories_are_decoded_once_and_the_cache_stays_small() {
        let client = PoeTradeClient::new("http://trade.test", None).unwrap();
        let url =
            format!("https://www.pathofexile.com/trade2/search/poe2/Standard/{DIVINE_ORB_SEARCH}");
        let link = TradeSearchLink::parse(&url).unwrap();
        let first = client.category(&link);
        assert_eq!(client.category(&link), first);
        assert_eq!(client.categories.lock().unwrap().len(), 1);
        for n in 0..MAX_CATEGORIES + 10 {
            let url = format!("https://www.pathofexile.com/trade2/search/poe2/Standard/id{n}");
            client.category(&TradeSearchLink::parse(&url).unwrap());
        }
        assert!(client.categories.lock().unwrap().len() <= MAX_CATEGORIES);
    }
}
