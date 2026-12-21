#[derive(Debug, Clone)]
pub struct AppConfig {
    pub database_url: String,
    pub host: String,
    pub port: u16,
    pub poe2scout_url: String,
    /// `None` uses the current softcore league reported by PoE2 Scout.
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
}

impl AppConfig {
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Read settings through `var`, so tests needn't touch the environment.
    /// Invalid values fall back to their defaults with a warning, except
    /// `PORT`: a server listening on the wrong port is worse than none.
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
                .and_then(|m| m.parse().ok())
                .filter(|m| *m > 0)
                .unwrap_or(30),
            cookie_secure: set("COOKIE_SECURE")
                .map(|v| !matches!(v.to_ascii_lowercase().as_str(), "false" | "0" | "no"))
                .unwrap_or(true),
            trusted_proxy_hops: set("TRUSTED_PROXY_HOPS")
                .and_then(|h| h.parse().ok())
                .unwrap_or(usize::from(cloud_run)),
            public_url: set("PUBLIC_URL").and_then(|u| parse_public_url(&u)),
            trade_url: set("TRADE_URL")
                .unwrap_or_else(|| "https://www.pathofexile.com".to_string()),
            trade_contact: set("TRADE_CONTACT"),
        })
    }

    pub fn bind_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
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

    use super::{parse_public_url, AppConfig};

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
