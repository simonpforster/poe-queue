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
}

impl AppConfig {
    pub fn from_env() -> Self {
        Self {
            database_url: std::env::var("DATABASE_URL")
                .unwrap_or_else(|_| "sqlite://data/poe-queue.db?mode=rwc".to_string()),
            host: std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".to_string()),
            port: std::env::var("PORT")
                .ok()
                .and_then(|p| p.parse().ok())
                .unwrap_or(8080),
            poe2scout_url: std::env::var("POE2SCOUT_URL")
                .unwrap_or_else(|_| "https://api.poe2scout.com".to_string()),
            poe_league: std::env::var("POE_LEAGUE")
                .ok()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty()),
            price_refresh_minutes: std::env::var("PRICE_REFRESH_MINUTES")
                .ok()
                .and_then(|m| m.parse().ok())
                .filter(|m| *m > 0)
                .unwrap_or(30),
            cookie_secure: std::env::var("COOKIE_SECURE")
                .map(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "false" | "0" | "no"))
                .unwrap_or(true),
            trusted_proxy_hops: std::env::var("TRUSTED_PROXY_HOPS")
                .ok()
                .and_then(|h| h.trim().parse().ok())
                .unwrap_or(0),
            public_url: std::env::var("PUBLIC_URL")
                .ok()
                .and_then(|u| parse_public_url(&u)),
        }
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
    use super::parse_public_url;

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
