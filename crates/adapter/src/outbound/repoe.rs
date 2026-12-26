//! The gems' names from `RePoE` for `PoE2` (ADR 0019), spelled as the trade site
//! spells them. `version.txt` is polled about hourly and the gem file, 1.25 MB,
//! is downloaded again only when the version changes. A failure is waited out
//! with a growing delay and only the first one is logged.

use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use sqlx::SqlitePool;

use super::poe2db::USER_AGENT;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_EVERY: Duration = Duration::from_hours(1);
const FIRST_RETRY: Duration = Duration::from_mins(5);
const LONGEST_RETRY: Duration = Duration::from_hours(1);
/// `RePoE` lists about 1,400 gems; fewer than this is not the list.
const FEWEST_NAMES: usize = 500;
/// A new list this much smaller than the last good one is not believed.
const LARGEST_SHRINK_PERCENT: usize = 25;
/// The gem file is about 1.25 MB; this stops a runaway answer.
const LARGEST_BODY: usize = 16 * 1024 * 1024;
const LARGEST_VERSION: usize = 1024;

/// The gem names of one `RePoE` version.
#[derive(Debug)]
pub struct GemList {
    pub version: String,
    /// Lowercase name to `RePoE`'s spelling.
    pub by_lowercase: HashMap<String, String>,
}

impl GemList {
    pub(super) fn new(version: String, names: impl IntoIterator<Item = String>) -> Self {
        let by_lowercase = names
            .into_iter()
            .map(|name| (name.to_lowercase(), name))
            .collect();
        Self {
            version,
            by_lowercase,
        }
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.by_lowercase.values().map(String::as_str)
    }
}

#[derive(Default)]
struct State {
    list: Option<Arc<GemList>>,
    /// Unix seconds before which `RePoE` is not asked again.
    next_at: i64,
    failures: u32,
    fetching: bool,
    /// A version whose list was refused: not downloaded again until it changes.
    rejected: Option<String>,
}

struct Inner {
    http: reqwest::Client,
    base: String,
    state: std::sync::Mutex<State>,
    store: Option<SqlitePool>,
}

pub struct RepoeGemNames {
    inner: Arc<Inner>,
}

fn unix_now() -> i64 {
    poe_queue_domain::time::now().unix_timestamp()
}

fn wait_secs(failures: u32) -> i64 {
    let wait = match failures {
        0 => POLL_EVERY,
        n => FIRST_RETRY
            .saturating_mul(1 << (n - 1).min(5))
            .min(LONGEST_RETRY),
    };
    i64::try_from(wait.as_secs()).unwrap_or(i64::MAX)
}

impl RepoeGemNames {
    /// With a `store`, the last list and when `RePoE` was last asked survive a
    /// restart.
    ///
    /// # Errors
    ///
    /// Returns an error when the HTTP client can't be built.
    pub async fn new(base_url: &str, store: Option<SqlitePool>) -> Result<Self, reqwest::Error> {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        let mut state = State::default();
        if let Some(pool) = &store {
            let saved = sqlx::query_as::<_, (i64, i64, Option<String>, Option<String>)>(
                "SELECT attempted_at, failures, version, names FROM repoe_gem_names WHERE id = 1",
            )
            .fetch_optional(pool)
            .await;
            match saved {
                Ok(Some((attempted, failures, version, names))) => {
                    state.failures = u32::try_from(failures).unwrap_or(0);
                    state.next_at = attempted.saturating_add(wait_secs(state.failures));
                    if let (Some(version), Some(names)) = (version, names) {
                        match serde_json::from_str::<Vec<String>>(&names) {
                            Ok(names) => state.list = Some(Arc::new(GemList::new(version, names))),
                            Err(e) => {
                                tracing::warn!(error = %e, "saved RePoE gem names unreadable");
                                state.next_at = 0;
                            }
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "saved RePoE gem names not read"),
            }
        }
        Ok(Self {
            inner: Arc::new(Inner {
                http,
                base: base_url.trim_end_matches('/').to_string(),
                state: std::sync::Mutex::new(state),
                store,
            }),
        })
    }

    /// What is loaded, if anything. Never waits on `RePoE`: a list that is due
    /// is checked in a task of its own.
    #[must_use]
    pub fn list(&self) -> Option<Arc<GemList>> {
        let (list, start) = {
            let mut state = self.inner.state();
            let start = !state.fetching && unix_now() >= state.next_at;
            state.fetching |= start;
            (state.list.clone(), start)
        };
        if start {
            let guard = Fetching(self.inner.clone());
            tokio::spawn(async move { guard.0.refresh().await });
        }
        list
    }
}

/// Clears `fetching` however a refresh ends, a panic included.
struct Fetching(Arc<Inner>);

impl Drop for Fetching {
    fn drop(&mut self) {
        self.0.state().fetching = false;
    }
}

#[derive(Deserialize)]
struct Gem {
    base_item: Option<BaseItem>,
}

#[derive(Deserialize)]
struct BaseItem {
    display_name: Option<String>,
    release_state: Option<String>,
}

/// The display names of the released gems.
fn parse_gems(json: &[u8]) -> Result<BTreeSet<String>, serde_json::Error> {
    let gems: HashMap<String, serde_json::Value> = serde_json::from_slice(json)?;
    let total = gems.len();
    let gems: Vec<Gem> = gems
        .into_values()
        .filter_map(|gem| serde_json::from_value(gem).ok())
        .collect();
    if gems.is_empty() && total > 0 {
        return Err(serde::de::Error::custom("no gem is of the expected shape"));
    }
    if gems.len() < total {
        tracing::warn!(
            skipped = total - gems.len(),
            "RePoE gems of the wrong shape skipped"
        );
    }
    Ok(gems
        .into_iter()
        .filter_map(|gem| gem.base_item)
        .filter(|item| item.release_state.as_deref() == Some("released"))
        .filter_map(|item| item.display_name)
        .filter(|name| !name.trim().is_empty())
        .collect())
}

impl Inner {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn get(&self, file: &str, largest: usize) -> Result<Vec<u8>, String> {
        let mut response = self
            .http
            .get(format!("{}/{file}", self.base))
            // Decoded here: reqwest's `gzip` feature would also decode the
            // test client's responses, whose size a test measures.
            .header(reqwest::header::ACCEPT_ENCODING, "gzip")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("{file} answered {}", response.status()));
        }
        let is_gzip = response
            .headers()
            .get(reqwest::header::CONTENT_ENCODING)
            .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"gzip"));
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            body.extend_from_slice(&chunk);
            if body.len() > largest {
                return Err(format!("{file} is too large"));
            }
        }
        if is_gzip {
            let mut plain = Vec::new();
            flate2::read::GzDecoder::new(&body[..])
                .take(largest as u64 + 1)
                .read_to_end(&mut plain)
                .map_err(|e| format!("{file} not decoded: {e}"))?;
            if plain.len() > largest {
                return Err(format!("{file} is too large"));
            }
            return Ok(plain);
        }
        Ok(body)
    }

    /// The list to keep: `None` when `RePoE` is still on the version loaded.
    async fn fetch(&self) -> Result<Option<GemList>, String> {
        let version = String::from_utf8_lossy(&self.get("version.txt", LARGEST_VERSION).await?)
            .trim()
            .to_string();
        if version.is_empty() || version.len() > 64 {
            return Err("version.txt is not a version".into());
        }
        let old = self.state().list.clone();
        if old.as_ref().is_some_and(|l| l.version == version) {
            return Ok(None);
        }
        if self.state().rejected.as_deref() == Some(&version) {
            return Err(format!("version {version} was refused already"));
        }
        let names = parse_gems(&self.get("skill_gems.min.json", LARGEST_BODY).await?)
            .map_err(|e| format!("skill_gems.min.json not read: {e}"))?;
        let old_len = old.map_or(0, |l| l.by_lowercase.len());
        let list = GemList::new(version, names);
        let len = list.by_lowercase.len();
        let refused = if len < FEWEST_NAMES {
            Some(format!("only {len} gem names found"))
        } else if len * 100 < old_len * (100 - LARGEST_SHRINK_PERCENT) {
            Some(format!("the list shrank from {old_len} to {len} names"))
        } else {
            None
        };
        if let Some(reason) = refused {
            self.state().rejected = Some(list.version);
            return Err(reason);
        }
        Ok(Some(list))
    }

    async fn refresh(&self) {
        // Set before the first await, so a refresh that panics still backs off.
        {
            let mut state = self.state();
            state.next_at = unix_now().saturating_add(wait_secs(state.failures.saturating_add(1)));
        }
        let answer = self.fetch().await;
        let (failures, list) = {
            let mut state = self.state();
            match answer {
                Ok(Some(list)) => {
                    tracing::info!(
                        version = %list.version,
                        names = list.by_lowercase.len(),
                        "gem names loaded from RePoE"
                    );
                    state.list = Some(Arc::new(list));
                    state.failures = 0;
                }
                Ok(None) => state.failures = 0,
                Err(reason) => {
                    if state.failures == 0 {
                        tracing::warn!(error = %reason, "gem names not loaded from RePoE");
                    }
                    state.failures = state.failures.saturating_add(1);
                }
            }
            state.next_at = unix_now().saturating_add(wait_secs(state.failures));
            (state.failures, state.list.clone())
        };
        self.save(failures, list).await;
    }

    async fn save(&self, failures: u32, list: Option<Arc<GemList>>) {
        let Some(pool) = &self.store else { return };
        let (version, names) = match list {
            Some(list) => {
                let mut names: Vec<&str> = list.names().collect();
                names.sort_unstable();
                (
                    Some(list.version.clone()),
                    serde_json::to_string(&names).ok(),
                )
            }
            None => (None, None),
        };
        let saved = sqlx::query(
            "INSERT INTO repoe_gem_names (id, attempted_at, failures, version, names)
             VALUES (1, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET attempted_at = excluded.attempted_at,
                failures = excluded.failures, version = excluded.version, names = excluded.names",
        )
        .bind(unix_now())
        .bind(i64::from(failures))
        .bind(version)
        .bind(names)
        .execute(pool)
        .await;
        if let Err(e) = saved {
            tracing::warn!(error = %e, "RePoE gem names not kept");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    // A trimmed excerpt of RePoE's PoE2 skill_gems.min.json (MIT licence,
    // https://github.com/repoe-fork/repoe): game data belongs to Grinding Gear
    // Games. Two gems share a display name, one is unreleased, one has no base item.
    const FIXTURE: &[u8] = include_bytes!("../../tests/data/repoe-skill-gems.json");

    #[test]
    fn released_gems_are_named_once_by_their_display_name() {
        let names = parse_gems(FIXTURE).unwrap();
        assert_eq!(
            names.into_iter().collect::<Vec<_>>(),
            ["Herald of Ice", "Reaper's Invocation", "Spark", "Untether"]
        );
        assert!(parse_gems(b"not json").is_err());
    }

    fn gem_json(count: usize) -> String {
        let gems: Vec<String> = (0..count)
            .map(|n| {
                format!(
                    r#""G{n}":{{"base_item":{{"display_name":"Gem {n}","release_state":"released"}}}}"#
                )
            })
            .collect();
        format!("{{{}}}", gems.join(","))
    }

    type Answers = Vec<(&'static str, u16, Vec<u8>)>;

    /// Answers by path (the last answer for a path repeats) and records requests.
    async fn server(answers: Answers) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let log = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let (seen, counts) = (log.clone(), Arc::new(std::sync::Mutex::new(Vec::new())));
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let read = socket.read(&mut buf).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buf[..read]).to_lowercase();
                let path = request.split(' ').nth(1).unwrap_or("").to_string();
                let nth = {
                    let mut counts = counts.lock().unwrap();
                    counts.push(path.clone());
                    counts.iter().filter(|p| **p == path).count() - 1
                };
                seen.lock().unwrap().push(request);
                let matching: Vec<_> = answers.iter().filter(|(p, ..)| path.ends_with(p)).collect();
                let (_, status, body) = matching[nth.min(matching.len() - 1)];
                let gzipped = path.ends_with("skill_gems.min.json") && *status == 200;
                let body = if gzipped {
                    let mut gz =
                        flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
                    gz.write_all(body).unwrap();
                    gz.finish().unwrap()
                } else {
                    body.clone()
                };
                let encoding = if gzipped {
                    "content-encoding: gzip\r\n"
                } else {
                    ""
                };
                let head = format!(
                    "HTTP/1.1 {status} X\r\n{encoding}content-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(&body).await;
            }
        });
        (base, log)
    }

    fn answer(
        path: &'static str,
        status: u16,
        body: impl Into<Vec<u8>>,
    ) -> (&'static str, u16, Vec<u8>) {
        (path, status, body.into())
    }

    fn hits(log: &Arc<std::sync::Mutex<Vec<String>>>, file: &str) -> usize {
        let needle = format!("/{file} ");
        log.lock()
            .unwrap()
            .iter()
            .filter(|r| r.contains(&needle))
            .count()
    }

    /// Asks for the list and waits for the task that was started to finish.
    async fn ask(gems: &RepoeGemNames) -> Option<Arc<GemList>> {
        let _ = gems.list();
        while gems.inner.state().fetching {
            tokio::task::yield_now().await;
        }
        gems.list()
    }

    fn due(gems: &RepoeGemNames) {
        gems.inner.state().next_at = 0;
    }

    #[tokio::test]
    async fn the_list_is_loaded_off_the_callers_path_gzipped_and_by_display_name() {
        let (base, log) = server(vec![
            answer("version.txt", 200, "1.0.1.2.2\n"),
            answer("skill_gems.min.json", 200, gem_json(600)),
        ])
        .await;
        let gems = RepoeGemNames::new(&base, None).await.unwrap();
        assert!(gems.list().is_none(), "the first call doesn't wait");
        let list = ask(&gems).await.unwrap();
        assert_eq!(list.version, "1.0.1.2.2");
        assert_eq!(list.by_lowercase["gem 7"], "Gem 7");
        assert_eq!(list.by_lowercase.len(), 600);
        assert!(
            log.lock()
                .unwrap()
                .iter()
                .any(|r| r.contains("accept-encoding:") && r.contains("gzip")),
            "{:?}",
            log.lock().unwrap()
        );
        assert!(log.lock().unwrap()[0].contains("user-agent: poe-queue/"));
        ask(&gems).await;
        assert_eq!(hits(&log, "version.txt"), 1, "polled hourly, not per call");
    }

    #[tokio::test]
    async fn an_unchanged_version_downloads_nothing_and_a_new_one_does() {
        let (base, log) = server(vec![
            answer("version.txt", 200, "1.0\n"),
            answer("version.txt", 200, "1.0\n"),
            answer("version.txt", 200, "1.1\n"),
            answer("skill_gems.min.json", 200, gem_json(600)),
            answer("skill_gems.min.json", 200, gem_json(620)),
        ])
        .await;
        let gems = RepoeGemNames::new(&base, None).await.unwrap();
        assert_eq!(ask(&gems).await.unwrap().by_lowercase.len(), 600);
        due(&gems);
        assert_eq!(ask(&gems).await.unwrap().version, "1.0");
        assert_eq!(hits(&log, "version.txt"), 2);
        assert_eq!(
            hits(&log, "skill_gems.min.json"),
            1,
            "unchanged: no download"
        );
        due(&gems);
        let list = ask(&gems).await.unwrap();
        assert_eq!(
            (list.version.as_str(), list.by_lowercase.len()),
            ("1.1", 620)
        );
        assert_eq!(hits(&log, "skill_gems.min.json"), 2);
    }

    #[tokio::test]
    async fn failures_are_waited_out_and_a_thin_or_shrunken_list_keeps_the_last() {
        let (base, log) = server(vec![
            answer("version.txt", 503, ""),
            answer("version.txt", 200, "1\n"),
            answer("version.txt", 200, "2\n"),
            answer("version.txt", 200, "3\n"),
            answer("skill_gems.min.json", 200, gem_json(600)),
            answer("skill_gems.min.json", 200, gem_json(100)),
            answer("skill_gems.min.json", 200, gem_json(440)),
        ])
        .await;
        let gems = RepoeGemNames::new(&base, None).await.unwrap();
        assert!(ask(&gems).await.is_none());
        assert!(ask(&gems).await.is_none());
        assert_eq!(hits(&log, "version.txt"), 1, "waited out, not asked again");
        due(&gems);
        assert_eq!(ask(&gems).await.unwrap().by_lowercase.len(), 600);
        due(&gems);
        assert_eq!(
            ask(&gems).await.unwrap().version,
            "1",
            "100 names is no list"
        );
        due(&gems);
        assert_eq!(
            ask(&gems).await.unwrap().version,
            "1",
            "440 of 600 not believed"
        );
        assert_eq!(hits(&log, "skill_gems.min.json"), 3);
    }

    #[tokio::test]
    async fn a_refused_version_is_not_downloaded_again() {
        let (base, log) = server(vec![
            answer("version.txt", 200, "1\n"),
            answer("skill_gems.min.json", 200, gem_json(100)),
        ])
        .await;
        let gems = RepoeGemNames::new(&base, None).await.unwrap();
        assert!(ask(&gems).await.is_none());
        due(&gems);
        assert!(ask(&gems).await.is_none());
        assert_eq!(hits(&log, "version.txt"), 2);
        assert_eq!(hits(&log, "skill_gems.min.json"), 1);
    }

    #[tokio::test]
    async fn a_first_list_below_the_floor_is_not_kept() {
        let (base, _) = server(vec![
            answer("version.txt", 200, "1\n"),
            answer("skill_gems.min.json", 200, gem_json(499)),
        ])
        .await;
        let gems = RepoeGemNames::new(&base, None).await.unwrap();
        assert!(ask(&gems).await.is_none());
        assert_eq!(gems.inner.state().failures, 1);
    }

    #[tokio::test]
    async fn a_restart_neither_loses_the_list_nor_asks_again_before_it_is_due() {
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
        let (base, log) = server(vec![
            answer("version.txt", 200, "1\n"),
            answer("skill_gems.min.json", 200, gem_json(600)),
        ])
        .await;
        let gems = RepoeGemNames::new(&base, Some(pool.clone())).await.unwrap();
        assert_eq!(ask(&gems).await.unwrap().by_lowercase.len(), 600);
        let restarted = RepoeGemNames::new(&base, Some(pool.clone())).await.unwrap();
        let list = restarted.list().unwrap();
        assert_eq!(
            (list.version.as_str(), list.by_lowercase["gem 1"].as_str()),
            ("1", "Gem 1")
        );
        assert_eq!(hits(&log, "version.txt"), 1, "not asked again");

        // Once due, the saved version is what an unchanged answer is compared with.
        due(&restarted);
        ask(&restarted).await;
        assert_eq!(hits(&log, "version.txt"), 2);
        assert_eq!(hits(&log, "skill_gems.min.json"), 1);
    }

    #[test]
    fn the_wait_grows_with_failures_up_to_an_hour() {
        let secs: Vec<_> = (0..8).map(wait_secs).collect();
        assert_eq!(secs, [3600, 300, 600, 1200, 2400, 3600, 3600, 3600]);
    }
}

#[cfg(test)]
mod fuzz_tests;
