use std::io::IsTerminal;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use poe_queue_adapter::config::AppConfig;
use poe_queue_adapter::inbound::jobs;
use poe_queue_adapter::{build_app, connect_database};

const SESSION_CLEANUP_INTERVAL: Duration = Duration::from_hours(1);
const VIEW_FLUSH_INTERVAL: Duration = Duration::from_mins(1);

/// Cloud Run allows 10 seconds between SIGTERM and SIGKILL; leave time to
/// close the database after open requests finish.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(7);

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();

    // Colours only on a terminal: log collectors such as Cloud Logging would
    // show the escape codes.
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_ansi(std::io::stdout().is_terminal())
        .init();

    tracing::info!("poe-queue {}", env!("CARGO_PKG_VERSION"));

    let config = match AppConfig::from_env() {
        Ok(c) => c,
        Err(e) => {
            for problem in e.problems() {
                tracing::error!("invalid configuration: {problem}");
            }
            std::process::exit(2);
        }
    };

    tracing::info!("settings: {}", config.summary());

    if let Some(dir) = config.database_dir()
        && let Err(e) = std::fs::create_dir_all(dir)
    {
        tracing::warn!("could not create {}: {e}", dir.display());
    }

    let pool = connect_database(&config.database.path)
        .await
        .expect("failed to open database");
    let app = build_app(&config, pool.clone())
        .await
        .expect("failed to set up the app");

    // Background jobs
    let refresh_every = config.pricing.refresh_interval;
    jobs::spawn_price_refresh(app.items.clone(), app.icons.clone(), refresh_every);
    if let Some(links) = &app.trade_links {
        jobs::spawn_tracker_sync(
            links.clone(),
            app.crafting.clone(),
            app.icons.clone(),
            config.tracker.sync_interval,
        );
    }
    if let Some(views) = &app.views {
        jobs::spawn_view_flush(views.clone(), VIEW_FLUSH_INTERVAL);
    }
    jobs::spawn_rate_limit_sweep(app.limits.clone());
    let session_cleanup = jobs::spawn_session_cleanup(
        app.sessions.clone(),
        SESSION_CLEANUP_INTERVAL,
        app.shutdown.subscribe(),
    );

    let bind_addr = config.bind_addr();
    let listener = TcpListener::bind(&bind_addr).await.expect("failed to bind");
    tracing::info!("listening on {}", bind_addr);

    // On SIGTERM (a redeploy or scale-in) or Ctrl+C: stop accepting, close
    // live sockets, let open requests finish, then close the database so
    // SQLite checkpoints its write-ahead log.
    let (stopping_tx, mut stopping) = tokio::sync::watch::channel(false);
    let shutdown = app.shutdown.clone();
    tokio::spawn(async move {
        shutdown_signal().await;
        tracing::info!("shutting down");
        let _ = shutdown.send(true);
        let _ = stopping_tx.send(true);
    });

    // Peer addresses feed the auth rate limits.
    let mut graceful = stopping.clone();
    let server = axum::serve(
        listener,
        app.router
            .into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        let _ = graceful.wait_for(|s| *s).await;
    });
    let drain_deadline = async {
        let _ = stopping.wait_for(|s| *s).await;
        tokio::time::sleep(DRAIN_TIMEOUT).await;
    };
    tokio::select! {
        result = server => result.expect("server error"),
        () = drain_deadline => tracing::warn!("requests still open after {DRAIN_TIMEOUT:?}; closing anyway"),
    }
    if let Err(e) = session_cleanup.await {
        tracing::error!(error = %e, "session cleanup crashed");
    }
    pool.close().await;
    tracing::info!("stopped");
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}
