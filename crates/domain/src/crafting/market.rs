//! The price of buying the finished item.

/// Listings averaged into the buy price.
pub const BUY_PRICE_LISTINGS: usize = 5;

/// The buy price from trade asking prices, in Exalted Orbs: the median of the
/// cheapest `BUY_PRICE_LISTINGS`, so one bait listing doesn't set it.
pub fn typical_buy_price(asking: &[f64]) -> Option<f64> {
    let mut prices: Vec<f64> = asking
        .iter()
        .copied()
        .filter(|p| p.is_finite() && *p > 0.0)
        .collect();
    prices.sort_by(f64::total_cmp);
    prices.truncate(BUY_PRICE_LISTINGS);
    let n = prices.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(prices[n / 2]),
        _ => {
            // Adding the two first could overflow to infinity.
            let (low, high) = (prices[n / 2 - 1], prices[n / 2]);
            Some(low + (high - low) / 2.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buy_price_is_the_median_of_the_cheapest_five() {
        assert_eq!(typical_buy_price(&[]), None);
        assert_eq!(typical_buy_price(&[0.0, f64::NAN]), None);
        assert_eq!(typical_buy_price(&[700.0]), Some(700.0));
        assert_eq!(typical_buy_price(&[900.0, 500.0]), Some(700.0));
        assert_eq!(typical_buy_price(&[1.7e308, 1.7e308]), Some(1.7e308));
        // A 1 ex bait listing and the expensive tail don't move it much.
        assert_eq!(
            typical_buy_price(&[3000.0, 1.0, 2500.0, 2600.0, 2700.0, 9999.0, 2650.0]),
            Some(2600.0)
        );
    }
}
