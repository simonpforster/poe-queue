mod config;
mod inbound;
mod outbound;
mod password;
mod state;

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

use crate::config::AppConfig;
use crate::inbound::http::router::build_router;
use crate::outbound::persistence::audit_repo::SqliteAuditRepository;
use crate::outbound::persistence::group_repo::SqliteGroupRepository;
use crate::outbound::persistence::user_repo::SqliteUserRepository;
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
        .with_same_site(tower_sessions::cookie::SameSite::Lax);

    // Wire outbound adapters
    let user_repo = Arc::new(SqliteUserRepository::new(pool.clone()));
    let group_repo = Arc::new(SqliteGroupRepository::new(pool.clone()));
    let audit_repo = Arc::new(SqliteAuditRepository::new(pool.clone()));
    let password_hasher = Arc::new(Argon2PasswordHasher);

    // Wire use cases
    let auth_use_case = Arc::new(AuthUseCase::new(user_repo.clone(), password_hasher));
    let group_use_case = Arc::new(GroupUseCase::new(group_repo, user_repo, audit_repo));

    // Build state
    let app_state = AppState {
        auth: auth_use_case,
        groups: group_use_case,
    };

    // Build router
    let app = build_router(app_state).layer(session_layer);

    let bind_addr = config.bind_addr();
    tracing::info!("listening on {}", bind_addr);

    let listener = TcpListener::bind(&bind_addr)
        .await
        .expect("failed to bind");

    axum::serve(listener, app).await.expect("server error");
}
