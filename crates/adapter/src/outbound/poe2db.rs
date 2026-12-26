//! The gems cut from an Uncut Spirit Gem, from poe2db's Spirit Gems page
//! (ADR 0019). One request about once a day; a failure is waited out with a
//! growing delay and only the first one is logged. poe2db has no API, so the
//! names are read out of the page's HTML.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use poe_queue_application::port::outbound::spirit_gems::{SpiritGems, SpiritGemsError};
use sqlx::SqlitePool;

pub(super) const USER_AGENT: &str = concat!("poe-queue/", env!("CARGO_PKG_VERSION"));
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const REFRESH_AFTER: Duration = Duration::from_hours(24);
const FIRST_RETRY: Duration = Duration::from_mins(30);
const LONGEST_RETRY: Duration = Duration::from_hours(12);
/// A page with fewer gems than this is not the list, whatever it says.
const FEWEST_GEMS: usize = 20;
/// A new list this much smaller than the last good one is not believed: a gem
/// absent from the list is taken for a skill gem, so a broken page would
/// turn spirit gems into skill gems.
const LARGEST_SHRINK_PERCENT: usize = 25;
/// The page is about 180 KB; this stops a runaway answer.
const LARGEST_PAGE: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct State {
    names: Option<Arc<HashSet<String>>>,
    /// Unix seconds before which the page is not asked for again.
    next_at: i64,
    failures: u32,
    last_error: Option<SpiritGemsError>,
    fetching: bool,
}

struct Inner {
    http: reqwest::Client,
    page: String,
    refresh_after: Duration,
    state: std::sync::Mutex<State>,
    store: Option<SqlitePool>,
}

pub struct Poe2dbSpiritGems {
    inner: Arc<Inner>,
}

fn unix_now() -> i64 {
    poe_queue_domain::time::now().unix_timestamp()
}

impl Poe2dbSpiritGems {
    /// With a `store`, the last list and when poe2db was last asked survive a
    /// restart, so a restart loop doesn't ask again.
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
            let saved = sqlx::query_as::<_, (i64, i64, Option<String>)>(
                "SELECT attempted_at, failures, names FROM spirit_gem_list WHERE id = 1",
            )
            .fetch_optional(pool)
            .await;
            match saved {
                Ok(Some((attempted, failures, names))) => {
                    state.failures = u32::try_from(failures).unwrap_or(0);
                    state.next_at =
                        attempted.saturating_add(wait_secs(REFRESH_AFTER, state.failures));
                    match names.map(|json| serde_json::from_str::<HashSet<String>>(&json)) {
                        Some(Ok(names)) => state.names = Some(Arc::new(names)),
                        Some(Err(e)) => {
                            tracing::warn!(error = %e, "saved spirit gem list unreadable");
                            state.next_at = 0;
                        }
                        // A first run that failed: the wait stays.
                        None => {}
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "saved spirit gem list not read"),
            }
        }
        Ok(Self {
            inner: Arc::new(Inner {
                http,
                page: format!("{}/us/Spirit_Gems", base_url.trim_end_matches('/')),
                refresh_after: REFRESH_AFTER,
                state: std::sync::Mutex::new(state),
                store,
            }),
        })
    }
}

/// How long to wait after `failures` failures in a row (none: the usual wait).
fn wait_secs(refresh_after: Duration, failures: u32) -> i64 {
    let wait = match failures {
        0 => refresh_after,
        n => FIRST_RETRY
            .saturating_mul(1 << (n - 1).min(5))
            .min(LONGEST_RETRY),
    };
    i64::try_from(wait.as_secs()).unwrap_or(i64::MAX)
}

/// Clears `fetching` however a refresh ends, a panic included.
struct Fetching(Arc<Inner>);

impl Drop for Fetching {
    fn drop(&mut self) {
        self.0.state().fetching = false;
    }
}

impl Inner {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn fetch(&self) -> Result<HashSet<String>, String> {
        let mut response = self
            .http
            .get(&self.page)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("answered {}", response.status()));
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            body.extend_from_slice(&chunk);
            if body.len() > LARGEST_PAGE {
                return Err("the page is too large".into());
            }
        }
        let names = parse_spirit_gems(&String::from_utf8_lossy(&body));
        if names.len() < FEWEST_GEMS {
            return Err(format!("only {} gems found in the page", names.len()));
        }
        Ok(names)
    }

    /// Ask poe2db and keep the answer if it can be believed.
    async fn refresh(&self) {
        let answer = self.fetch().await.and_then(|names| {
            let old = self.state().names.as_ref().map_or(0, |n| n.len());
            if names.len() * 100 < old * (100 - LARGEST_SHRINK_PERCENT) {
                return Err(format!(
                    "the list shrank from {old} to {} gems",
                    names.len()
                ));
            }
            Ok(names)
        });
        let saved = {
            let mut state = self.state();
            state.fetching = false;
            match answer {
                Ok(names) => {
                    state.names = Some(Arc::new(names));
                    state.failures = 0;
                    state.last_error = None;
                }
                Err(reason) => {
                    if state.failures == 0 {
                        tracing::warn!(error = %reason, "spirit gem list not loaded from poe2db");
                    }
                    state.failures = state.failures.saturating_add(1);
                    state.last_error = Some(SpiritGemsError(reason));
                }
            }
            let secs = wait_secs(self.refresh_after, state.failures);
            state.next_at = unix_now().saturating_add(secs);
            (state.failures, state.names.clone())
        };
        self.save(saved.0, saved.1).await;
    }

    async fn save(&self, failures: u32, names: Option<Arc<HashSet<String>>>) {
        let Some(pool) = &self.store else { return };
        let names = names.and_then(|n| serde_json::to_string(&*n).ok());
        let saved = sqlx::query(
            "INSERT INTO spirit_gem_list (id, attempted_at, failures, names) VALUES (1, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET attempted_at = excluded.attempted_at,
                failures = excluded.failures, names = excluded.names",
        )
        .bind(unix_now())
        .bind(i64::from(failures))
        .bind(names)
        .execute(pool)
        .await;
        if let Err(e) = saved {
            tracing::warn!(error = %e, "spirit gem list not kept");
        }
    }
}

#[async_trait]
impl SpiritGems for Poe2dbSpiritGems {
    /// Never waits on poe2db: a list that is due is refreshed in a task of
    /// its own, and what is loaded is served meanwhile.
    async fn names(&self) -> Result<Arc<HashSet<String>>, SpiritGemsError> {
        let (answer, start) = {
            let mut state = self.inner.state();
            let start = !state.fetching && unix_now() >= state.next_at;
            state.fetching |= start;
            let answer = match (&state.names, &state.last_error) {
                (Some(names), _) => Ok(names.clone()),
                (None, Some(error)) => Err(error.clone()),
                (None, None) => Err(SpiritGemsError("not loaded yet".into())),
            };
            (answer, start)
        };
        if start {
            let guard = Fetching(self.inner.clone());
            tokio::spawn(async move { guard.0.refresh().await });
        }
        answer
    }
}

/// The names of the gems linked from the page: every `<a>` whose class is a
/// gem class (`gemitem`, `gem_red`, `gem_green`, `gem_blue`) and whose text
/// is not empty (an image link has none). Links are matched by class, not by
/// address, as poe2db writes the addresses in more than one way.
fn parse_spirit_gems(html: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut rest = html;
    while let Some(at) = rest.find("<a") {
        rest = &rest[at + 2..];
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        // An opener's tag and text end at the next `<a` or `>`/`</a>`, so
        // each byte is scanned about once, not once per unclosed opener.
        let Some(end) = rest
            .find(['>', '<'])
            .filter(|&e| rest.as_bytes()[e] == b'>')
        else {
            continue;
        };
        let (tag, after) = (&rest[..end], &rest[end + 1..]);
        let Some(close) = link_text_end(after) else {
            rest = after;
            continue;
        };
        if is_gem_class(class_of(tag)) {
            let text = decode(strip_tags(&after[..close]).trim());
            // Entities can decode to blanks or control characters.
            let text = text.trim();
            if !text.is_empty() && !text.chars().any(char::is_control) {
                names.insert(text.to_owned());
            }
        }
        rest = after;
    }
    names
}

/// Where the text of a link ends: its `</a>`, unless another link opens first.
fn link_text_end(after: &str) -> Option<usize> {
    let mut at = 0;
    while let Some(lt) = after[at..].find('<') {
        let pos = at + lt;
        let tail = &after[pos..];
        if tail.starts_with("</a>") {
            return Some(pos);
        }
        if tail
            .strip_prefix("<a")
            .is_some_and(|t| t.starts_with(char::is_whitespace))
        {
            return None;
        }
        at = pos + 1;
    }
    None
}

fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn class_of(tag: &str) -> &str {
    // Only the `class` attribute itself, not `data-class` and the like.
    let Some(at) = tag.find(" class=\"") else {
        return "";
    };
    let value = &tag[at + 8..];
    value.split('"').next().unwrap_or("")
}

fn is_gem_class(class: &str) -> bool {
    class
        .split_whitespace()
        .any(|c| matches!(c, "gemitem" | "gem_red" | "gem_green" | "gem_blue"))
}

fn decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let decoded = rest.find(';').filter(|&end| end <= 8).and_then(|end| {
            let c = match &rest[1..end] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                entity => {
                    let digits = entity.strip_prefix('#')?;
                    let code = match digits.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => digits.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, end + 1))
        });
        if let Some((c, len)) = decoded {
            out.push(c);
            rest = &rest[len..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    const PAGE: &str = include_str!("../../tests/data/poe2db-spirit-gems.html");

    #[test]
    fn the_saved_page_names_every_gem_including_those_a_link_pattern_misses() {
        let names = parse_spirit_gems(PAGE);
        for gem in [
            "War Banner",
            "Herald of Ice",
            "Ghost Dance",
            "Blasphemy",
            "Reaper's Invocation",
            "Wolf Pack",
        ] {
            assert!(names.contains(gem), "{gem} missing from {names:?}");
        }
        assert_eq!(names.len(), 60);
        assert!(!names.contains("Skeletal Brute") && !names.contains("Spark"));
        assert!(names.iter().all(|n| !n.contains('<') && !n.contains("&#")));
    }

    #[test]
    fn markup_is_read_as_text() {
        let html = r##"<a class="gemitem" href="/x">Reaper&#39;s &amp; Co</a>
            <a class="nav-link gem_red" href="#">Fire</a>
            <a class="gemitem" href="/y"><span>Cold</span> Snap</a>
            <a class="gemitem"><img src="x"></a>
            <a class="gem_tags">Tags</a><a data-class="gem_red">Data</a>
            <a class="other">Nope</a><abbr class="gemitem">No</abbr>
            <a class="gem_" href="/">Bare</a>"##;
        let names = parse_spirit_gems(html);
        assert_eq!(
            names,
            HashSet::from([
                "Reaper's & Co".to_string(),
                "Fire".to_string(),
                "Cold Snap".to_string()
            ])
        );
    }

    /// Answers each connection with the next canned `(status, body)`.
    async fn server(answers: Vec<(u16, String)>) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let count = hits.clone();
        tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let n = count.fetch_add(1, Ordering::SeqCst);
                let (status, body) = answers[n.min(answers.len() - 1)].clone();
                let mut buf = [0u8; 2048];
                let _ = socket.read(&mut buf).await;
                let reply = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        (base, hits)
    }

    /// Asks for the names and waits for the task that was started to finish.
    async fn ask(gems: &Poe2dbSpiritGems) -> Result<Arc<HashSet<String>>, SpiritGemsError> {
        let first = gems.names().await;
        while gems.inner.state().fetching {
            tokio::task::yield_now().await;
        }
        if first.is_ok() {
            first
        } else {
            gems.names().await
        }
    }

    fn due(gems: &Poe2dbSpiritGems) {
        gems.inner.state().next_at = 0;
    }

    fn gem_list(count: usize) -> String {
        (0..count).fold(String::new(), |mut page, n| {
            use std::fmt::Write;
            let _ = write!(page, r#"<a class="gemitem">Gem {n}</a>"#);
            page
        })
    }

    #[tokio::test]
    async fn the_list_is_loaded_once_a_day_off_the_callers_path() {
        let (base, hits) = server(vec![(200, PAGE.to_string())]).await;
        let gems = Poe2dbSpiritGems::new(&base, None).await.unwrap();
        assert!(gems.names().await.is_err(), "the first call doesn't wait");
        while gems.inner.state().fetching {
            tokio::task::yield_now().await;
        }
        assert_eq!(gems.names().await.unwrap().len(), 60);
        assert_eq!(gems.names().await.unwrap().len(), 60);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn failures_are_waited_out_and_a_thin_or_shrunken_list_keeps_the_last() {
        let (base, hits) = server(vec![
            (503, String::new()),
            (200, PAGE.to_string()),
            (200, "<html>maintenance</html>".into()),
            (200, gem_list(30)),
        ])
        .await;
        let gems = Poe2dbSpiritGems::new(&base, None).await.unwrap();
        ask(&gems).await.unwrap_err();
        ask(&gems).await.unwrap_err();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "waited out, not asked again"
        );
        due(&gems);
        assert_eq!(ask(&gems).await.unwrap().len(), 60);
        due(&gems);
        assert_eq!(ask(&gems).await.unwrap().len(), 60, "thin page ignored");
        due(&gems);
        assert_eq!(ask(&gems).await.unwrap().len(), 60, "30 of 60 not believed");
        assert_eq!(hits.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn a_restart_neither_loses_the_list_nor_asks_again_before_it_is_due() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::raw_sql(include_str!(
            "../../../../migrations/016_spirit_gem_list.sql"
        ))
        .execute(&pool)
        .await
        .unwrap();
        let (base, hits) = server(vec![(200, PAGE.to_string())]).await;
        let gems = Poe2dbSpiritGems::new(&base, Some(pool.clone()))
            .await
            .unwrap();
        assert_eq!(ask(&gems).await.unwrap().len(), 60);
        let restarted = Poe2dbSpiritGems::new(&base, Some(pool)).await.unwrap();
        assert_eq!(restarted.names().await.unwrap().len(), 60);
        assert_eq!(hits.load(Ordering::SeqCst), 1, "not asked again");
    }
}

#[cfg(test)]
mod fuzz_tests;
