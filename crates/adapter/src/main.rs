mod config;
mod inbound;
mod outbound;
mod password;
mod state;

use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;

use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use tokio::net::TcpListener;
use tower_sessions::cookie::time::Duration;
use tower_sessions::{Expiry, SessionManagerLayer};
use tower_sessions_sqlx_store::SqliteStore;
use tracing_subscriber::EnvFilter;

use poe_queue_application::usecase::auth::AuthUseCase;
use poe_queue_application::usecase::group::GroupUseCase;
use poe_queue_application::usecase::item::ItemUseCase;
use poe_queue_application::usecase::queue::QueueUseCase;

use crate::config::AppConfig;
use crate::inbound::http::rate_limit::AuthLimits;
use crate::inbound::http::router::build_router;
use crate::outbound::persistence::audit_repo::SqliteAuditRepository;
use crate::outbound::persistence::group_repo::SqliteGroupRepository;
use crate::outbound::persistence::item_repo::SqliteItemRepository;
use crate::outbound::persistence::queue_repo::SqliteQueueRepository;
use crate::outbound::persistence::user_repo::SqliteUserRepository;
use crate::outbound::pricing::poe2scout::Poe2ScoutClient;
use crate::outbound::realtime::GroupBroadcaster;
use crate::password::Argon2PasswordHasher;
use crate::state::AppState;

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    let config = AppConfig::from_env();

    // Ensure data directory exists for SQLite
    std::fs::create_dir_all("data").ok();

    let connect_options = SqliteConnectOptions::from_str(&config.database_url)
        .expect("invalid DATABASE_URL")
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .synchronous(SqliteSynchronous::Normal)
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(connect_options)
        .await
        .expect("failed to connect to database");

    // Run migrations
    sqlx::migrate!("../../migrations")
        .run(&pool)
        .await
        .expect("failed to run migrations");

    // Session store
    let session_store = SqliteStore::new(pool.clone());
    session_store
        .migrate()
        .await
        .expect("failed to migrate session store");

    let session_layer = SessionManagerLayer::new(session_store)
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
    let queue_repo = Arc::new(SqliteQueueRepository::new(pool.clone()));
    let pricing = Arc::new(
        Poe2ScoutClient::new(config.poe2scout_url.clone(), config.poe_league.clone())
            .expect("failed to build PoE2 Scout client"),
    );
    let password_hasher = Arc::new(Argon2PasswordHasher);
    let events = Arc::new(GroupBroadcaster::new());

    // Wire use cases
    let auth_use_case = Arc::new(AuthUseCase::new(user_repo.clone(), password_hasher));
    let group_use_case = Arc::new(GroupUseCase::new(
        group_repo.clone(),
        user_repo.clone(),
        audit_repo.clone(),
        events.clone(),
    ));
    let refresh_every = std::time::Duration::from_secs(config.price_refresh_minutes * 60);
    // Prices count as stale once a scheduled refresh has been missed.
    let stale_after = chrono::Duration::minutes(config.price_refresh_minutes as i64 * 2);
    let item_use_case = Arc::new(ItemUseCase::new(
        item_repo.clone(),
        pricing,
        events.clone(),
        stale_after,
    ));
    let queue_use_case = Arc::new(QueueUseCase::new(
        group_repo,
        queue_repo,
        item_repo,
        user_repo,
        audit_repo,
        events.clone(),
        stale_after,
    ));

    // Background jobs
    crate::inbound::jobs::spawn_price_refresh(item_use_case.clone(), refresh_every);
    let limits = Arc::new(AuthLimits::new());
    crate::inbound::jobs::spawn_rate_limit_sweep(limits.clone());

    // Build state
    let app_state = AppState {
        auth: auth_use_case,
        groups: group_use_case,
        items: item_use_case,
        queue: queue_use_case,
        events,
        limits,
        trusted_proxy_hops: config.trusted_proxy_hops,
    };

    // Build router
    let app = build_router(app_state).layer(session_layer);

    let bind_addr = config.bind_addr();
    tracing::info!("listening on {}", bind_addr);

    let listener = TcpListener::bind(&bind_addr).await.expect("failed to bind");

    // Peer addresses feed the auth rate limits.
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .expect("server error");
}
