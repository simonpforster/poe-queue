//! Background jobs driven by the clock rather than by HTTP requests.

use std::sync::Arc;
use std::time::Duration;

use poe_queue_application::port::inbound::crafting::RefreshGemPrices;
use poe_queue_application::port::inbound::item::RefreshPrices;

use super::http::rate_limit::AuthLimits;

/// Refresh the price catalogue on startup when it is stale, then on every
/// interval, each time followed by trade prices of 21/20 gems in open queues.
/// Failures are logged and retried on the next tick; search keeps serving
/// cached prices in the meantime.
pub fn spawn_price_refresh(
    prices: Arc<dyn RefreshPrices>,
    gems: Arc<dyn RefreshGemPrices>,
    every: Duration,
) {
    tokio::spawn(async move {
        match prices.needs_refresh().await {
            Ok(true) => refresh(prices.as_ref(), gems.as_ref()).await,
            Ok(false) => {
                tracing::info!("cached prices are fresh; skipping startup refresh");
                if let Err(e) = gems.refresh_queued().await {
                    tracing::warn!(error = %e, "gem trade price refresh failed");
                }
            }
            Err(e) => tracing::warn!(error = %e, "could not check price freshness"),
        }
        let mut ticker = tokio::time::interval(every);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await; // the first tick completes immediately
        loop {
            ticker.tick().await;
            refresh(prices.as_ref(), gems.as_ref()).await;
        }
    });
}

async fn refresh(prices: &dyn RefreshPrices, gems: &dyn RefreshGemPrices) {
    if let Err(e) = prices.refresh().await {
        tracing::warn!(error = %e, "price refresh failed; serving cached prices");
    }
    if let Err(e) = gems.refresh_queued().await {
        tracing::warn!(error = %e, "gem trade price refresh failed");
    }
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
