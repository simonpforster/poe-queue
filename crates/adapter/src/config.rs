use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use poe_queue_domain::league::League;

/// The most of a trade rate-limit window `TRADE_RATE_MARGIN` can keep free.
const MAX_RATE_MARGIN_PERCENT: u8 = 50;
/// The longest a duration setting can be: far past any useful value, and well
/// short of where a timer's deadline arithmetic overflows.
const MAX_DURATION: Duration = Duration::from_hours(24 * 365);
/// The most registrations per hour `REGISTER_LIMIT` can allow: far past any
/// real use; one address's hits stay a few MB.
const MAX_REGISTER_LIMIT: usize = 100_000;
/// The shortest `TRACKER_CLIENT_KEY_SECRET`: it keys an HMAC.
const MIN_SECRET_CHARS: usize = 16;

/// A setting read from the environment, for the reference in the README and
/// `.env.example`, which tests keep in step with this table.
#[derive(Debug, Clone, Copy)]
pub struct Setting {
    pub name: &'static str,
    /// The default, written as the value that would set it; `None` when the
    /// setting is optional with no default.
    pub default: Option<&'static str>,
}

/// Where the tracker is unless `TRACKER_URL` says otherwise (or `off`).
const DEFAULT_TRACKER_URL: &str = "http://armitage:8079";

const fn setting(name: &'static str, default: Option<&'static str>) -> Setting {
    Setting { name, default }
}

/// Every setting [`AppConfig::from_lookup`] reads, apart from the deprecated
/// old names of renamed ones.
pub const SETTINGS: &[Setting] = &[
    setting("DATABASE_PATH", Some("data/poe-queue.db")),
    setting("HOST", Some("127.0.0.1")),
    setting("PORT", Some("8080")),
    setting("COOKIE_SECURE", Some("true")),
    setting("TRUSTED_PROXY_HOPS", Some("0")),
    setting("REGISTER_LIMIT", Some("10")),
    setting("PUBLIC_URL", None),
    setting("POE_LEAGUE", None),
    setting("POE2SCOUT_URL", Some("https://api.poe2scout.com")),
    setting("PRICE_REFRESH_INTERVAL", Some("30m")),
    setting("TRADE_URL", Some("https://www.pathofexile.com")),
    setting("TRADE_CONTACT", None),
    setting("TRADE_MIN_INTERVAL", Some("250ms")),
    setting("TRADE_RATE_MARGIN", Some("10")),
    setting("TRADE_QUEUE_SIZE", Some("200")),
    setting("TRADE_PAGE_WAIT", Some("2m")),
    setting("TRADE_CACHE_TTL", Some("15m")),
    setting("TRADE_REFRESH_LIMIT", Some("100")),
    setting("TRACKER_URL", Some("http://armitage:8079")),
    setting("TRACKER_SYNC_INTERVAL", Some("5m")),
    setting("TRACKER_TOKEN", None),
    setting("TRACKER_CLIENT_KEY_SECRET", None),
];

/// Read outside [`AppConfig`]: `K_SERVICE` by the Cloud Run detection above
/// it (only to choose other defaults), `RUST_LOG` by the log filter.
pub const READ_ELSEWHERE: &[&str] = &["K_SERVICE", "RUST_LOG"];

/// Every setting, grouped by what it configures. The defaults live in the
/// `Default` impls; `from_lookup` only overrides what the environment sets.
#[derive(Debug, Clone, Default)]
pub struct AppConfig {
    pub server: Server,
    pub database: Database,
    pub session: Session,
    pub pricing: Pricing,
    pub trade: Trade,
    pub tracker: Tracker,
    pub limits: Limits,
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
pub struct Limits {
    /// Registration attempts allowed per client address in any hour (ADR 0009).
    pub register_per_hour: usize,
}

#[derive(Debug, Clone)]
pub struct Database {
    /// The SQLite file, created when missing.
    pub path: String,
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

/// poe-trade-tracker, which prices trade searches over time (ADR 0018).
#[derive(Clone, PartialEq, Eq)]
pub struct Tracker {
    /// Where it runs, e.g. `http://armitage:8079`. `None` leaves it off.
    pub url: Option<String>,
    /// How often open searches' prices are read from the tracker, and the
    /// links not yet registered with it are registered.
    pub sync_interval: Duration,
    /// The service token: lets poe-queue report its users' views and register
    /// searches without the per-address limits.
    pub token: Option<String>,
    /// The key the per-user client keys are derived with. Without it no
    /// views are reported.
    pub client_key_secret: Option<String>,
}

// The token and the secret stay out of logs and panics.
impl fmt::Debug for Tracker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let set = |o: &Option<String>| if o.is_some() { "set" } else { "unset" };
        f.debug_struct("Tracker")
            .field("url", &self.url)
            .field("sync_interval", &self.sync_interval)
            .field("token", &set(&self.token))
            .field("client_key_secret", &set(&self.client_key_secret))
            .finish()
    }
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

impl Default for Limits {
    fn default() -> Self {
        Self {
            register_per_hour: 10,
        }
    }
}

impl Default for Database {
    fn default() -> Self {
        Self {
            path: "data/poe-queue.db".into(),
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

impl Default for Tracker {
    fn default() -> Self {
        Self {
            url: None,
            sync_interval: minutes(5),
            token: None,
            client_key_secret: None,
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

    /// The directory the SQLite file lives in, when the path names one.
    #[must_use]
    pub fn database_dir(&self) -> Option<&std::path::Path> {
        std::path::Path::new(&self.database.path)
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
    }

    /// The settings in effect as `NAME=value` pairs for the start-up log.
    /// Nothing personal: the trade contact only shows whether it is set. URLs
    /// can't carry credentials, as reading them refuses those.
    #[must_use]
    pub fn summary(&self) -> String {
        let set = |o: &Option<String>| if o.is_some() { "set" } else { "unset" };
        let (server, pricing, trade, tracker) =
            (&self.server, &self.pricing, &self.trade, &self.tracker);
        let league = pricing.league.as_ref().map(ToString::to_string);
        [
            format!("HOST={}", server.host),
            format!("PORT={}", server.port),
            format!("TRUSTED_PROXY_HOPS={}", server.trusted_proxy_hops),
            format!(
                "PUBLIC_URL={}",
                server.public_url.as_deref().unwrap_or("unset")
            ),
            format!("REGISTER_LIMIT={}", self.limits.register_per_hour),
            format!("DATABASE_PATH={}", self.database.path),
            format!("COOKIE_SECURE={}", self.session.cookie_secure),
            format!("POE2SCOUT_URL={}", pricing.poe2scout_url),
            format!("POE_LEAGUE={}", league.as_deref().unwrap_or("unset")),
            format!("PRICE_REFRESH_INTERVAL={}", show(pricing.refresh_interval)),
            format!("TRADE_URL={}", trade.url),
            format!("TRADE_CONTACT={}", set(&trade.contact)),
            format!("TRADE_MIN_INTERVAL={}", show(trade.min_interval)),
            format!("TRADE_RATE_MARGIN={}%", trade.rate_margin_percent),
            format!("TRADE_QUEUE_SIZE={}", trade.queue_size),
            format!("TRADE_PAGE_WAIT={}", show(trade.page_wait)),
            format!("TRADE_CACHE_TTL={}", show(trade.cache_ttl)),
            format!("TRADE_REFRESH_LIMIT={}", trade.refresh_limit),
            format!("TRACKER_URL={}", tracker.url.as_deref().unwrap_or("off")),
            format!("TRACKER_SYNC_INTERVAL={}", show(tracker.sync_interval)),
            format!("TRACKER_TOKEN={}", set(&tracker.token)),
            format!(
                "TRACKER_CLIENT_KEY_SECRET={}",
                set(&tracker.client_key_secret)
            ),
        ]
        .join(" ")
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
            public_url: env.url("PUBLIC_URL"),
        };
        let limits = Limits {
            register_per_hour: env.number(
                "REGISTER_LIMIT",
                Limits::default().register_per_hour,
                "a whole number from 1 to 100000",
                |n| (1..=MAX_REGISTER_LIMIT).contains(n),
            ),
        };
        let database = Database {
            path: env.database_path(Database::default().path),
        };
        let session = Session {
            cookie_secure: env.boolean("COOKIE_SECURE", Session::default().cookie_secure),
        };
        let defaults = Pricing::default();
        let pricing = Pricing {
            poe2scout_url: env.url("POE2SCOUT_URL").unwrap_or(defaults.poe2scout_url),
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
            url: env.url("TRADE_URL").unwrap_or(defaults.url),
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
        let tracker = env.tracker();
        if env.problems.is_empty() {
            Ok(Self {
                server,
                database,
                session,
                pricing,
                trade,
                tracker,
                limits,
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
        format!("a whole number of {unit}{above}, at most 365 days")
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
        let d = match self {
            Self::Millis(_) => Duration::from_millis(n),
            Self::Seconds(_) => Duration::from_secs(n),
            Self::Minutes(_) => minutes(n),
        };
        (d <= MAX_DURATION).then_some(d)
    }
}

/// A whole number and a unit: `250ms`, `30s`, `2m` or `1h`.
fn parse_duration(raw: &str) -> Option<Duration> {
    let split = raw.find(|c: char| !c.is_ascii_digit())?;
    let (digits, unit) = raw.split_at(split);
    let n: u64 = digits.parse().ok()?;
    let duration = match unit {
        "ms" => Duration::from_millis(n),
        "s" => Duration::from_secs(n),
        "m" => Duration::from_secs(n.checked_mul(60)?),
        "h" => Duration::from_secs(n.checked_mul(3600)?),
        _ => return None,
    };
    (duration <= MAX_DURATION).then_some(duration)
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

    /// `got` is left out for values that must not be echoed.
    fn reject(&mut self, key: &str, expected: &str, got: Option<&str>) {
        self.problems.push(match got {
            Some(got) => format!("{key} must be {expected}, got {got:?}"),
            None => format!("{key} must be {expected}"),
        });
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
        self.reject(key, expected, Some(&raw));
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
            "a whole number and one lowercase unit (ms, s, m or h) like 250ms, 2m or 1h, at most 365 days"
        } else {
            "a whole number above 0 and one lowercase unit (ms, s, m or h) like 250ms, 2m or 1h, at most 365 days"
        };
        let parse_new = |raw: &str| parse_duration(raw).filter(|d| zero_ok || !d.is_zero());
        let new = self.text(key);
        let old = legacy.and_then(|l| self.text(l.key()).map(|raw| (l, raw)));
        let parsed_old = |old: &(Legacy, String)| old.0.parse(&old.1, zero_ok);
        match (new, old) {
            (None, None) => default,
            (Some(raw), None) => parse_new(&raw).unwrap_or_else(|| {
                self.reject(key, expected, Some(&raw));
                default
            }),
            (None, Some(old)) => {
                let (legacy, raw) = &old;
                tracing::warn!("{} is deprecated; use {key} instead", legacy.key());
                parsed_old(&old).unwrap_or_else(|| {
                    self.reject(legacy.key(), &legacy.expected(zero_ok), Some(raw));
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
                            self.reject(key, expected, Some(&raw));
                        }
                        if old_parsed.is_none() {
                            self.reject(legacy.key(), &legacy.expected(zero_ok), Some(old_raw));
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
            Some(&raw),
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
        self.reject(key, "true/false, yes/no, on/off or 1/0", Some(&raw));
        default
    }

    /// An `http` or `https` address, without credentials, query or fragment
    /// and with no trailing slash. A bad one is refused without echoing it.
    fn url(&mut self, key: &str) -> Option<String> {
        let raw = self.text(key)?;
        let parsed = parse_url(&raw);
        if parsed.is_none() {
            self.reject(
                key,
                "an http or https address like https://example.com, without credentials, query or fragment",
                None,
            );
        }
        parsed
    }

    /// `DATABASE_PATH`, or the deprecated `DATABASE_URL` naming the same file.
    fn database_path(&mut self, default: String) -> String {
        let path = self.text("DATABASE_PATH");
        let Some(url) = self.text("DATABASE_URL") else {
            return path.unwrap_or(default);
        };
        let Some(old) = path_of_sqlite_url(&url) else {
            self.reject(
                "DATABASE_URL",
                "a sqlite file URL like sqlite://data/poe-queue.db (deprecated: use DATABASE_PATH)",
                None,
            );
            return path.unwrap_or(default);
        };
        match path {
            None => {
                tracing::warn!("DATABASE_URL is deprecated; use DATABASE_PATH={old} instead");
                old
            }
            Some(new) if new == old => {
                tracing::warn!("DATABASE_URL is deprecated; use DATABASE_PATH only");
                new
            }
            Some(new) => {
                self.problems.push(
                    "DATABASE_PATH and DATABASE_URL are both set, to different files; set only DATABASE_PATH"
                        .into(),
                );
                new
            }
        }
    }

    /// `TRACKER_URL`: the owner's tracker unless set, `off` for none.
    fn tracker_url(&mut self) -> Option<String> {
        match self.text("TRACKER_URL") {
            None => parse_url(DEFAULT_TRACKER_URL),
            Some(v) if v.eq_ignore_ascii_case("off") => None,
            Some(_) => self.url("TRACKER_URL"),
        }
    }

    fn tracker(&mut self) -> Tracker {
        let defaults = Tracker::default();
        let tracker = Tracker {
            url: self.tracker_url(),
            sync_interval: self.duration(
                "TRACKER_SYNC_INTERVAL",
                None,
                defaults.sync_interval,
                false,
            ),
            token: self.secret(
                "TRACKER_TOKEN",
                "made of letters, digits and - . _ ~ + / =",
                |t| {
                    t.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))
                },
            ),
            client_key_secret: self.secret(
                "TRACKER_CLIENT_KEY_SECRET",
                "at least 16 characters",
                |t| t.chars().count() >= MIN_SECRET_CHARS,
            ),
        };
        if tracker.url.is_none() && (tracker.token.is_some() || tracker.client_key_secret.is_some())
        {
            tracing::warn!(
                "TRACKER_TOKEN or TRACKER_CLIENT_KEY_SECRET is set while TRACKER_URL is off, so they are unused"
            );
        } else if tracker.token.is_some() != tracker.client_key_secret.is_some() {
            tracing::warn!(
                "TRACKER_TOKEN and TRACKER_CLIENT_KEY_SECRET go together; with only one, no views are reported"
            );
        }
        tracker
    }

    /// A value `valid` accepts. A bad one is refused without echoing it.
    fn secret(
        &mut self,
        key: &str,
        expected: &str,
        valid: impl Fn(&str) -> bool,
    ) -> Option<String> {
        let raw = self.text(key)?;
        if valid(&raw) {
            Some(raw)
        } else {
            self.reject(key, expected, None);
            None
        }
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
            self.reject(key, expected, Some(&raw));
        }
        parsed
    }
}

/// A duration in the largest whole unit, as it can be written in a setting.
fn show(d: Duration) -> String {
    let ms = d.as_millis();
    if ms == 0 || !ms.is_multiple_of(1000) {
        return format!("{ms}ms");
    }
    let secs = d.as_secs();
    match (secs % 60, secs % 3600) {
        (s, _) if s != 0 => format!("{secs}s"),
        (_, m) if m != 0 => format!("{}m", secs / 60),
        _ => format!("{}h", secs / 3600),
    }
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// An `http(s)` address, as the setting's value without a trailing slash.
fn parse_url(raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(raw).ok()?;
    let rest = raw.split_once("://")?.1;
    let ok = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|h| !h.is_empty())
        && !rest.starts_with('/')
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    ok.then(|| url.as_str().trim_end_matches('/').to_string())
}

/// The file of a `sqlite:` URL, without its query: `sqlite://data/a.db?mode=rwc`
/// and `sqlite:data/a.db` both name `data/a.db`, `sqlite::memory:` none.
fn path_of_sqlite_url(url: &str) -> Option<String> {
    let path = url.strip_prefix("sqlite:")?;
    let path = path.strip_prefix("//").unwrap_or(path);
    let path = path.split('?').next()?;
    (!path.is_empty() && !path.starts_with(':')).then(|| path.to_string())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Duration;

    use super::{AppConfig, ConfigError, READ_ELSEWHERE, SETTINGS, parse_url, path_of_sqlite_url};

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
    fn the_tracker_is_the_owners_unless_given_another_address_or_off() {
        let c = config(&[]).unwrap();
        assert_eq!(c.tracker.url.as_deref(), Some("http://armitage:8079"));
        for off in ["off", " OFF "] {
            let c = config(&[("TRACKER_URL", off)]).unwrap();
            assert_eq!(c.tracker.url, None);
            assert!(c.summary().contains("TRACKER_URL=off"));
        }
        let c = config(&[("TRACKER_URL", " http://armitage:8079/ ")]).unwrap();
        assert_eq!(c.tracker.url.as_deref(), Some("http://armitage:8079"));
        assert!(error(&[("TRACKER_URL", "ftp://armitage")]).contains("TRACKER_URL"));
        assert!(error(&[("TRACKER_URL", "http://user:pw@armitage")]).contains("TRACKER_URL"));
    }

    #[test]
    fn the_tracker_secrets_are_checked_but_never_echoed() {
        let c = config(&[
            ("TRACKER_TOKEN", "tok_0123456789"),
            ("TRACKER_CLIENT_KEY_SECRET", "0123456789abcdef"),
        ])
        .unwrap();
        assert_eq!(c.tracker.token.as_deref(), Some("tok_0123456789"));
        assert_eq!(
            c.tracker.client_key_secret.as_deref(),
            Some("0123456789abcdef")
        );
        for (name, bad) in [
            ("TRACKER_TOKEN", "has space"),
            ("TRACKER_TOKEN", "quote\"d"),
            ("TRACKER_TOKEN", "tab\there"),
            ("TRACKER_CLIENT_KEY_SECRET", "short"),
        ] {
            let err = error(&[(name, bad)]);
            assert!(err.contains(name), "{err}");
            assert!(!err.contains(bad), "{name} was echoed: {err}");
        }
    }

    #[test]
    fn the_tracker_secrets_stay_out_of_the_summary_and_debug_output() {
        let c = config(&[
            ("TRACKER_URL", "http://armitage:8079"),
            ("TRACKER_TOKEN", "tok_0123456789"),
            ("TRACKER_CLIENT_KEY_SECRET", "0123456789abcdef"),
        ])
        .unwrap();
        for shown in [c.summary(), format!("{c:?}")] {
            assert!(!shown.contains("tok_0123456789"), "{shown}");
            assert!(!shown.contains("0123456789abcdef"), "{shown}");
        }
        assert!(c.summary().contains("TRACKER_URL=http://armitage:8079"));
        assert!(c.summary().contains("TRACKER_TOKEN=set"));
    }

    #[test]
    fn the_database_directory_comes_from_the_path() {
        let dir = |path| {
            let c = config(&[("DATABASE_PATH", path)]).unwrap();
            c.database_dir().map(|d| d.to_str().unwrap().to_string())
        };
        assert_eq!(dir("data/app.db").as_deref(), Some("data"));
        assert_eq!(dir("/var/lib/poe/app.db").as_deref(), Some("/var/lib/poe"));
        assert_eq!(dir("app.db"), None);
    }

    #[test]
    fn database_url_is_the_deprecated_name_of_database_path() {
        let path = |vars: &[(&str, &str)]| config(vars).map(|c| c.database.path);
        assert_eq!(
            path(&[("DATABASE_URL", "sqlite://data/old.db?mode=rwc")]),
            Ok("data/old.db".into())
        );
        assert_eq!(
            path(&[("DATABASE_URL", "sqlite:///app/data/a.db?mode=rwc")]),
            Ok("/app/data/a.db".into())
        );
        let same = [
            ("DATABASE_PATH", "data/a.db"),
            ("DATABASE_URL", "sqlite://data/a.db"),
        ];
        assert_eq!(path(&same), Ok("data/a.db".into()));
        let err = error(&[
            ("DATABASE_PATH", "data/a.db"),
            ("DATABASE_URL", "sqlite://data/b.db"),
        ]);
        assert!(
            err.contains("DATABASE_PATH") && err.contains("different"),
            "{err}"
        );
        let err = error(&[("DATABASE_URL", "sqlite::memory:")]);
        assert!(err.contains("DATABASE_URL"), "{err}");
        assert_eq!(path_of_sqlite_url("postgres://h/db"), None);
    }

    #[test]
    fn defaults_suit_a_local_run() {
        let c = config(&[]).unwrap();
        assert_eq!(c.bind_addr(), "127.0.0.1:8080");
        assert_eq!(c.server.trusted_proxy_hops, 0);
        assert!(c.session.cookie_secure);
        assert_eq!(c.database.path, "data/poe-queue.db");
        assert_eq!(c.pricing.refresh_interval, Duration::from_mins(30));
        let trade = &c.trade;
        assert_eq!(trade.min_interval, Duration::from_millis(250));
        assert_eq!(trade.rate_margin_percent, 10);
        assert_eq!(trade.queue_size, 200);
        assert_eq!(trade.page_wait, Duration::from_secs(120));
        assert_eq!(trade.cache_ttl, Duration::from_mins(15));
        assert_eq!(trade.refresh_limit, 100);
        assert_eq!(c.limits.register_per_hour, 10);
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
            ("REGISTER_LIMIT", "0"),
            ("REGISTER_LIMIT", "-1"),
            ("REGISTER_LIMIT", "100001"),
            ("REGISTER_LIMIT", "many"),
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
    fn durations_are_one_number_and_one_lowercase_unit_up_to_a_year() {
        let interval = |v| config(&[("PRICE_REFRESH_INTERVAL", v)]);
        for bad in [
            "1h30m",
            "5M",
            "10 s",
            "9999999999999999999s",
            "366d",
            "8761h",
            "525601m",
            "31536001s",
            "99999999999999ms",
        ] {
            let err = interval(bad).unwrap_err().to_string();
            assert!(err.contains("PRICE_REFRESH_INTERVAL"), "{bad}: {err}");
            assert!(err.contains("one lowercase unit"), "{err}");
        }
        assert_eq!(
            interval("8760h").unwrap().pricing.refresh_interval,
            Duration::from_hours(8760)
        );
        let err = error(&[("PRICE_REFRESH_MINUTES", "99999999")]);
        assert!(err.contains("PRICE_REFRESH_MINUTES"), "{err}");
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

    /// The deprecated names, listed by hand so that a new one must be added.
    const LEGACY_NAMES: [&str; 5] = [
        "DATABASE_URL",
        "PRICE_REFRESH_MINUTES",
        "TRADE_MIN_INTERVAL_MS",
        "TRADE_PAGE_WAIT_SECS",
        "TRADE_CACHE_MINUTES",
    ];

    #[test]
    fn the_settings_table_matches_what_is_read_and_its_defaults() {
        use std::cell::RefCell;
        let asked = RefCell::new(std::collections::BTreeSet::new());
        let vars: HashMap<&str, &str> = SETTINGS
            .iter()
            .filter_map(|s| s.default.map(|d| (s.name, d)))
            .collect();
        let config = AppConfig::from_lookup(|k| {
            asked.borrow_mut().insert(k.to_string());
            vars.get(k).map(ToString::to_string)
        })
        .unwrap();
        // The test configuration leaves the tracker off, so tests don't call it.
        let expected = AppConfig::default()
            .summary()
            .replace("TRACKER_URL=off", "TRACKER_URL=http://armitage:8079");
        assert_eq!(config.summary(), expected);
        let asked = asked.into_inner();
        for name in &asked {
            let known = SETTINGS.iter().any(|s| s.name == name)
                || READ_ELSEWHERE.contains(&name.as_str())
                || LEGACY_NAMES.contains(&name.as_str());
            assert!(known, "{name} is read but not in SETTINGS");
        }
        for setting in SETTINGS {
            assert!(
                asked.contains(setting.name),
                "{} is never read",
                setting.name
            );
        }
        for name in LEGACY_NAMES {
            assert!(asked.contains(name), "{name} is never read");
        }
    }

    /// `NAME` and `value` of an `.env.example` line like `NAME=value` or `# NAME=value`.
    fn env_example_assignments(text: &str) -> Vec<(&str, &str)> {
        text.lines()
            .filter_map(|line| {
                let line = line.strip_prefix("# ").unwrap_or(line);
                let (name, value) = line.split_once('=')?;
                let name_ok = !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
                name_ok.then_some((name, value))
            })
            .collect()
    }

    fn is_documented(name: &str) -> bool {
        SETTINGS.iter().any(|s| s.name == name) || READ_ELSEWHERE.contains(&name)
    }

    #[test]
    fn the_readme_lists_exactly_the_settings() {
        let readme = include_str!("../../../README.md");
        let rows: Vec<Vec<&str>> = readme
            .lines()
            .filter(|l| l.starts_with("| `"))
            .map(|l| l.split('|').map(str::trim).collect())
            .collect();
        for row in &rows {
            let name = row[1].trim_matches('`');
            assert!(
                is_documented(name),
                "README documents {name}, which isn't in SETTINGS"
            );
        }
        for setting in SETTINGS {
            let row = rows
                .iter()
                .find(|r| r[1] == format!("`{}`", setting.name))
                .unwrap_or_else(|| panic!("README has no row for {}", setting.name));
            match setting.default {
                Some(default) => assert!(
                    row[2].starts_with(&format!("`{default}`")),
                    "README default for {} isn't `{default}`: {}",
                    setting.name,
                    row[2]
                ),
                None => assert!(!row[2].starts_with('`'), "{} has no default", setting.name),
            }
        }
        for name in READ_ELSEWHERE {
            assert!(
                readme.contains(&format!("`{name}`")),
                "README doesn't mention {name}"
            );
        }
    }

    #[test]
    fn the_env_example_lists_exactly_the_settings_with_their_defaults() {
        let text = include_str!("../../../.env.example");
        let assignments = env_example_assignments(text);
        for (name, value) in &assignments {
            assert!(
                is_documented(name),
                ".env.example has {name}, which isn't in SETTINGS"
            );
            if let Some(default) = SETTINGS
                .iter()
                .find(|s| s.name == *name)
                .and_then(|s| s.default)
            {
                assert_eq!(*value, default, "{name} in .env.example isn't its default");
            }
        }
        for setting in SETTINGS {
            assert!(
                assignments.iter().any(|(name, _)| *name == setting.name),
                ".env.example has no {}= line",
                setting.name
            );
        }
        for name in READ_ELSEWHERE {
            assert!(text.contains(name), ".env.example doesn't mention {name}");
        }
    }

    #[test]
    fn the_summary_leaves_out_the_contact_and_reads_back_as_settings() {
        let c = config(&[("TRADE_CONTACT", "someone@example.com")]).unwrap();
        let summary = c.summary();
        assert!(summary.contains("TRADE_CONTACT=set"), "{summary}");
        assert!(!summary.contains("someone@example.com"), "{summary}");
        let c = config(&[
            ("PRICE_REFRESH_INTERVAL", "90m"),
            ("TRADE_MIN_INTERVAL", "0ms"),
            ("TRADE_PAGE_WAIT", "90s"),
            ("TRADE_CACHE_TTL", "3h"),
            ("REGISTER_LIMIT", "250"),
        ])
        .unwrap();
        let summary = c.summary();
        for expected in [
            "PRICE_REFRESH_INTERVAL=90m",
            "TRADE_MIN_INTERVAL=0ms",
            "TRADE_PAGE_WAIT=90s",
            "TRADE_CACHE_TTL=3h",
            "REGISTER_LIMIT=250",
        ] {
            assert!(summary.contains(expected), "{expected} in {summary}");
        }
    }

    #[test]
    fn urls_are_http_addresses_without_credentials_query_or_fragment() {
        for key in ["PUBLIC_URL", "POE2SCOUT_URL", "TRADE_URL"] {
            let get = |value| {
                config(&[(key, value)]).map(|c| match key {
                    "PUBLIC_URL" => c.server.public_url.unwrap(),
                    "POE2SCOUT_URL" => c.pricing.poe2scout_url,
                    _ => c.trade.url,
                })
            };
            assert_eq!(
                get(" https://example.com/ "),
                Ok("https://example.com".into())
            );
            assert_eq!(
                get("http://armitage:8080"),
                Ok("http://armitage:8080".into())
            );
            assert_eq!(
                get("https://example.com/base/"),
                Ok("https://example.com/base".into())
            );
            for bad in [
                "https://user:pw@example.com",
                "https://user@example.com",
                "https://example.com?token=x",
                "https://example.com/?token=x",
                "https://example.com/#frag",
                "ftp://example.com",
                "file:///etc/passwd",
                "example.com",
                "https://",
                "https:///x",
            ] {
                let err = get(bad).unwrap_err().to_string();
                assert!(err.contains(key), "{bad}: {err}");
                for leaked in ["pw", "token=", "#frag", "passwd", "user@"] {
                    assert!(!err.contains(leaked), "{bad}: {err}");
                }
            }
        }
    }

    #[test]
    fn parse_url_keeps_a_path() {
        assert_eq!(
            parse_url("https://x.test/a/b").as_deref(),
            Some("https://x.test/a/b")
        );
    }

    #[test]
    fn the_duration_cap_is_exactly_365_days() {
        let year_ms = 365 * 24 * 3600 * 1000_u64;
        let ok = |name: &str, value: String| config(&[(name, &value)]).is_ok();
        assert!(ok("TRADE_CACHE_TTL", format!("{year_ms}ms")));
        assert!(!ok("TRADE_CACHE_TTL", format!("{}ms", year_ms + 1)));
        assert!(ok("TRADE_CACHE_TTL", "8760h".into()));
        assert!(!ok("TRADE_CACHE_TTL", "8761h".into()));
        assert!(ok("TRADE_MIN_INTERVAL_MS", year_ms.to_string()));
        assert!(!ok("TRADE_MIN_INTERVAL_MS", (year_ms + 1).to_string()));
        assert!(ok("TRADE_PAGE_WAIT_SECS", (year_ms / 1000).to_string()));
        assert!(!ok(
            "TRADE_PAGE_WAIT_SECS",
            (year_ms / 1000 + 1).to_string()
        ));
        assert!(ok("PRICE_REFRESH_MINUTES", "525600".into()));
        assert!(!ok("PRICE_REFRESH_MINUTES", "525601".into()));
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
            ("REGISTER_LIMIT", "1000"),
            ("POE_LEAGUE", " Standard "),
        ])
        .unwrap();
        assert_eq!(c.limits.register_per_hour, 1000);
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
            ("REGISTER_LIMIT", "0"),
        ])
        .unwrap_err();
        assert_eq!(err.problems().len(), 6, "{err}");
    }
}
