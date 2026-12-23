//! The buy side of a comparison.

use poe_queue_domain::time::Timestamp;

use crate::port::inbound::crafting::BuyPrice;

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
