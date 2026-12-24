//! The gems the trade site lists, from the tracker's list of item types
//! (ADR 0018) or, first, `RePoE`'s (`repoe.rs`, ADR 0019), so a gem entry's
//! name can be spelled the way the site wants it. The tracker's list is kept
//! for an hour and asked for again with its `ETag`, so an unchanged list
//! costs a `304`.

use std::collections::{BTreeSet, HashMap};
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

use super::repoe::{GemList, RepoeGemNames};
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

/// The search for a gem the trade site lists under `name`.
fn gem_search(trade_url: &str, league: &League, name: String) -> GemSearch {
    let query = search_query(&name);
    // The site opens a search written into the address, too.
    let url = format!(
        "{trade_url}/trade2/search/poe2/{}?q={}",
        encode_component(league.as_str()),
        encode_component(&serde_json::json!({ "query": query }).to_string())
    );
    GemSearch {
        name,
        query: query.to_string(),
        url,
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
        let found = names.get(&target.name().to_lowercase()).cloned();
        Ok(found.map(|name| gem_search(&self.trade_url, league, name)))
    }
}

/// How many names of a source one but not the other has are listed in the log.
const SAMPLE: usize = 20;
/// How long after a failed comparison before the next try.
const COMPARE_RETRY: Duration = Duration::from_mins(10);

#[derive(Default)]
struct Compared {
    /// The `RePoE` version last compared with the tracker's names.
    done: Option<String>,
    running: bool,
    /// After a failed attempt, not before.
    retry_at: Option<Instant>,
    warned: bool,
}

/// Clears `running` however the comparison ends, a panic included.
struct Running(Arc<std::sync::Mutex<Compared>>);

impl Drop for Running {
    fn drop(&mut self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .running = false;
    }
}

/// Gem names from `RePoE` (ADR 0019), the tracker's list of item types for what
/// `RePoE` has no list of yet or doesn't know.
pub struct GemNames {
    repoe: RepoeGemNames,
    tracker: Arc<TrackerGemNames>,
    comparison: Arc<std::sync::Mutex<Compared>>,
}

impl GemNames {
    #[must_use]
    pub fn new(repoe: RepoeGemNames, tracker: TrackerGemNames) -> Self {
        Self {
            repoe,
            tracker: Arc::new(tracker),
            comparison: Arc::default(),
        }
    }

    /// Once per `RePoE` list, logs how its names differ from the tracker's, in
    /// a task of its own: the tracker's list may have to be fetched.
    fn compare_once(&self, list: &Arc<GemList>) {
        {
            let mut comparison = self
                .comparison
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if comparison.running
                || comparison.done.as_deref() == Some(&list.version)
                || comparison.retry_at.is_some_and(|at| Instant::now() < at)
            {
                return;
            }
            comparison.running = true;
        }
        let (list, tracker, comparison) =
            (list.clone(), self.tracker.clone(), self.comparison.clone());
        let running = Running(comparison);
        tokio::spawn(async move {
            let theirs = tracker.load().await;
            let mut comparison = running
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match theirs {
                Ok(theirs) => {
                    comparison.done = Some(list.version.clone());
                    log_comparison(&list, &theirs);
                }
                Err(e) => {
                    if !std::mem::replace(&mut comparison.warned, true) {
                        tracing::warn!(error = %e, "gem names not compared: the tracker's names are not loaded");
                    }
                    comparison.retry_at = Some(Instant::now() + COMPARE_RETRY);
                }
            }
        });
    }
}

/// The names one source has and the other doesn't, in the spellings each has.
#[derive(Debug, PartialEq)]
struct Differences<'a> {
    only_repoe: Vec<&'a str>,
    only_tracker: Vec<&'a str>,
}

fn differences<'a>(repoe: &'a GemList, tracker: &'a HashMap<String, String>) -> Differences<'a> {
    let ours: BTreeSet<&str> = repoe.names().collect();
    let theirs: BTreeSet<&str> = tracker.values().map(String::as_str).collect();
    Differences {
        only_repoe: ours.difference(&theirs).copied().collect(),
        only_tracker: theirs.difference(&ours).copied().collect(),
    }
}

fn log_comparison(repoe: &GemList, tracker: &HashMap<String, String>) {
    let Differences {
        only_repoe,
        only_tracker,
    } = differences(repoe, tracker);
    let sample = |names: &[&str]| -> Vec<String> {
        names.iter().take(SAMPLE).map(ToString::to_string).collect()
    };
    tracing::info!(
        version = %repoe.version,
        repoe = repoe.by_lowercase.len(),
        tracker = tracker.len(),
        only_repoe = only_repoe.len(),
        only_tracker = only_tracker.len(),
        repoe_sample = ?sample(&only_repoe),
        tracker_sample = ?sample(&only_tracker),
        "gem names compared"
    );
}

#[async_trait]
impl GemSearches for GemNames {
    async fn find(
        &self,
        league: &League,
        target: &GemTarget,
    ) -> Result<Option<GemSearch>, TradeError> {
        if let Some(list) = self.repoe.list() {
            self.compare_once(&list);
            if let Some(name) = list.by_lowercase.get(&target.name().to_lowercase()) {
                return Ok(Some(gem_search(
                    &self.tracker.trade_url,
                    league,
                    name.clone(),
                )));
            }
        }
        self.tracker.find(league, target).await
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

    /// `RePoE` names as a restarted instance would have them saved, so no request is made.
    async fn repoe_with(names: &[&str]) -> RepoeGemNames {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql(include_str!(
            "../../../../migrations/018_repoe_gem_names.sql"
        ))
        .execute(&pool)
        .await
        .unwrap();
        if !names.is_empty() {
            sqlx::query("INSERT INTO repoe_gem_names VALUES (1, ?, 0, 'v1', ?)")
                .bind(poe_queue_domain::time::now().unix_timestamp())
                .bind(serde_json::to_string(names).unwrap())
                .execute(&pool)
                .await
                .unwrap();
        }
        // Nothing listens here.
        RepoeGemNames::new("http://127.0.0.1:1", Some(pool))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn repoe_names_come_first_and_the_tracker_answers_for_the_rest() {
        let (base, _, hits) = tracker(&[(200, "", LIST)]).await;
        let tracker = HttpPriceTracker::new(&base, None).unwrap();
        let tracker_names = TrackerGemNames::new(Arc::new(tracker), "https://trade.test");
        let gems = GemNames::new(repoe_with(&["Spark", "Fresh Gem"]).await, tracker_names);
        let found = |name: &'static str| {
            let gems = &gems;
            async move {
                gems.find(&standard(), &GemTarget::new(name).unwrap())
                    .await
                    .unwrap()
            }
        };
        let fresh = found("fresh gem").await.unwrap();
        assert_eq!(fresh.name, "Fresh Gem");
        assert!(
            fresh
                .url
                .starts_with("https://trade.test/trade2/search/poe2/Standard?q=")
        );
        assert_eq!(found("SPARK").await.unwrap().name, "Spark");
        // Unknown to RePoE: the tracker's list is asked.
        assert_eq!(found("herald of ice").await.unwrap().name, "Herald of Ice");
        assert_eq!(found("Mageblood").await, None);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn without_a_repoe_list_the_tracker_answers() {
        let (base, _, _) = tracker(&[(200, "", LIST)]).await;
        let tracker = HttpPriceTracker::new(&base, None).unwrap();
        let tracker_names = TrackerGemNames::new(Arc::new(tracker), "https://trade.test");
        let gems = GemNames::new(repoe_with(&[]).await, tracker_names);
        let found = gems
            .find(&standard(), &GemTarget::new("spark").unwrap())
            .await
            .unwrap();
        assert_eq!(found.unwrap().name, "Spark");
    }

    #[test]
    fn the_comparison_lists_what_each_source_alone_has_in_its_spelling() {
        let repoe = GemList::new(
            "v1".into(),
            ["Spark", "Herald of Ice", "Ascendancy Gem"].map(String::from),
        );
        let tracker = ["Spark", "Herald Of Ice", "Trade Only"]
            .map(|n| (n.to_lowercase(), n.to_string()))
            .into();
        assert_eq!(
            differences(&repoe, &tracker),
            Differences {
                only_repoe: vec!["Ascendancy Gem", "Herald of Ice"],
                only_tracker: vec!["Herald Of Ice", "Trade Only"],
            }
        );
    }
}
