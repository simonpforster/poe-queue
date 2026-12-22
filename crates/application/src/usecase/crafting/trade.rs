//! The buy side of a comparison, from a cached trade search.

use poe_queue_domain::time::Timestamp;
use tracing::warn;

use crate::port::inbound::crafting::{BuyPrice, TradeProblem};
use crate::port::outbound::trade::TradeError;

pub(super) fn buy_price(
    exalted: Option<f64>,
    listings: u32,
    fetched_at: Timestamp,
    divine_rate: Option<f64>,
) -> Option<BuyPrice> {
    exalted.map(|exalted| BuyPrice {
        exalted,
        divine: divine_rate.map(|d| exalted / d),
        listings,
        fetched_at,
    })
}

/// Why a cached search gives no price; `search` is its `(known, price)`, `None`
/// when nothing was cached.
pub(super) fn cached_problem(search: Option<(bool, Option<f64>)>) -> Option<TradeProblem> {
    match search {
        None => Some(TradeProblem::NotSearched),
        Some((false, _)) => Some(TradeProblem::UnknownGem),
        Some((true, None)) => Some(TradeProblem::NoListings),
        Some((true, Some(_))) => None,
    }
}

/// What to tell people to wait when too many requests are queued.
const QUEUE_FULL_RETRY_SECS: u64 = 30;

/// What a failed search means for the view; `what` names the search in the log.
pub(super) fn search_failure(what: &dyn std::fmt::Display, error: &TradeError) -> TradeProblem {
    if let TradeError::RateLimited { retry_after_secs } = error {
        return TradeProblem::RateLimited {
            retry_after_secs: *retry_after_secs,
        };
    }
    if matches!(error, TradeError::QueueFull) {
        return TradeProblem::RateLimited {
            retry_after_secs: QUEUE_FULL_RETRY_SECS,
        };
    }
    warn!(search = %what, error = %error, "trade search failed");
    TradeProblem::Unavailable
}
