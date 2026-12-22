use std::time::Duration;

use poe_queue_application::usecase::DEFAULT_SWEEP_LIMIT;

use crate::outbound::trade::{
    DEFAULT_MIN_REQUEST_INTERVAL, DEFAULT_PAGE_WAIT, DEFAULT_QUEUE_SIZE,
    DEFAULT_RATE_MARGIN_PERCENT,
};

const DEFAULT_REFRESH_MINUTES: u64 = 30;
/// The most of a trade rate-limit window `TRADE_RATE_MARGIN` can keep free.
const MAX_RATE_MARGIN_PERCENT: u8 = 50;
/// How long a trade price is reused when none is configured. The site allows
/// about one search every 10 seconds, sustained.
const DEFAULT_TRADE_CACHE_MINUTES: u32 = 15;

#[derive(Debug, Clone)]
pub struct AppConfig {
    pub database_url: String,
    pub host: String,
    pub port: u16,
    pub poe2scout_url: String,
    /// `None` uses the current softcore league reported by `PoE2` Scout.
    pub poe_league: Option<String>,
    pub price_refresh_minutes: u64,
    /// Mark the session cookie `Secure`. Browsers then only send it over HTTPS
    /// (or to localhost), so turn it off to use plain HTTP on a LAN in development.
    pub cookie_secure: bool,
    /// Reverse proxies in front of the server that append the client address
    /// to `X-Forwarded-For`; 0 uses the TCP peer address. Used for rate limits.
    pub trusted_proxy_hops: usize,
    /// Address people use to reach the site, e.g. `https://queue.example.com`,
    /// used to build invite links. `None` uses the address in the browser.
    pub public_url: Option<String>,
    /// Official trade site, searched for 21/20 gem prices (ADR 0011).
    pub trade_url: String,
    /// Contact (e.g. an email address) added to the trade site User-Agent,
    /// as GGG asks of API clients. `None` sends the plain User-Agent.
    pub trade_contact: Option<String>,
    /// Shortest pause between two requests to the trade site, which locks out
    /// clients that go faster. Only lowered against a stand-in site.
    pub trade_min_interval: Duration,
    /// Percentage of each trade rate-limit window kept free, and never fewer
    /// than one request (ADR 0015).
    pub trade_rate_margin: u8,
    /// Most trade requests waiting at once; more are refused (ADR 0015).
    pub trade_queue_size: usize,
    /// How long a page waits for a trade request before it is told to try
    /// again (ADR 0015).
    pub trade_page_wait: Duration,
    /// Minutes a trade price is reused before it is searched again.
    pub trade_cache_minutes: u32,
    /// Most trade searches of one scheduled refresh; the longest unsearched
    /// go first and the rest wait for the next one.
    pub trade_refresh_limit: usize,
}

impl AppConfig {
    /// The directory the SQLite file lives in, for a `sqlite:` URL that names
    /// a file in one.
    #[must_use]
    pub fn database_dir(&self) -> Option<&std::path::Path> {
        let path = self.database_url.strip_prefix("sqlite:")?;
        let path = path.strip_prefix("//").unwrap_or(path);
        let path = path.split('?').next()?;
        if path.starts_with(':') {
            return None;
        }
        std::path::Path::new(path)
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
    }

    /// Reads settings from the environment.
    ///
    /// # Errors
    ///
    /// Returns the message for a setting that must not be guessed, see [`Self::from_lookup`].
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Read settings through `var`, so tests needn't touch the environment.
    /// Invalid values fall back to their defaults with a warning, except those
    /// that must not be guessed: the port, and the security settings
    /// `COOKIE_SECURE` and `TRUSTED_PROXY_HOPS`.
    ///
    /// # Errors
    ///
    /// Returns the message for an invalid port, `COOKIE_SECURE` or `TRUSTED_PROXY_HOPS`.
    pub fn from_lookup(var: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let set = |key: &str| {
            var(key)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        // Cloud Run sets K_SERVICE. Its front end proxies every request and
        // appends the client address to X-Forwarded-For, and the container
        // must listen on all interfaces.
        let cloud_run = set("K_SERVICE").is_some();
        let port = match set("PORT") {
            Some(p) => p
                .parse()
                .map_err(|_| format!("PORT must be a port number, got {p:?}"))?,
            None => 8080,
        };
        let cookie_secure = match set("COOKIE_SECURE") {
            Some(v) => parse_bool(&v).ok_or_else(|| {
                format!("COOKIE_SECURE must be true/false, yes/no, on/off or 1/0, got {v:?}")
            })?,
            None => true,
        };
        let trusted_proxy_hops = match set("TRUSTED_PROXY_HOPS") {
            Some(h) => h
                .parse()
                .map_err(|_| format!("TRUSTED_PROXY_HOPS must be a whole number, got {h:?}"))?,
            None => usize::from(cloud_run),
        };
        Ok(Self {
            database_url: set("DATABASE_URL")
                .unwrap_or_else(|| "sqlite://data/poe-queue.db?mode=rwc".to_string()),
            host: set("HOST")
                .unwrap_or_else(|| if cloud_run { "0.0.0.0" } else { "127.0.0.1" }.to_string()),
            port,
            poe2scout_url: set("POE2SCOUT_URL")
                .unwrap_or_else(|| "https://api.poe2scout.com".to_string()),
            poe_league: set("POE_LEAGUE"),
            price_refresh_minutes: set("PRICE_REFRESH_MINUTES")
                .and_then(|m| parse_refresh_minutes(&m))
                .unwrap_or(DEFAULT_REFRESH_MINUTES),
            cookie_secure,
            trusted_proxy_hops,
            public_url: set("PUBLIC_URL").and_then(|u| parse_public_url(&u)),
            trade_url: set("TRADE_URL")
                .unwrap_or_else(|| "https://www.pathofexile.com".to_string()),
            trade_contact: set("TRADE_CONTACT"),
            trade_min_interval: match set("TRADE_MIN_INTERVAL_MS") {
                Some(ms) => Duration::from_millis(ms.parse().map_err(|_| {
                    format!(
                        "TRADE_MIN_INTERVAL_MS must be a whole number of milliseconds, got {ms:?}"
                    )
                })?),
                None => DEFAULT_MIN_REQUEST_INTERVAL,
            },
            trade_rate_margin: match set("TRADE_RATE_MARGIN") {
                Some(p) => p
                    .parse()
                    .ok()
                    .filter(|p| *p <= MAX_RATE_MARGIN_PERCENT)
                    .ok_or_else(|| {
                        format!(
                            "TRADE_RATE_MARGIN must be a whole percentage up to {MAX_RATE_MARGIN_PERCENT}, got {p:?}"
                        )
                    })?,
                None => DEFAULT_RATE_MARGIN_PERCENT,
            },
            trade_queue_size: match set("TRADE_QUEUE_SIZE") {
                Some(n) => n
                    .parse()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| {
                        format!("TRADE_QUEUE_SIZE must be a whole number above 0, got {n:?}")
                    })?,
                None => DEFAULT_QUEUE_SIZE,
            },
            trade_page_wait: match set("TRADE_PAGE_WAIT_SECS") {
                Some(n) => Duration::from_secs(n.parse().ok().filter(|n| *n > 0).ok_or_else(
                    || format!("TRADE_PAGE_WAIT_SECS must be a whole number above 0, got {n:?}"),
                )?),
                None => DEFAULT_PAGE_WAIT,
            },
            trade_cache_minutes: match set("TRADE_CACHE_MINUTES") {
                Some(n) => n.parse().ok().filter(|n| *n > 0).ok_or_else(|| {
                    format!("TRADE_CACHE_MINUTES must be a whole number above 0, got {n:?}")
                })?,
                None => DEFAULT_TRADE_CACHE_MINUTES,
            },
            trade_refresh_limit: match set("TRADE_REFRESH_LIMIT") {
                Some(n) => n.parse().ok().filter(|n| *n > 0).ok_or_else(|| {
                    format!("TRADE_REFRESH_LIMIT must be a whole number above 0, got {n:?}")
                })?,
                None => DEFAULT_SWEEP_LIMIT,
            },
        })
    }

    #[must_use]
    pub fn bind_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// Limited to `u32` so converting to seconds can't overflow.
fn parse_refresh_minutes(raw: &str) -> Option<u64> {
    let minutes = raw.parse::<u32>().ok().filter(|m| *m > 0);
    if minutes.is_none() {
        tracing::warn!(
            value = raw,
            "PRICE_REFRESH_MINUTES must be a whole number above 0; using {DEFAULT_REFRESH_MINUTES}"
        );
    }
    minutes.map(u64::from)
}

/// An `http(s)://host[:port][/path]` origin without a trailing slash; anything
/// else is ignored with a warning, falling back to the browser's address.
pub fn parse_public_url(raw: &str) -> Option<String> {
    let url = raw.trim().trim_end_matches('/');
    if url.is_empty() {
        return None;
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    let valid = rest.is_some_and(|r| {
        !r.is_empty() && !r.starts_with('/') && !r.contains(['?', '#', ' ', '"', '<', '>'])
    });
    if !valid {
        tracing::warn!(
            value = raw,
            "PUBLIC_URL must look like https://example.com; ignoring it"
        );
        return None;
    }
    Some(url.to_string())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::Duration;

    use super::{AppConfig, parse_public_url};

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

    fn config(vars: &[(&str, &str)]) -> Result<AppConfig, String> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        AppConfig::from_lookup(|k| vars.get(k).cloned())
    }

    #[test]
    fn defaults_suit_a_local_run() {
        let c = config(&[]).unwrap();
        assert_eq!(c.bind_addr(), "127.0.0.1:8080");
        assert_eq!(c.trusted_proxy_hops, 0);
        assert!(c.cookie_secure);
    }

    #[test]
    fn port_comes_from_the_environment_and_must_be_valid() {
        assert_eq!(config(&[("PORT", "9000")]).unwrap().port, 9000);
        assert_eq!(
            config(&[("PORT", " ")]).unwrap().port,
            8080,
            "blank is unset"
        );
        assert!(config(&[("PORT", "http")]).unwrap_err().contains("PORT"));
        assert!(config(&[("PORT", "70000")]).is_err());
    }

    #[test]
    fn cloud_run_listens_everywhere_behind_one_proxy() {
        let c = config(&[("K_SERVICE", "poe-queue"), ("PORT", "8080")]).unwrap();
        assert_eq!(c.bind_addr(), "0.0.0.0:8080");
        assert_eq!(c.trusted_proxy_hops, 1);
        // Explicit settings still win.
        let c = config(&[
            ("K_SERVICE", "poe-queue"),
            ("HOST", "127.0.0.1"),
            ("TRUSTED_PROXY_HOPS", "2"),
        ])
        .unwrap();
        assert_eq!((c.host.as_str(), c.trusted_proxy_hops), ("127.0.0.1", 2));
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
            assert_eq!(c.cookie_secure, expected, "{value}");
        }
        let err = config(&[("COOKIE_SECURE", "flase")]).unwrap_err();
        assert!(err.contains("COOKIE_SECURE"), "{err}");
    }

    #[test]
    fn trusted_proxy_hops_must_be_a_number() {
        for bad in ["one", "-1"] {
            let err = config(&[("TRUSTED_PROXY_HOPS", bad)]).unwrap_err();
            assert!(err.contains("TRUSTED_PROXY_HOPS"), "{err}");
        }
    }

    #[test]
    fn invalid_refresh_minutes_use_the_default() {
        let minutes = |v| {
            config(&[("PRICE_REFRESH_MINUTES", v)])
                .unwrap()
                .price_refresh_minutes
        };
        assert_eq!(minutes("5"), 5);
        for bad in ["0", "-5", "soon", "18446744073709551615"] {
            assert_eq!(minutes(bad), 30, "{bad}");
        }
    }

    #[test]
    fn trade_interval_is_whole_milliseconds_with_a_default() {
        let interval = |v| config(&[("TRADE_MIN_INTERVAL_MS", v)]).map(|c| c.trade_min_interval);
        assert_eq!(interval("0"), Ok(Duration::ZERO));
        assert_eq!(interval("250"), Ok(Duration::from_millis(250)));
        for bad in ["fast", "-1", "1.5"] {
            assert!(interval(bad).is_err(), "{bad}");
        }
        assert_eq!(
            config(&[]).unwrap().trade_min_interval,
            Duration::from_millis(250)
        );
    }

    #[test]
    fn trade_rate_margin_is_a_percentage_with_a_default() {
        let margin = |v| config(&[("TRADE_RATE_MARGIN", v)]).map(|c| c.trade_rate_margin);
        assert_eq!(margin("0"), Ok(0));
        assert_eq!(margin("25"), Ok(25));
        for bad in ["-1", "51", "half", "2.5"] {
            assert!(margin(bad).is_err(), "{bad}");
        }
        assert_eq!(config(&[]).unwrap().trade_rate_margin, 10);
    }

    #[test]
    fn trade_queue_size_is_a_positive_number_with_a_default() {
        let size = |v| config(&[("TRADE_QUEUE_SIZE", v)]).map(|c| c.trade_queue_size);
        assert_eq!(size("5"), Ok(5));
        for bad in ["0", "-1", "many"] {
            assert!(size(bad).is_err(), "{bad}");
        }
        assert_eq!(config(&[]).unwrap().trade_queue_size, 200);
    }

    #[test]
    fn trade_page_wait_is_whole_seconds_with_a_default() {
        let wait = |v| config(&[("TRADE_PAGE_WAIT_SECS", v)]).map(|c| c.trade_page_wait);
        assert_eq!(wait("30"), Ok(Duration::from_secs(30)));
        for bad in ["0", "-1", "soon"] {
            assert!(wait(bad).is_err(), "{bad}");
        }
        assert_eq!(
            config(&[]).unwrap().trade_page_wait,
            Duration::from_secs(120)
        );
    }

    #[test]
    fn trade_refresh_settings_are_positive_numbers_with_defaults() {
        let cache = |v| config(&[("TRADE_CACHE_MINUTES", v)]).map(|c| c.trade_cache_minutes);
        let limit = |v| config(&[("TRADE_REFRESH_LIMIT", v)]).map(|c| c.trade_refresh_limit);
        assert_eq!(cache("45"), Ok(45));
        assert_eq!(limit("20"), Ok(20));
        for bad in ["0", "-1", "often"] {
            assert!(cache(bad).is_err() && limit(bad).is_err(), "{bad}");
        }
        let default = config(&[]).unwrap();
        assert_eq!(default.trade_cache_minutes, 15);
        assert_eq!(default.trade_refresh_limit, 100);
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
    }
}
