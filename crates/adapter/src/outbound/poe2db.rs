//! The gems cut from an Uncut Spirit Gem, from poe2db's Spirit Gems page
//! (ADR 0019). One request about once a day; a failure is waited out with a
//! growing delay and only the first one is logged. poe2db has no API, so the
//! names are read out of the page's HTML.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use poe_queue_application::port::outbound::spirit_gems::{SpiritGems, SpiritGemsError};
use tokio::sync::Mutex;
use tokio::time::Instant;

const USER_AGENT: &str = concat!("poe-queue/", env!("CARGO_PKG_VERSION"));
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const REFRESH_AFTER: Duration = Duration::from_hours(24);
const FIRST_RETRY: Duration = Duration::from_mins(30);
const LONGEST_RETRY: Duration = Duration::from_hours(12);
/// A page with fewer gems than this is not the list, whatever it says.
const FEWEST_GEMS: usize = 20;
/// The page is about 180 KB; this stops a runaway answer.
const LARGEST_PAGE: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct State {
    names: Option<Arc<HashSet<String>>>,
    checked: Option<Instant>,
    failures: u32,
    /// Until when a failure is waited out.
    retry_at: Option<Instant>,
    last_error: Option<SpiritGemsError>,
}

pub struct Poe2dbSpiritGems {
    http: reqwest::Client,
    page: String,
    refresh_after: Duration,
    state: Mutex<State>,
}

impl Poe2dbSpiritGems {
    /// # Errors
    ///
    /// Returns an error when the HTTP client can't be built.
    pub fn new(base_url: &str) -> Result<Self, reqwest::Error> {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(REQUEST_TIMEOUT)
            .build()?;
        Ok(Self {
            http,
            page: format!("{}/us/Spirit_Gems", base_url.trim_end_matches('/')),
            refresh_after: REFRESH_AFTER,
            state: Mutex::new(State::default()),
        })
    }

    async fn fetch(&self) -> Result<HashSet<String>, String> {
        let response = self
            .http
            .get(&self.page)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !response.status().is_success() {
            return Err(format!("answered {}", response.status()));
        }
        let mut response = response;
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
}

#[async_trait]
impl SpiritGems for Poe2dbSpiritGems {
    async fn names(&self) -> Result<Arc<HashSet<String>>, SpiritGemsError> {
        // Held across the request, so one fetch serves every caller.
        let mut state = self.state.lock().await;
        let due = match (state.checked, state.retry_at) {
            (_, Some(at)) => Instant::now() >= at,
            (Some(at), None) => at.elapsed() >= self.refresh_after,
            (None, None) => true,
        };
        if due {
            match self.fetch().await {
                Ok(names) => {
                    state.names = Some(Arc::new(names));
                    state.checked = Some(Instant::now());
                    state.failures = 0;
                    state.retry_at = None;
                    state.last_error = None;
                }
                Err(reason) => {
                    if state.failures == 0 {
                        tracing::warn!(error = %reason, "spirit gem list not loaded from poe2db");
                    }
                    let wait = FIRST_RETRY
                        .saturating_mul(1 << state.failures.min(5))
                        .min(LONGEST_RETRY);
                    state.failures = state.failures.saturating_add(1);
                    state.retry_at = Some(Instant::now() + wait);
                    state.last_error = Some(SpiritGemsError(reason));
                }
            }
        }
        match (&state.names, &state.last_error) {
            (Some(names), _) => Ok(names.clone()),
            (None, Some(error)) => Err(error.clone()),
            (None, None) => Err(SpiritGemsError("not loaded".into())),
        }
    }
}

/// The names of the gems linked from the page: every `<a>` whose class is a
/// gem class (`gemitem`, `gem_red`, `gem_green`, `gem_blue`) and whose
/// content is plain text. Links are matched by class, not by address, as
/// poe2db writes the addresses in more than one way.
fn parse_spirit_gems(html: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut rest = html;
    while let Some(at) = rest.find("<a") {
        rest = &rest[at + 2..];
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let Some(end) = rest.find('>') else { break };
        let (tag, after) = (&rest[..end], &rest[end + 1..]);
        let Some(close) = after.find('<') else { break };
        if is_gem_class(class_of(tag)) {
            let text = decode(after[..close].trim());
            if !text.is_empty() && after[close..].starts_with("</a>") {
                names.insert(text);
            }
        }
        rest = after;
    }
    names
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
        .any(|c| c == "gemitem" || c.strip_prefix("gem_").is_some_and(|rest| !rest.is_empty()))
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
    fn only_the_class_attribute_counts() {
        let html = r#"<a data-class="gem_red" href="/">Fire</a>"#;
        assert!(parse_spirit_gems(html).is_empty());
    }

    #[test]
    fn markup_is_read_as_text() {
        let html = r##"<a class="gemitem" href="/x">Reaper&#39;s &amp; Co</a>
            <a class="nav-link gem_red" href="#">Fire</a>
            <a class="gemitem"><img src="x"></a>
            <a class="other">Nope</a><abbr class="gemitem">No</abbr>
            <a class="gem_" href="/">Bare</a>"##;
        let names = parse_spirit_gems(html);
        assert_eq!(
            names,
            HashSet::from(["Reaper's & Co".to_string(), "Fire".to_string()])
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

    #[tokio::test]
    async fn the_list_is_loaded_once_a_day() {
        let (base, hits) = server(vec![(200, PAGE.to_string())]).await;
        let gems = Poe2dbSpiritGems::new(&base).unwrap();
        assert_eq!(gems.names().await.unwrap().len(), 60);
        assert_eq!(gems.names().await.unwrap().len(), 60);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_failure_is_waited_out_and_a_thin_page_keeps_the_last_list() {
        let (base, hits) = server(vec![
            (503, String::new()),
            (200, PAGE.to_string()),
            (200, "<html>maintenance</html>".into()),
        ])
        .await;
        let mut gems = Poe2dbSpiritGems::new(&base).unwrap();
        gems.names().await.unwrap_err();
        gems.names().await.unwrap_err();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "waited out, not asked again"
        );
        gems.state.get_mut().retry_at = None;
        assert_eq!(gems.names().await.unwrap().len(), 60);
        gems.refresh_after = Duration::ZERO;
        assert_eq!(gems.names().await.unwrap().len(), 60, "thin page ignored");
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        assert!(gems.state.get_mut().retry_at.is_some());
    }
}
