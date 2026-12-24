//! Background jobs driven by the clock rather than by HTTP requests.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::watch;
use tokio::task::JoinHandle;
use tower_sessions::ExpiredDeletion;

use poe_queue_application::port::inbound::crafting::RefreshGemPrices;
use poe_queue_application::port::inbound::entry_icon::KeepEntryIcons;
use poe_queue_application::port::inbound::item::RefreshPrices;
use poe_queue_application::port::inbound::trade_link::RefreshTradeLinkPrices;
use poe_queue_application::usecase::view_reporter::ViewReporter;

use super::http::rate_limit::AuthLimits;

/// With the tracker on: register the open entries' links and 21/20 gems, then
/// read their prices on startup and on every interval, and keep the images the
/// listings show. A pass that fails is logged and retried on the next tick;
/// boards keep the prices they have.
pub fn spawn_tracker_sync(
    links: Arc<dyn RefreshTradeLinkPrices>,
    gems: Arc<dyn RefreshGemPrices>,
    icons: Arc<dyn KeepEntryIcons>,
    every: Duration,
) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(every);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            // The first tick completes at once: the startup sync.
            ticker.tick().await;
            // Every read first: a backlog of registrations must not push a
            // read toward the freshness window.
            if let Err(e) = links.read_queued().await {
                tracing::warn!(error = %e, "tracker read of links failed");
            }
            if let Err(e) = gems.read_queued().await {
                tracing::warn!(error = %e, "tracker read of gems failed");
            }
            refresh_icons(icons.as_ref()).await;
            if let Err(e) = links.register_queued().await {
                tracing::warn!(error = %e, "tracker registration of links failed");
            }
            if let Err(e) = gems.register_queued().await {
                tracing::warn!(error = %e, "tracker registration of gems failed");
            }
        }
    });
}

/// Send the views users have made to the tracker, every interval.
pub fn spawn_view_flush(views: Arc<ViewReporter>, every: Duration) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(every);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await; // nothing is queued yet
        loop {
            ticker.tick().await;
            views.flush().await;
        }
    });
}

/// Refresh the price catalogue on startup when it is stale, then on every
/// interval. Failures are logged and retried on the next tick; search keeps
/// serving cached prices in the meantime.
pub fn spawn_price_refresh(
    prices: Arc<dyn RefreshPrices>,
    icons: Arc<dyn KeepEntryIcons>,
    every: Duration,
) {
    tokio::spawn(async move {
        match prices.needs_refresh().await {
            Ok(true) => {
                refresh(prices.as_ref(), icons.as_ref()).await;
            }
            Ok(false) => {
                tracing::info!("cached prices are fresh; skipping startup refresh");
                refresh_icons(icons.as_ref()).await;
            }
            Err(e) => tracing::warn!(error = %e, "could not check price freshness"),
        }
        let mut ticker = tokio::time::interval(every);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await; // the first tick completes immediately
        loop {
            ticker.tick().await;
            refresh(prices.as_ref(), icons.as_ref()).await;
        }
    });
}

async fn refresh(prices: &dyn RefreshPrices, icons: &dyn KeepEntryIcons) {
    if let Err(e) = prices.refresh().await {
        tracing::warn!(error = %e, "price refresh failed; serving cached prices");
    }
    refresh_icons(icons).await;
}

/// Give entries the catalogue's images and those of the tracker's listings,
/// and entries from before images were stored.
async fn refresh_icons(icons: &dyn KeepEntryIcons) {
    if let Err(e) = icons.refresh_stored().await {
        tracing::warn!(error = %e, "entry image refresh failed");
    }
}

/// Delete expired sessions now and on every interval, until `shutdown` turns
/// true. Await the handle before closing the database.
pub fn spawn_session_cleanup(
    sessions: impl ExpiredDeletion + 'static,
    every: Duration,
    mut shutdown: watch::Receiver<bool>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(every);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = shutdown.wait_for(|stop| *stop) => return,
                _ = ticker.tick() => {}
            }
            if let Err(e) = sessions.delete_expired().await {
                tracing::warn!(error = %e, "expired session cleanup failed");
            }
        }
    })
}

/// Drop expired rate-limit entries every few minutes.
pub fn spawn_rate_limit_sweep(limits: Arc<AuthLimits>) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(300));
        loop {
            ticker.tick().await;
            limits.sweep();
        }
    });
}
