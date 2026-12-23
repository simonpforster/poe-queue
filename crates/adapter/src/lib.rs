//! Infrastructure for poe-queue: HTTP and WebSocket handlers, SQLite
//! repositories and external API clients, plus the composition root that
//! wires them to the use cases. `main.rs` runs it; the integration tests
//! build the same app.

pub mod config;
pub mod inbound;
pub mod outbound;
pub mod password;
pub mod state;
pub mod url;

use std::sync::Arc;

use axum::Router;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use tower_sessions::cookie::time::Duration;
use tower_sessions::{Expiry, SessionManagerLayer};
use tower_sessions_sqlx_store::SqliteStore;

use poe_queue_application::port::inbound::trade_link::LinkPrices;
use poe_queue_application::port::outbound::tracker::TrackerError;
use poe_queue_application::usecase::auth::AuthUseCase;
use poe_queue_application::usecase::crafting::gem::GemCraftUseCase;
use poe_queue_application::usecase::entry_icon::EntryIconUseCase;
use poe_queue_application::usecase::group::GroupUseCase;
use poe_queue_application::usecase::item::ItemUseCase;
use poe_queue_application::usecase::league::LeagueUseCase;
use poe_queue_application::usecase::price_history::PriceHistoryUseCase;
use poe_queue_application::usecase::queue::QueueUseCase;
use poe_queue_application::usecase::tracked_link::TrackedLinkPrices;
use poe_queue_application::usecase::trade_link::{RefreshPolicy, TradeLinkPriceUseCase};

use crate::config::AppConfig;
use crate::inbound::http::middleware::security_headers;
use crate::inbound::http::rate_limit::AuthLimits;
use crate::inbound::http::router::build_router;
use crate::outbound::persistence::audit_repo::SqliteAuditRepository;
use crate::outbound::persistence::gem_price_repo::SqliteGemPriceRepository;
use crate::outbound::persistence::group_repo::SqliteGroupRepository;
use crate::outbound::persistence::item_repo::SqliteItemRepository;
use crate::outbound::persistence::league_repo::SqliteLeagueRepository;
use crate::outbound::persistence::price_history_repo::SqlitePriceHistoryRepository;
use crate::outbound::persistence::queue_repo::SqliteQueueRepository;
use crate::outbound::persistence::tracked_search_repo::SqliteTrackedSearchRepository;
use crate::outbound::persistence::trade_link_price_repo::SqliteTradeLinkPriceRepository;
use crate::outbound::persistence::user_repo::SqliteUserRepository;
use crate::outbound::pricing::poe2scout::Poe2ScoutClient;
use crate::outbound::realtime::GroupBroadcaster;
use crate::outbound::tracker::HttpPriceTracker;
use crate::outbound::trade::{PoeTradeClient, QueuedTradeSearch};
use crate::password::Argon2PasswordHasher;
use crate::state::AppState;
use poe_queue_application::port::outbound::pricing::PricingError;
use poe_queue_application::port::outbound::trade::TradeError;

/// Open the SQLite database (creating it if missing) and run migrations.
///
/// # Errors
///
/// Returns the database error when the connection fails or a migration fails.
pub async fn connect_database(
    path: impl AsRef<std::path::Path>,
) -> Result<SqlitePool, sqlx::Error> {
    let connect_options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(connect_options)
        .await?;

    sqlx::migrate!("../../migrations").run(&pool).await?;
    Ok(pool)
}

/// The wired application: the router to serve, and what background jobs need.
pub struct App {
    pub router: Router,
    pub items: Arc<ItemUseCase>,
    pub crafting: Arc<GemCraftUseCase>,
    /// Prices trade links: from the tracker when `TRACKER_URL` is set,
    /// else (and for what it can't take) from the trade site.
    pub trade_links: Arc<dyn LinkPrices>,
    /// The trade site's own sweep of open links, run by the price job.
    pub trade_site: Arc<TradeLinkPriceUseCase>,
    pub icons: Arc<EntryIconUseCase>,
    pub limits: Arc<AuthLimits>,
    pub sessions: SqliteStore,
    /// Send `true` when shutting down, to close live sockets.
    pub shutdown: tokio::sync::watch::Sender<bool>,
}

/// Why [`build_app`] failed.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    #[error("database: {0}")]
    Database(#[from] sqlx::Error),
    #[error("PoE2 Scout client: {0}")]
    Pricing(#[from] PricingError),
    #[error("trade site client: {0}")]
    Trade(#[from] TradeError),
    #[error("price tracker client: {0}")]
    Tracker(#[from] TrackerError),
}

struct Outbound {
    user_repo: Arc<SqliteUserRepository>,
    group_repo: Arc<SqliteGroupRepository>,
    audit_repo: Arc<SqliteAuditRepository>,
    item_repo: Arc<SqliteItemRepository>,
    league_repo: Arc<SqliteLeagueRepository>,
    queue_repo: Arc<SqliteQueueRepository>,
    pricing: Arc<Poe2ScoutClient>,
    trade: Arc<QueuedTradeSearch>,
}

impl Outbound {
    fn new(config: &AppConfig, pool: &SqlitePool) -> Result<Self, BuildError> {
        Ok(Self {
            user_repo: Arc::new(SqliteUserRepository::new(pool.clone())),
            group_repo: Arc::new(SqliteGroupRepository::new(pool.clone())),
            audit_repo: Arc::new(SqliteAuditRepository::new(pool.clone())),
            item_repo: Arc::new(SqliteItemRepository::new(pool.clone())),
            league_repo: Arc::new(SqliteLeagueRepository::new(pool.clone())),
            queue_repo: Arc::new(SqliteQueueRepository::new(pool.clone())),
            pricing: Arc::new(Poe2ScoutClient::new(&config.pricing.poe2scout_url)?),
            trade: Arc::new(QueuedTradeSearch::new(
                PoeTradeClient::new(
                    &config.trade.url,
                    config.trade.contact.as_deref(),
                    config.trade.min_interval,
                    config.trade.rate_margin_percent,
                )?,
                config.trade.queue_size,
                config.trade.page_wait,
            )),
        })
    }
}

async fn session_layer(
    config: &AppConfig,
    store: &SqliteStore,
) -> Result<SessionManagerLayer<SqliteStore>, sqlx::Error> {
    store.migrate().await?;
    if !config.session.cookie_secure {
        tracing::warn!("COOKIE_SECURE=false: session cookies will be sent over plain HTTP");
    }
    Ok(SessionManagerLayer::new(store.clone())
        .with_expiry(Expiry::OnInactivity(Duration::days(7)))
        .with_same_site(tower_sessions::cookie::SameSite::Lax)
        .with_secure(config.session.cookie_secure))
}

/// Prices count as stale once a scheduled refresh has been missed.
fn stale_after(config: &AppConfig) -> poe_queue_domain::time::Duration {
    domain_duration(config.pricing.refresh_interval.saturating_mul(2))
}

fn domain_duration(d: std::time::Duration) -> poe_queue_domain::time::Duration {
    poe_queue_domain::time::Duration::try_from(d).unwrap_or(poe_queue_domain::time::Duration::MAX)
}

fn router(
    state: AppState,
    session_layer: SessionManagerLayer<SqliteStore>,
    cookie_secure: bool,
) -> Router {
    // Outermost, as the session layer can answer with an error itself.
    build_router(state)
        .layer(session_layer)
        .layer(axum::middleware::from_fn_with_state(
            cookie_secure,
            security_headers,
        ))
}

/// Before serving: know the leagues, and give groups and prices from before
/// leagues one.
async fn prepare_leagues(items: &ItemUseCase) {
    if let Err(e) = items.prepare_leagues().await {
        tracing::warn!(error = %e, "could not prepare leagues");
    }
}

fn refresh_policy(config: &AppConfig) -> RefreshPolicy {
    RefreshPolicy {
        cache_for: domain_duration(config.trade.cache_ttl),
        sweep_limit: config.trade.refresh_limit,
    }
}

/// The price history store and the charts read from it (ADR 0016).
fn price_history(
    out: &Outbound,
    pool: &SqlitePool,
) -> (Arc<SqlitePriceHistoryRepository>, Arc<PriceHistoryUseCase>) {
    let repo = Arc::new(SqlitePriceHistoryRepository::new(pool.clone()));
    let use_case = Arc::new(PriceHistoryUseCase::new(
        out.group_repo.clone(),
        out.queue_repo.clone(),
        out.item_repo.clone(),
        repo.clone(),
    ));
    (repo, use_case)
}

type LinkPriceParts = (
    Arc<SqliteTradeLinkPriceRepository>,
    Arc<SqlitePriceHistoryRepository>,
);

/// The trade site's link prices, and what the boards use: the tracker's laid
/// over them when `TRACKER_URL` is set (ADR 0018), else the same.
fn trade_links(
    config: &AppConfig,
    pool: &SqlitePool,
    out: &Outbound,
    events: &Arc<GroupBroadcaster>,
    (prices, history): LinkPriceParts,
) -> Result<(Arc<TradeLinkPriceUseCase>, Arc<dyn LinkPrices>), BuildError> {
    let site = Arc::new(TradeLinkPriceUseCase::new(
        out.item_repo.clone(),
        prices,
        history,
        out.trade.clone(),
        out.queue_repo.clone(),
        events.clone(),
        refresh_policy(config),
    ));
    let Some(url) = &config.tracker.url else {
        return Ok((site.clone(), site));
    };
    let tracked = Arc::new(TrackedLinkPrices::new(
        Arc::new(HttpPriceTracker::new(url, config.tracker.token.as_deref())?),
        Arc::new(SqliteTrackedSearchRepository::new(pool.clone())),
        out.queue_repo.clone(),
        events.clone(),
        site.clone(),
        config.trade.refresh_limit,
        domain_duration(config.tracker.sync_interval) * 3,
    ));
    Ok((site, tracked))
}

/// Composition root: wire every port to its adapter and build the router.
///
/// # Errors
///
/// Returns [`BuildError`] when the session store can't be prepared or an
/// outbound HTTP client can't be built.
pub async fn build_app(config: &AppConfig, pool: SqlitePool) -> Result<App, BuildError> {
    let session_store = SqliteStore::new(pool.clone());
    let session_layer = session_layer(config, &session_store).await?;

    let out = Outbound::new(config, &pool)?;
    let (history_repo, price_history_use_case) = price_history(&out, &pool);
    let password_hasher = Arc::new(Argon2PasswordHasher::new());
    let events = Arc::new(GroupBroadcaster::new());
    let link_price_repo = Arc::new(SqliteTradeLinkPriceRepository::new(pool.clone()));
    let prices = (link_price_repo.clone(), history_repo.clone());
    let (trade_site, trade_links) = trade_links(config, &pool, &out, &events, prices)?;

    // Wire use cases
    let auth_use_case = Arc::new(AuthUseCase::new(out.user_repo.clone(), password_hasher));
    let league_use_case = Arc::new(LeagueUseCase::new(
        out.league_repo.clone(),
        config.pricing.league.clone(),
    ));
    let group_use_case = Arc::new(GroupUseCase::new(
        out.group_repo.clone(),
        out.user_repo.clone(),
        out.audit_repo.clone(),
        events.clone(),
        league_use_case.clone(),
    ));
    let stale_after = stale_after(config);
    let item_use_case = Arc::new(ItemUseCase::new(
        out.item_repo.clone(),
        out.league_repo,
        league_use_case.clone(),
        out.pricing,
        events.clone(),
        stale_after,
    ));
    let gem_price_repo = Arc::new(SqliteGemPriceRepository::new(pool.clone()));
    let icon_use_case = Arc::new(EntryIconUseCase::new(
        out.queue_repo.clone(),
        out.item_repo.clone(),
        gem_price_repo.clone(),
        link_price_repo.clone(),
        events.clone(),
    ));
    let crafting_use_case = Arc::new(GemCraftUseCase::new(
        out.item_repo.clone(),
        gem_price_repo,
        out.trade.clone(),
        out.queue_repo.clone(),
        events.clone(),
        domain_duration(config.trade.cache_ttl),
        config.trade.refresh_limit,
    ));
    let queue_use_case = Arc::new(
        QueueUseCase::new(
            out.group_repo,
            out.queue_repo,
            out.item_repo,
            out.user_repo,
            out.audit_repo,
            events.clone(),
            stale_after,
        )
        .with_gem_craft(crafting_use_case.clone())
        .with_trade_links(trade_links.clone())
        .with_icons(icon_use_case.clone()),
    );

    prepare_leagues(&item_use_case).await;

    let limits = Arc::new(AuthLimits::new(config.limits.register_per_hour));

    let (shutdown, shutdown_rx) = tokio::sync::watch::channel(false);

    // Build state
    let app_state = AppState {
        auth: auth_use_case,
        groups: group_use_case,
        items: item_use_case.clone(),
        crafting: crafting_use_case.clone(),
        trade_links: trade_links.clone(),
        leagues: league_use_case,
        queue: queue_use_case,
        price_history: price_history_use_case,
        events,
        limits: limits.clone(),
        shutdown: shutdown_rx,
        trusted_proxy_hops: config.server.trusted_proxy_hops,
        invite_base: config.server.public_url.clone().unwrap_or_default(),
    };

    Ok(App {
        router: router(app_state, session_layer, config.session.cookie_secure),
        items: item_use_case,
        crafting: crafting_use_case,
        trade_links,
        trade_site,
        icons: icon_use_case,
        limits,
        sessions: session_store,
        shutdown,
    })
}

#[cfg(test)]
mod tests {
    use super::connect_database;

    #[tokio::test]
    async fn the_database_opens_from_a_path_with_url_characters() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("my data?x#1%20.db");
        let pool = connect_database(&path).await.unwrap();
        let (mode, keys): (String, i64) = sqlx::query_as(
            "SELECT (SELECT journal_mode FROM pragma_journal_mode), (SELECT foreign_keys FROM pragma_foreign_keys)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((mode.as_str(), keys), ("wal", 1));
        pool.close().await;
        assert!(path.exists(), "created at the path as given");
        connect_database(&path).await.unwrap().close().await;
    }
}
