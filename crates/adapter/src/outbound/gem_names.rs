//! The gems the trade site lists, from the tracker's list of item types
//! (ADR 0018), so a gem entry's name can be spelled the way the site wants it.
//! The list is kept for an hour and asked for again with its `ETag`, so an
//! unchanged list costs a `304`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::Mutex;
use tokio::time::Instant;

use poe_queue_application::port::outbound::tracker::{
    ItemTypes, PriceTracker, Realm, TrackerError,
};
use poe_queue_application::port::outbound::trade::{GemSearch, GemSearches, TradeError};
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::league::League;

use super::trade_query::search_query;
use crate::url::encode_component;

const REFRESH_AFTER: Duration = Duration::from_hours(1);
/// How long a failure to load the names is remembered, unless the tracker
/// says how long to wait.
const RETRY_AFTER: Duration = Duration::from_secs(30);
const LONGEST_WAIT: Duration = Duration::from_hours(1);

#[derive(Default)]
struct Names {
    /// Lowercase name to the site's spelling.
    by_lowercase: Option<Arc<HashMap<String, String>>>,
    etag: Option<String>,
    checked: Option<Instant>,
    /// Until when a failure is waited out, and what it was.
    failed: Option<(Instant, TradeError)>,
    /// Whether the last failure was logged: later ones are quiet until a load works.
    warned: bool,
}

pub struct TrackerGemNames {
    tracker: Arc<dyn PriceTracker>,
    refresh_after: Duration,
    /// The trade site's address, for the links people browse.
    trade_url: String,
    names: std::sync::Mutex<Names>,
    /// Held while the list is fetched, so one fetch serves every caller.
    fetching: Mutex<()>,
}

impl TrackerGemNames {
    #[must_use]
    pub fn new(tracker: Arc<dyn PriceTracker>, trade_url: &str) -> Self {
        Self {
            tracker,
            refresh_after: REFRESH_AFTER,
            trade_url: trade_url.trim_end_matches('/').to_string(),
            names: std::sync::Mutex::new(Names::default()),
            fetching: Mutex::new(()),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, Names> {
        self.names
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// What is loaded when it needs no fetch: fresh, or a failure to fetch
    /// is still being waited out.
    fn ready(&self) -> Option<Result<Arc<HashMap<String, String>>, TradeError>> {
        let names = self.state();
        if let (Some(loaded), Some(at)) = (&names.by_lowercase, names.checked)
            && at.elapsed() < self.refresh_after
        {
            return Some(Ok(loaded.clone()));
        }
        if let Some((until, error)) = &names.failed
            && Instant::now() < *until
        {
            return Some(names.by_lowercase.clone().ok_or_else(|| error.clone()));
        }
        None
    }

    /// The site's spelling of every gem, loaded or refreshed when due. A
    /// refresh that fails, or is under way, keeps serving the names already
    /// loaded.
    async fn load(&self) -> Result<Arc<HashMap<String, String>>, TradeError> {
        if let Some(ready) = self.ready() {
            return ready;
        }
        let stale = self.state().by_lowercase.clone();
        let _fetching = match (&stale, self.fetching.try_lock()) {
            (_, Ok(guard)) => guard,
            (Some(stale), Err(_)) => return Ok(stale.clone()),
            (None, Err(_)) => self.fetching.lock().await,
        };
        // Another caller may have finished the fetch meanwhile.
        if let Some(ready) = self.ready() {
            return ready;
        }
        let etag = self.state().etag.clone();
        let answer = self
            .tracker
            .item_types(Realm::Poe2, "gem", etag.as_deref())
            .await;
        let mut names = self.state();
        match answer {
            Ok(ItemTypes::NotModified) if names.by_lowercase.is_some() => {}
            Ok(ItemTypes::NotModified) => {
                // A 304 to a request that sent no validator: nothing to go on.
                names.etag = None;
                return Err(Self::failed(
                    &mut names,
                    "unchanged, but nothing was loaded".into(),
                ));
            }
            // A list with no gems is no list: keep what was loaded.
            Ok(ItemTypes::Listed { entries, .. }) if entries.is_empty() => {
                let error = Self::failed(&mut names, "the list has no gems".into());
                return names.by_lowercase.clone().ok_or(error);
            }
            Ok(ItemTypes::Listed { etag, entries }) => {
                names.by_lowercase = Some(Arc::new(
                    entries
                        .into_iter()
                        .map(|e| (e.base_type.to_lowercase(), e.base_type))
                        .collect(),
                ));
                names.etag = etag;
            }
            Err(e) => {
                let wait = match e {
                    TrackerError::RateLimited { retry_after_secs } => {
                        Duration::from_secs(retry_after_secs).clamp(RETRY_AFTER, LONGEST_WAIT)
                    }
                    _ => RETRY_AFTER,
                };
                if !std::mem::replace(&mut names.warned, true) {
                    tracing::warn!(error = %e, "gem names not loaded from the tracker");
                }
                let error = TradeError::Unavailable(e.to_string());
                names.failed = Some((Instant::now() + wait, error.clone()));
                return names.by_lowercase.clone().ok_or(error);
            }
        }
        names.checked = Some(Instant::now());
        names.failed = None;
        names.warned = false;
        names
            .by_lowercase
            .clone()
            .ok_or_else(|| TradeError::Unavailable("no names".into()))
    }

    fn failed(names: &mut Names, reason: String) -> TradeError {
        let error = TradeError::Unavailable(reason);
        names.failed = Some((Instant::now() + RETRY_AFTER, error.clone()));
        error
    }
}

#[async_trait]
impl GemSearches for TrackerGemNames {
    async fn find(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<Option<GemSearch>, TradeError> {
        let names = self.load().await?;
        let Some(name) = names.get(&target.name().to_lowercase()).cloned() else {
            return Ok(None);
        };
        let query = search_query(&name);
        // The site opens a search written into the address, too.
        let url = format!(
            "{}/trade2/search/poe2/{}?q={}",
            self.trade_url,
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::outbound::tracker::HttpPriceTracker;

    const LIST: &str = r#"{"realm":"poe2","categories":[{"id":"gem","label":"Gems","entries":[
        {"base_type":"Spark","name":null},{"base_type":"Herald of Ice","name":null}]}]}"#;

    /// A tracker that answers each request with the next of these `(status,
    /// extra headers, body)`, the last for any more, and records the requests.
    async fn tracker(
        answers: &'static [(u16, &'static str, &'static str)],
    ) -> (String, Arc<std::sync::Mutex<Vec<String>>>, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
        let hits = Arc::new(AtomicUsize::new(0));
        let (log, count) = (requests.clone(), hits.clone());
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let n = count.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0; 4096];
                let read = tokio::io::AsyncReadExt::read(&mut socket, &mut buf)
                    .await
                    .unwrap();
                log.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..read]).to_lowercase());
                let (status, headers, body) = answers[n.min(answers.len() - 1)];
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = tokio::io::AsyncWriteExt::write_all(&mut socket, reply.as_bytes()).await;
            }
        });
        (base, requests, hits)
    }

    fn names(base: &str) -> TrackerGemNames {
        let tracker = Arc::new(HttpPriceTracker::new(base, None).unwrap());
        TrackerGemNames::new(tracker, "https://trade.test")
    }

    fn standard() -> League {
        League::standard()
    }

    #[tokio::test]
    async fn a_gem_gets_the_trade_sites_spelling_and_its_search() {
        let (base, requests, hits) = tracker(&[(200, "etag: W/\"v1\"\r\n", LIST)]).await;
        let found = names(&base)
            .find(&standard(), &GemTarget::new("herald of ice").unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.name, "Herald of Ice");
        let query: serde_json::Value = serde_json::from_str(&found.query).unwrap();
        assert_eq!(query["type"], "Herald of Ice");
        assert_eq!(query["status"]["option"], "securable");
        assert!(
            found
                .url
                .starts_with("https://trade.test/trade2/search/poe2/Standard?q=%7B"),
            "{}",
            found.url
        );
        assert!(
            requests.lock().unwrap()[0]
                .starts_with("get /api/v1/item-types?realm=poe2&category=gem "),
            "{}",
            requests.lock().unwrap()[0]
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn the_list_is_kept_and_asked_for_again_with_its_etag() {
        let (base, requests, hits) = tracker(&[
            (200, "etag: W/\"v1\"\r\n", LIST),
            (304, "etag: W/\"v1\"\r\n", ""),
        ])
        .await;
        let mut gems = names(&base);
        let spark = GemTarget::new("Spark").unwrap();
        gems.find(&standard(), &spark).await.unwrap().unwrap();
        gems.find(&standard(), &spark).await.unwrap().unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1, "kept for a while");
        gems.refresh_after = Duration::ZERO;
        let found = gems.find(&standard(), &spark).await.unwrap();
        assert!(found.is_some(), "an unchanged list is still the list");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        assert!(
            requests.lock().unwrap()[1].contains("if-none-match: w/\"v1\""),
            "{}",
            requests.lock().unwrap()[1]
        );
        let none = gems
            .find(&standard(), &GemTarget::new("Mageblood").unwrap())
            .await
            .unwrap();
        assert_eq!(none, None);
    }

    #[tokio::test]
    async fn names_already_loaded_survive_a_failed_refresh() {
        let (base, _, hits) = tracker(&[(200, "", LIST), (503, "", "")]).await;
        let mut gems = names(&base);
        let spark = GemTarget::new("Spark").unwrap();
        gems.find(&standard(), &spark).await.unwrap().unwrap();
        gems.refresh_after = Duration::ZERO;
        assert!(gems.find(&standard(), &spark).await.unwrap().is_some());
        assert!(gems.find(&standard(), &spark).await.unwrap().is_some());
        assert_eq!(hits.load(Ordering::SeqCst), 2, "the failure is remembered");
    }

    #[tokio::test]
    async fn a_failed_first_load_is_tried_again_later_not_at_once() {
        let (base, _, hits) = tracker(&[(503, "retry-after: 30\r\n", "")]).await;
        let gems = names(&base);
        let spark = GemTarget::new("Spark").unwrap();
        for _ in 0..3 {
            let error = gems.find(&standard(), &spark).await.unwrap_err();
            assert!(matches!(error, TradeError::Unavailable(_)), "{error:?}");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_503_with_retry_after_is_waited_out_and_an_empty_list_changes_nothing() {
        let (base, _, hits) = tracker(&[
            (503, "retry-after: 120\r\n", ""),
            (200, "", LIST),
            (
                200,
                "",
                r#"{"realm":"poe2","categories":[{"id":"gem","label":"Gems","entries":[]}]}"#,
            ),
        ])
        .await;
        let mut gems = names(&base);
        let spark = GemTarget::new("Spark").unwrap();
        gems.find(&standard(), &spark).await.unwrap_err();
        let wait = gems.state().failed.as_ref().unwrap().0 - Instant::now();
        assert!(wait > Duration::from_secs(100), "{wait:?}");
        // Wait over: loaded, then an empty list keeps the names.
        gems.state().failed = None;
        gems.find(&standard(), &spark).await.unwrap().unwrap();
        gems.refresh_after = Duration::ZERO;
        assert!(gems.find(&standard(), &spark).await.unwrap().is_some());
        assert_eq!(hits.load(Ordering::SeqCst), 3);
    }
}
