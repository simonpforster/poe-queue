use std::net::SocketAddr;

use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use poe_queue_adapter::config::AppConfig;
use poe_queue_adapter::inbound::jobs;
use poe_queue_adapter::{build_app, connect_database};

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();

    let config = AppConfig::from_env();

    // Ensure data directory exists for SQLite
    std::fs::create_dir_all("data").ok();

    let pool = connect_database(&config.database_url)
        .await
        .expect("failed to open database");
    let app = build_app(&config, pool)
        .await
        .expect("failed to set up the app");

    // Background jobs
    let refresh_every = std::time::Duration::from_secs(config.price_refresh_minutes * 60);
    jobs::spawn_price_refresh(app.items.clone(), refresh_every);
    jobs::spawn_rate_limit_sweep(app.limits.clone());

    let bind_addr = config.bind_addr();
    tracing::info!("listening on {}", bind_addr);

    let listener = TcpListener::bind(&bind_addr).await.expect("failed to bind");

    // Peer addresses feed the auth rate limits.
    axum::serve(
        listener,
        app.router
            .into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .expect("server error");
}
