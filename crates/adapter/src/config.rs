pub struct AppConfig {
    pub database_url: String,
    pub host: String,
    pub port: u16,
    pub poe2scout_url: String,
    /// `None` uses the current softcore league reported by PoE2 Scout.
    pub poe_league: Option<String>,
    pub price_refresh_minutes: u64,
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
        }
    }

    pub fn bind_addr(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}
