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

use std::str::FromStr;
use std::sync::Arc;

use axum::Router;
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use tower_sessions::cookie::time::Duration;
use tower_sessions::{Expiry, SessionManagerLayer};
use tower_sessions_sqlx_store::SqliteStore;

use poe_queue_application::usecase::auth::AuthUseCase;
use poe_queue_application::usecase::crafting::GemCraftUseCase;
use poe_queue_application::usecase::entry_icon::EntryIconUseCase;
use poe_queue_application::usecase::group::GroupUseCase;
use poe_queue_application::usecase::item::ItemUseCase;
use poe_queue_application::usecase::league::LeagueUseCase;
use poe_queue_application::usecase::queue::QueueUseCase;
use poe_queue_application::usecase::trade_link::TradeLinkPriceUseCase;
use poe_queue_domain::league::League;

use crate::config::AppConfig;
use crate::inbound::http::middleware::security_headers;
use crate::inbound::http::rate_limit::AuthLimits;
use crate::inbound::http::router::build_router;
use crate::outbound::persistence::audit_repo::SqliteAuditRepository;
use crate::outbound::persistence::gem_price_repo::SqliteGemPriceRepository;
use crate::outbound::persistence::group_repo::SqliteGroupRepository;
use crate::outbound::persistence::item_repo::SqliteItemRepository;
use crate::outbound::persistence::league_repo::SqliteLeagueRepository;
use crate::outbound::persistence::queue_repo::SqliteQueueRepository;
use crate::outbound::persistence::trade_link_price_repo::SqliteTradeLinkPriceRepository;
use crate::outbound::persistence::user_repo::SqliteUserRepository;
use crate::outbound::pricing::poe2scout::Poe2ScoutClient;
use crate::outbound::realtime::GroupBroadcaster;
use crate::outbound::trade::PoeTradeClient;
use crate::password::Argon2PasswordHasher;
use crate::state::AppState;

/// Open the SQLite database (creating it if missing) and run migrations.
pub async fn connect_database(database_url: &str) -> Result<SqlitePool, sqlx::Error> {
    let connect_options = SqliteConnectOptions::from_str(database_url)?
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

/// How long a trade search for a gem's or a trade link's price is reused.
/// The trade site allows about one search every 10 seconds, sustained.
const GEM_PRICE_CACHE_MINUTES: i64 = 15;

/// The wired application: the router to serve, and what background jobs need.
pub struct App {
    pub router: Router,
    pub items: Arc<ItemUseCase>,
    pub crafting: Arc<GemCraftUseCase>,
    pub trade_links: Arc<TradeLinkPriceUseCase>,
    pub icons: Arc<EntryIconUseCase>,
    pub limits: Arc<AuthLimits>,
    pub sessions: SqliteStore,
    /// Send `true` when shutting down, to close live sockets.
    pub shutdown: tokio::sync::watch::Sender<bool>,
}

/// Composition root: wire every port to its adapter and build the router.
pub async fn build_app(config: &AppConfig, pool: SqlitePool) -> Result<App, sqlx::Error> {
    // Session store
    let session_store = SqliteStore::new(pool.clone());
    session_store.migrate().await?;

    let session_layer = SessionManagerLayer::new(session_store.clone())
        .with_expiry(Expiry::OnInactivity(Duration::days(7)))
        .with_same_site(tower_sessions::cookie::SameSite::Lax)
        .with_secure(config.cookie_secure);
    if !config.cookie_secure {
        tracing::warn!("COOKIE_SECURE=false: session cookies will be sent over plain HTTP");
    }

    // Wire outbound adapters
    let user_repo = Arc::new(SqliteUserRepository::new(pool.clone()));
    let group_repo = Arc::new(SqliteGroupRepository::new(pool.clone()));
    let audit_repo = Arc::new(SqliteAuditRepository::new(pool.clone()));
    let item_repo = Arc::new(SqliteItemRepository::new(pool.clone()));
    let league_repo = Arc::new(SqliteLeagueRepository::new(pool.clone()));
    let queue_repo = Arc::new(SqliteQueueRepository::new(pool.clone()));
    let pricing = Arc::new(
        Poe2ScoutClient::new(config.poe2scout_url.clone())
            .expect("failed to build PoE2 Scout client"),
    );
    let trade = Arc::new(
        PoeTradeClient::new(
            config.trade_url.clone(),
            config.trade_contact.as_deref(),
            config.trade_min_interval,
        )
        .expect("failed to build trade site client"),
    );
    let password_hasher = Arc::new(Argon2PasswordHasher::new());
    let events = Arc::new(GroupBroadcaster::new());

    // Wire use cases
    let auth_use_case = Arc::new(AuthUseCase::new(user_repo.clone(), password_hasher));
    let configured_league = config.poe_league.as_deref().and_then(|l| {
        League::new(l)
            .inspect_err(|e| tracing::warn!(league = l, error = %e, "ignoring POE_LEAGUE"))
            .ok()
    });
    let league_use_case = Arc::new(LeagueUseCase::new(league_repo.clone(), configured_league));
    let group_use_case = Arc::new(GroupUseCase::new(
        group_repo.clone(),
        user_repo.clone(),
        audit_repo.clone(),
        events.clone(),
        league_use_case.clone(),
    ));
    // Prices count as stale once a scheduled refresh has been missed.
    let stale_after =
        poe_queue_domain::time::Duration::minutes(config.price_refresh_minutes as i64 * 2);
    let item_use_case = Arc::new(ItemUseCase::new(
        item_repo.clone(),
        league_repo,
        league_use_case.clone(),
        pricing,
        events.clone(),
        stale_after,
    ));
    let gem_price_repo = Arc::new(SqliteGemPriceRepository::new(pool.clone()));
    let link_price_repo = Arc::new(SqliteTradeLinkPriceRepository::new(pool.clone()));
    let icon_use_case = Arc::new(EntryIconUseCase::new(
        queue_repo.clone(),
        item_repo.clone(),
        gem_price_repo.clone(),
        link_price_repo.clone(),
        events.clone(),
    ));
    let crafting_use_case = Arc::new(GemCraftUseCase::new(
        item_repo.clone(),
        gem_price_repo,
        trade.clone(),
        queue_repo.clone(),
        events.clone(),
        poe_queue_domain::time::Duration::minutes(GEM_PRICE_CACHE_MINUTES),
    ));
    let trade_link_use_case = Arc::new(TradeLinkPriceUseCase::new(
        item_repo.clone(),
        link_price_repo,
        trade,
        queue_repo.clone(),
        events.clone(),
        poe_queue_domain::time::Duration::minutes(GEM_PRICE_CACHE_MINUTES),
    ));
    let queue_use_case = Arc::new(
        QueueUseCase::new(
            group_repo,
            queue_repo,
            item_repo,
            user_repo,
            audit_repo,
            events.clone(),
            stale_after,
        )
        .with_gem_craft(crafting_use_case.clone())
        .with_trade_links(trade_link_use_case.clone())
        .with_icons(icon_use_case.clone()),
    );

    // Before serving: know the leagues, and give groups and prices from
    // before leagues one.
    if let Err(e) = item_use_case.prepare_leagues().await {
        tracing::warn!(error = %e, "could not prepare leagues");
    }

    let limits = Arc::new(AuthLimits::new());

    let (shutdown, shutdown_rx) = tokio::sync::watch::channel(false);

    // Build state
    let app_state = AppState {
        auth: auth_use_case,
        groups: group_use_case,
        items: item_use_case.clone(),
        crafting: crafting_use_case.clone(),
        trade_links: trade_link_use_case.clone(),
        leagues: league_use_case,
        queue: queue_use_case,
        events,
        limits: limits.clone(),
        shutdown: shutdown_rx,
        trusted_proxy_hops: config.trusted_proxy_hops,
        invite_base: config.public_url.clone().unwrap_or_default(),
    };

    Ok(App {
        // Outermost, as the session layer can answer with an error itself.
        router: build_router(app_state).layer(session_layer).layer(
            axum::middleware::from_fn_with_state(config.cookie_secure, security_headers),
        ),
        items: item_use_case,
        crafting: crafting_use_case,
        trade_links: trade_link_use_case,
        icons: icon_use_case,
        limits,
        sessions: session_store,
        shutdown,
    })
}
