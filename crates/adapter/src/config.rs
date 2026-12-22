use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use poe_queue_domain::league::League;

/// The most of a trade rate-limit window `TRADE_RATE_MARGIN` can keep free.
const MAX_RATE_MARGIN_PERCENT: u8 = 50;

/// Every setting, grouped by what it configures. The defaults live in the
/// `Default` impls; `from_lookup` only overrides what the environment sets.
#[derive(Debug, Clone, Default)]
pub struct AppConfig {
    pub server: Server,
    pub database: Database,
    pub session: Session,
    pub pricing: Pricing,
    pub trade: Trade,
}

#[derive(Debug, Clone)]
pub struct Server {
    pub host: String,
    pub port: u16,
    /// Reverse proxies in front of the server that append the client address
    /// to `X-Forwarded-For`; 0 uses the TCP peer address. Used for rate limits.
    pub trusted_proxy_hops: usize,
    /// Address people use to reach the site, e.g. `https://queue.example.com`,
    /// used to build invite links. `None` uses the address in the browser.
    pub public_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct Database {
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct Session {
    /// Mark the session cookie `Secure`. Browsers then only send it over HTTPS
    /// (or to localhost), so turn it off to use plain HTTP on a LAN in development.
    pub cookie_secure: bool,
}

#[derive(Debug, Clone)]
pub struct Pricing {
    pub poe2scout_url: String,
    /// `None` uses the current softcore league reported by `PoE2` Scout.
    pub league: Option<League>,
    /// How often prices are refreshed; they count as stale after two missed
    /// refreshes.
    pub refresh_interval: Duration,
}

#[derive(Debug, Clone)]
pub struct Trade {
    /// Official trade site, searched for 21/20 gem prices (ADR 0011).
    pub url: String,
    /// Contact (e.g. an email address) added to the trade site User-Agent,
    /// as GGG asks of API clients. `None` sends the plain User-Agent.
    pub contact: Option<String>,
    /// Shortest pause between two requests to the trade site, which locks out
    /// clients that go faster. Only lowered against a stand-in site.
    pub min_interval: Duration,
    /// Percentage of each trade rate-limit window kept free, and never fewer
    /// than one request (ADR 0015).
    pub rate_margin_percent: u8,
    /// Most trade requests waiting at once; more are refused (ADR 0015).
    pub queue_size: usize,
    /// How long a page waits for a trade request before it is told to try
    /// again (ADR 0015).
    pub page_wait: Duration,
    /// How long a trade price is reused before it is searched again. The site
    /// allows about one search every 10 seconds, sustained.
    pub cache_ttl: Duration,
    /// Most trade searches of one scheduled refresh; the longest unsearched
    /// go first and the rest wait for the next one. At the pace the site
    /// allows, the default takes under 20 minutes.
    pub refresh_limit: usize,
}

impl Default for Server {
    fn default() -> Self {
        Self {
            host: "127.0.0.1".into(),
            port: 8080,
            trusted_proxy_hops: 0,
            public_url: None,
        }
    }
}

impl Default for Database {
    fn default() -> Self {
        Self {
            url: "sqlite://data/poe-queue.db?mode=rwc".into(),
        }
    }
}

impl Default for Session {
    fn default() -> Self {
        Self {
            cookie_secure: true,
        }
    }
}

impl Default for Pricing {
    fn default() -> Self {
        Self {
            poe2scout_url: "https://api.poe2scout.com".into(),
            league: None,
            refresh_interval: minutes(30),
        }
    }
}

impl Default for Trade {
    fn default() -> Self {
        Self {
            url: "https://www.pathofexile.com".into(),
            contact: None,
            min_interval: Duration::from_millis(250),
            rate_margin_percent: 10,
            queue_size: 200,
            page_wait: Duration::from_secs(120),
            cache_ttl: minutes(15),
            refresh_limit: 100,
        }
    }
}

const fn minutes(m: u64) -> Duration {
    Duration::from_secs(m * 60)
}

/// Every invalid setting, so one start-up shows all of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(Vec<String>);

impl ConfigError {
    #[must_use]
    pub fn problems(&self) -> &[String] {
        &self.0
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0.join("; "))
    }
}

impl std::error::Error for ConfigError {}

impl AppConfig {
    /// Settings for tests only: a local run's defaults, with no outside access
    /// and nothing that slows a test down.
    #[must_use]
    pub fn test() -> Self {
        Self {
            server: Server {
                port: 0,
                ..Server::default()
            },
            session: Session {
                cookie_secure: false,
            },
            pricing: Pricing {
                // Nothing listens here; tests never refresh prices, and without
                // a league list the only league on offer is Standard.
                poe2scout_url: "http://127.0.0.1:1".into(),
                ..Pricing::default()
            },
            trade: Trade {
                // Nothing listens here either: tests seed trade prices in SQLite.
                url: "http://127.0.0.1:1".into(),
                min_interval: Duration::from_secs(1),
                ..Trade::default()
            },
            ..Self::default()
        }
    }

    /// The directory the SQLite file lives in, for a `sqlite:` URL that names
    /// a file in one.
    #[must_use]
    pub fn database_dir(&self) -> Option<&std::path::Path> {
        let path = self.database.url.strip_prefix("sqlite:")?;
        let path = path.strip_prefix("//").unwrap_or(path);
        let path = path.split('?').next()?;
        if path.starts_with(':') {
            return None;
        }
        std::path::Path::new(path)
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
    }

    #[must_use]
    pub fn bind_addr(&self) -> String {
        format!("{}:{}", self.server.host, self.server.port)
    }

    /// Reads settings from the environment.
    ///
    /// # Errors
    ///
    /// Returns every setting that is set but invalid, see [`Self::from_lookup`].
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Read settings through `var`, so tests needn't touch the environment.
    /// A blank value counts as unset and takes the default; a value that is
    /// set but invalid is an error, never a guess.
    ///
    /// # Errors
    ///
    /// Returns every invalid setting at once.
    pub fn from_lookup(var: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let mut env = Env {
            var,
            problems: Vec::new(),
        };
        // Cloud Run sets K_SERVICE. Its front end proxies every request and
        // appends the client address to X-Forwarded-For, and the container
        // must listen on all interfaces.
        let cloud_run = env.text("K_SERVICE").is_some();
        let defaults = Server::default();
        let server = Server {
            host: env.text("HOST").unwrap_or_else(|| {
                if cloud_run {
                    "0.0.0.0".into()
                } else {
                    defaults.host
                }
            }),
            port: env.number("PORT", defaults.port, "a port number", |_| true),
            trusted_proxy_hops: env.number(
                "TRUSTED_PROXY_HOPS",
                usize::from(cloud_run),
                "a whole number",
                |_| true,
            ),
            public_url: env.optional("PUBLIC_URL", "an origin like https://example.com", |u| {
                parse_public_url(u)
            }),
        };
        let database = Database {
            url: env
                .text("DATABASE_URL")
                .unwrap_or_else(|| Database::default().url),
        };
        let session = Session {
            cookie_secure: env.boolean("COOKIE_SECURE", Session::default().cookie_secure),
        };
        let defaults = Pricing::default();
        let pricing = Pricing {
            poe2scout_url: env.text("POE2SCOUT_URL").unwrap_or(defaults.poe2scout_url),
            league: env.optional("POE_LEAGUE", "1 to 64 characters", |l| League::new(l).ok()),
            refresh_interval: env.duration(
                "PRICE_REFRESH_INTERVAL",
                Some(Legacy::Minutes("PRICE_REFRESH_MINUTES")),
                defaults.refresh_interval,
                false,
            ),
        };
        let defaults = Trade::default();
        let trade = Trade {
            url: env.text("TRADE_URL").unwrap_or(defaults.url),
            contact: env.text("TRADE_CONTACT"),
            min_interval: env.duration(
                "TRADE_MIN_INTERVAL",
                Some(Legacy::Millis("TRADE_MIN_INTERVAL_MS")),
                defaults.min_interval,
                true,
            ),
            rate_margin_percent: env.percent(
                "TRADE_RATE_MARGIN",
                defaults.rate_margin_percent,
                MAX_RATE_MARGIN_PERCENT,
            ),
            queue_size: env.positive("TRADE_QUEUE_SIZE", defaults.queue_size),
            page_wait: env.duration(
                "TRADE_PAGE_WAIT",
                Some(Legacy::Seconds("TRADE_PAGE_WAIT_SECS")),
                defaults.page_wait,
                false,
            ),
            cache_ttl: env.duration(
                "TRADE_CACHE_TTL",
                Some(Legacy::Minutes("TRADE_CACHE_MINUTES")),
                defaults.cache_ttl,
                false,
            ),
            refresh_limit: env.positive("TRADE_REFRESH_LIMIT", defaults.refresh_limit),
        };
        if env.problems.is_empty() {
            Ok(Self {
                server,
                database,
                session,
                pricing,
                trade,
            })
        } else {
            Err(ConfigError(env.problems))
        }
    }
}

/// The old name of a duration setting, whose value has a fixed unit.
#[derive(Clone, Copy)]
enum Legacy {
    Millis(&'static str),
    Seconds(&'static str),
    Minutes(&'static str),
}

impl Legacy {
    fn key(self) -> &'static str {
        match self {
            Self::Millis(k) | Self::Seconds(k) | Self::Minutes(k) => k,
        }
    }

    fn expected(self, zero_ok: bool) -> String {
        let unit = match self {
            Self::Millis(_) => "milliseconds",
            Self::Seconds(_) => "seconds",
            Self::Minutes(_) => "minutes",
        };
        let above = if zero_ok { "" } else { " above 0" };
        format!("a whole number of {unit}{above}")
    }

    fn parse(self, raw: &str, zero_ok: bool) -> Option<Duration> {
        // Minutes stay within u32 so that converting can't overflow.
        let n: u64 = match self {
            Self::Minutes(_) => u32::try_from(raw.parse::<u64>().ok()?).ok()?.into(),
            _ => raw.parse().ok()?,
        };
        if n == 0 && !zero_ok {
            return None;
        }
        Some(match self {
            Self::Millis(_) => Duration::from_millis(n),
            Self::Seconds(_) => Duration::from_secs(n),
            Self::Minutes(_) => minutes(n),
        })
    }
}

/// A whole number and a unit: `250ms`, `30s`, `2m` or `1h`.
fn parse_duration(raw: &str) -> Option<Duration> {
    let split = raw.find(|c: char| !c.is_ascii_digit())?;
    let (digits, unit) = raw.split_at(split);
    let n: u64 = digits.parse().ok()?;
    let per_unit = match unit {
        "ms" => return Some(Duration::from_millis(n)),
        "s" => 1,
        "m" => 60,
        "h" => 3600,
        _ => return None,
    };
    Some(Duration::from_secs(n.checked_mul(per_unit)?))
}

/// Reads settings through a lookup, noting each invalid one and carrying on
/// with its default so that all of them are reported.
struct Env<F> {
    var: F,
    problems: Vec<String>,
}

impl<F: Fn(&str) -> Option<String>> Env<F> {
    fn text(&self, key: &str) -> Option<String> {
        (self.var)(key)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    fn reject(&mut self, key: &str, expected: &str, got: &str) {
        self.problems
            .push(format!("{key} must be {expected}, got {got:?}"));
    }

    /// A value `check` accepts, parsed by `FromStr`.
    fn number<T: FromStr>(
        &mut self,
        key: &str,
        default: T,
        expected: &str,
        check: impl Fn(&T) -> bool,
    ) -> T {
        let Some(raw) = self.text(key) else {
            return default;
        };
        if let Some(n) = raw.parse().ok().filter(|n| check(n)) {
            return n;
        }
        self.reject(key, expected, &raw);
        default
    }

    fn positive<T: FromStr + Default + PartialOrd>(&mut self, key: &str, default: T) -> T {
        self.number(key, default, "a whole number above 0", |n| {
            *n > T::default()
        })
    }

    /// A duration with a unit, `250ms` or `2m`. Its old name, if still set,
    /// takes a bare number in a fixed unit and is deprecated.
    fn duration(
        &mut self,
        key: &str,
        legacy: Option<Legacy>,
        default: Duration,
        zero_ok: bool,
    ) -> Duration {
        let expected = if zero_ok {
            "a duration like 250ms, 30s, 2m or 1h"
        } else {
            "a duration above 0 like 250ms, 30s, 2m or 1h"
        };
        let parse_new = |raw: &str| parse_duration(raw).filter(|d| zero_ok || !d.is_zero());
        let new = self.text(key);
        let old = legacy.and_then(|l| self.text(l.key()).map(|raw| (l, raw)));
        let parsed_old = |old: &(Legacy, String)| old.0.parse(&old.1, zero_ok);
        match (new, old) {
            (None, None) => default,
            (Some(raw), None) => parse_new(&raw).unwrap_or_else(|| {
                self.reject(key, expected, &raw);
                default
            }),
            (None, Some(old)) => {
                let (legacy, raw) = &old;
                tracing::warn!("{} is deprecated; use {key} instead", legacy.key());
                parsed_old(&old).unwrap_or_else(|| {
                    self.reject(legacy.key(), &legacy.expected(zero_ok), raw);
                    default
                })
            }
            (Some(raw), Some(old)) => {
                let (legacy, old_raw) = &old;
                match (parse_new(&raw), parsed_old(&old)) {
                    (Some(a), Some(b)) if a == b => {
                        tracing::warn!("{} is deprecated; use {key} only", legacy.key());
                        a
                    }
                    (Some(_), Some(_)) => {
                        self.problems.push(format!(
                            "{key} and {} are both set, to different values; set only {key}",
                            legacy.key()
                        ));
                        default
                    }
                    (new, old_parsed) => {
                        if new.is_none() {
                            self.reject(key, expected, &raw);
                        }
                        if old_parsed.is_none() {
                            self.reject(legacy.key(), &legacy.expected(zero_ok), old_raw);
                        }
                        default
                    }
                }
            }
        }
    }

    /// A whole percentage up to `max`, with an optional `%`.
    fn percent(&mut self, key: &str, default: u8, max: u8) -> u8 {
        let Some(raw) = self.text(key) else {
            return default;
        };
        let digits = raw.strip_suffix('%').unwrap_or(&raw).trim_end();
        if let Some(p) = digits.parse().ok().filter(|p| *p <= max) {
            return p;
        }
        self.reject(
            key,
            &format!("a whole percentage up to {max}, like 10 or 10%"),
            &raw,
        );
        default
    }

    fn boolean(&mut self, key: &str, default: bool) -> bool {
        let Some(raw) = self.text(key) else {
            return default;
        };
        if let Some(b) = parse_bool(&raw) {
            return b;
        }
        self.reject(key, "true/false, yes/no, on/off or 1/0", &raw);
        default
    }

    /// A value `parse` accepts, or `None` when the setting is unset.
    fn optional<T>(
        &mut self,
        key: &str,
        expected: &str,
        parse: impl Fn(&str) -> Option<T>,
    ) -> Option<T> {
        let raw = self.text(key)?;
        let parsed = parse(&raw);
        if parsed.is_none() {
            self.reject(key, expected, &raw);
        }
        parsed
    }
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// An `http(s)://host[:port][/path]` origin, without a trailing slash.
fn parse_public_url(raw: &str) -> Option<String> {
    let url = raw.trim().trim_end_matches('/');
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let valid = !rest.is_empty()
        && !rest.starts_with('/')
        && !rest.contains(['?', '#', ' ', '"', '<', '>']);
    valid.then(|| url.to_string())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Duration;

    use super::{AppConfig, ConfigError, parse_public_url};

    fn config(vars: &[(&str, &str)]) -> Result<AppConfig, ConfigError> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        AppConfig::from_lookup(|k| vars.get(k).cloned())
    }

    fn error(vars: &[(&str, &str)]) -> String {
        config(vars).unwrap_err().to_string()
    }

    #[test]
    fn the_database_directory_comes_from_the_url() {
        let dir = |url| {
            let c = config(&[("DATABASE_URL", url)]).unwrap();
            c.database_dir().map(|d| d.to_str().unwrap().to_string())
        };
        assert_eq!(
            dir("sqlite://data/app.db?mode=rwc").as_deref(),
            Some("data")
        );
        assert_eq!(
            dir("sqlite:/var/lib/poe/app.db").as_deref(),
            Some("/var/lib/poe")
        );
        assert_eq!(dir("sqlite://app.db"), None);
        assert_eq!(dir("sqlite::memory:"), None);
    }

    #[test]
    fn defaults_suit_a_local_run() {
        let c = config(&[]).unwrap();
        assert_eq!(c.bind_addr(), "127.0.0.1:8080");
        assert_eq!(c.server.trusted_proxy_hops, 0);
        assert!(c.session.cookie_secure);
        assert_eq!(c.pricing.refresh_interval, Duration::from_mins(30));
        let trade = &c.trade;
        assert_eq!(trade.min_interval, Duration::from_millis(250));
        assert_eq!(trade.rate_margin_percent, 10);
        assert_eq!(trade.queue_size, 200);
        assert_eq!(trade.page_wait, Duration::from_secs(120));
        assert_eq!(trade.cache_ttl, Duration::from_mins(15));
        assert_eq!(trade.refresh_limit, 100);
    }

    #[test]
    fn blank_values_are_unset() {
        let c = config(&[("PORT", " "), ("TRADE_QUEUE_SIZE", ""), ("POE_LEAGUE", " ")]).unwrap();
        assert_eq!(c.server.port, 8080);
        assert_eq!(c.trade.queue_size, 200);
        assert_eq!(c.pricing.league, None);
    }

    #[test]
    fn port_comes_from_the_environment_and_must_be_valid() {
        assert_eq!(config(&[("PORT", "9000")]).unwrap().server.port, 9000);
        assert!(error(&[("PORT", "http")]).contains("PORT"));
        config(&[("PORT", "70000")]).unwrap_err();
    }

    #[test]
    fn cloud_run_listens_everywhere_behind_one_proxy() {
        let c = config(&[("K_SERVICE", "poe-queue"), ("PORT", "8080")]).unwrap();
        assert_eq!(c.bind_addr(), "0.0.0.0:8080");
        assert_eq!(c.server.trusted_proxy_hops, 1);
        // Explicit settings still win.
        let c = config(&[
            ("K_SERVICE", "poe-queue"),
            ("HOST", "127.0.0.1"),
            ("TRUSTED_PROXY_HOPS", "2"),
        ])
        .unwrap();
        assert_eq!(
            (c.server.host.as_str(), c.server.trusted_proxy_hops),
            ("127.0.0.1", 2)
        );
    }

    #[test]
    fn cookie_secure_accepts_only_booleans() {
        for (value, expected) in [
            ("true", true),
            ("1", true),
            ("Yes", true),
            ("on", true),
            ("FALSE", false),
            ("0", false),
            ("no", false),
            ("off", false),
        ] {
            let c = config(&[("COOKIE_SECURE", value)]).unwrap();
            assert_eq!(c.session.cookie_secure, expected, "{value}");
        }
        assert!(error(&[("COOKIE_SECURE", "flase")]).contains("COOKIE_SECURE"));
    }

    #[test]
    fn whole_number_settings_reject_anything_else() {
        for (key, bad) in [
            ("TRUSTED_PROXY_HOPS", "one"),
            ("TRUSTED_PROXY_HOPS", "-1"),
            ("PRICE_REFRESH_MINUTES", "0"),
            ("PRICE_REFRESH_MINUTES", "-5"),
            ("PRICE_REFRESH_MINUTES", "soon"),
            ("PRICE_REFRESH_MINUTES", "18446744073709551615"),
            ("TRADE_MIN_INTERVAL_MS", "fast"),
            ("TRADE_MIN_INTERVAL_MS", "1.5"),
            ("TRADE_RATE_MARGIN", "51"),
            ("TRADE_RATE_MARGIN", "-1"),
            ("TRADE_RATE_MARGIN", "2.5"),
            ("TRADE_QUEUE_SIZE", "0"),
            ("TRADE_PAGE_WAIT_SECS", "0"),
            ("TRADE_CACHE_MINUTES", "often"),
            ("TRADE_REFRESH_LIMIT", "-1"),
        ] {
            let err = error(&[(key, bad)]);
            assert!(err.contains(key), "{key}={bad}: {err}");
        }
    }

    #[test]
    fn durations_take_a_unit() {
        let wait = |v| config(&[("TRADE_PAGE_WAIT", v)]).map(|c| c.trade.page_wait);
        assert_eq!(wait("90s"), Ok(Duration::from_secs(90)));
        assert_eq!(wait("2m"), Ok(Duration::from_mins(2)));
        assert_eq!(wait("1h"), Ok(Duration::from_hours(1)));
        assert_eq!(wait("1500ms"), Ok(Duration::from_millis(1500)));
        for bad in [
            "120",
            "0s",
            "2 m",
            "m",
            "-1s",
            "1.5m",
            "2d",
            "",
            "99999999999999999999s",
        ] {
            if bad.is_empty() {
                assert_eq!(wait(bad), Ok(Duration::from_mins(2)), "blank is unset");
            } else {
                assert!(wait(bad).is_err(), "{bad}");
            }
        }
        let interval = |v| config(&[("TRADE_MIN_INTERVAL", v)]).map(|c| c.trade.min_interval);
        assert_eq!(interval("0ms"), Ok(Duration::ZERO));
        assert_eq!(interval("250ms"), Ok(Duration::from_millis(250)));
        assert!(interval("250").is_err());
        let c = config(&[("PRICE_REFRESH_INTERVAL", "5m"), ("TRADE_CACHE_TTL", "45m")]).unwrap();
        assert_eq!(c.pricing.refresh_interval, Duration::from_mins(5));
        assert_eq!(c.trade.cache_ttl, Duration::from_mins(45));
    }

    #[test]
    fn old_duration_names_still_work_in_their_old_unit() {
        let c = config(&[
            ("PRICE_REFRESH_MINUTES", "5"),
            ("TRADE_MIN_INTERVAL_MS", "0"),
            ("TRADE_PAGE_WAIT_SECS", "30"),
            ("TRADE_CACHE_MINUTES", "45"),
        ])
        .unwrap();
        assert_eq!(c.pricing.refresh_interval, Duration::from_mins(5));
        assert_eq!(c.trade.min_interval, Duration::ZERO);
        assert_eq!(c.trade.page_wait, Duration::from_secs(30));
        assert_eq!(c.trade.cache_ttl, Duration::from_mins(45));
    }

    #[test]
    fn both_names_must_agree() {
        let same = config(&[("TRADE_PAGE_WAIT", "2m"), ("TRADE_PAGE_WAIT_SECS", "120")]);
        assert_eq!(same.unwrap().trade.page_wait, Duration::from_mins(2));
        let err = error(&[("TRADE_PAGE_WAIT", "2m"), ("TRADE_PAGE_WAIT_SECS", "60")]);
        assert!(
            err.contains("TRADE_PAGE_WAIT") && err.contains("different"),
            "{err}"
        );
        let err = error(&[("TRADE_CACHE_TTL", "soon"), ("TRADE_CACHE_MINUTES", "x")]);
        assert!(
            err.contains("TRADE_CACHE_TTL") && err.contains("TRADE_CACHE_MINUTES"),
            "{err}"
        );
    }

    #[test]
    fn rate_margin_takes_an_optional_percent_sign() {
        let margin = |v| config(&[("TRADE_RATE_MARGIN", v)]).map(|c| c.trade.rate_margin_percent);
        assert_eq!(margin("25"), Ok(25));
        assert_eq!(margin("10%"), Ok(10));
        assert_eq!(margin("0%"), Ok(0));
        for bad in ["%", "51%", "-1", "5 0", "half"] {
            assert!(margin(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_blank_k_service_is_not_cloud_run() {
        let c = config(&[("K_SERVICE", " ")]).unwrap();
        assert_eq!(c.bind_addr(), "127.0.0.1:8080");
        assert_eq!(c.server.trusted_proxy_hops, 0);
    }

    #[test]
    fn an_overlong_league_is_rejected_on_its_own() {
        let err = error(&[("POE_LEAGUE", &"x".repeat(65))]);
        assert!(err.contains("POE_LEAGUE"), "{err}");
        assert_eq!(err.matches(';').count(), 0, "{err}");
    }

    #[test]
    fn valid_trade_and_pricing_settings_are_read() {
        let c = config(&[
            ("PRICE_REFRESH_MINUTES", "5"),
            ("TRADE_MIN_INTERVAL_MS", "0"),
            ("TRADE_RATE_MARGIN", "25"),
            ("TRADE_QUEUE_SIZE", "5"),
            ("TRADE_PAGE_WAIT_SECS", "30"),
            ("TRADE_CACHE_MINUTES", "45"),
            ("TRADE_REFRESH_LIMIT", "20"),
            ("POE_LEAGUE", " Standard "),
        ])
        .unwrap();
        assert_eq!(c.pricing.refresh_interval, Duration::from_secs(300));
        assert_eq!(c.pricing.league.unwrap().to_string(), "Standard");
        let trade = c.trade;
        assert_eq!(trade.min_interval, Duration::ZERO);
        assert_eq!(trade.rate_margin_percent, 25);
        assert_eq!(trade.queue_size, 5);
        assert_eq!(trade.page_wait, Duration::from_secs(30));
        assert_eq!(trade.cache_ttl, Duration::from_mins(45));
        assert_eq!(trade.refresh_limit, 20);
    }

    #[test]
    fn every_invalid_setting_is_reported_at_once() {
        let err = config(&[
            ("PORT", "x"),
            ("COOKIE_SECURE", "maybe"),
            ("TRADE_QUEUE_SIZE", "0"),
            ("PUBLIC_URL", "queue.example.com"),
            ("POE_LEAGUE", &"x".repeat(65)),
        ])
        .unwrap_err();
        assert_eq!(err.problems().len(), 5, "{err}");
    }

    #[test]
    fn public_url_is_an_http_origin_without_trailing_slash() {
        assert_eq!(
            parse_public_url(" https://queue.example.com/ ").as_deref(),
            Some("https://queue.example.com")
        );
        assert_eq!(
            parse_public_url("http://armitage:8080").as_deref(),
            Some("http://armitage:8080")
        );
        for bad in [
            "",
            "queue.example.com",
            "ftp://x",
            "https://",
            "https:///x",
            "https://x?y",
        ] {
            assert_eq!(parse_public_url(bad), None, "{bad}");
        }
        assert!(error(&[("PUBLIC_URL", "ftp://x")]).contains("PUBLIC_URL"));
    }
}
