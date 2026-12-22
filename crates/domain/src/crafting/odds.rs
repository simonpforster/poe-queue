//! Cost of crafts that repeat an independent attempt until one succeeds.

/// Probability the unlucky case covers: that many attempts succeed 9 times in 10.
pub const UNLUCKY_CONFIDENCE: f64 = 0.9;

/// Expected and unlucky cost of crafting one item, in Exalted Orbs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CraftEstimate {
    pub attempt_cost: f64,
    pub expected_attempts: f64,
    /// Average over many crafts: attempts × attempt cost, plus the finishing cost.
    pub expected_cost: f64,
    /// Attempts that succeed with `UNLUCKY_CONFIDENCE` probability.
    pub unlucky_attempts: u32,
    pub unlucky_cost: f64,
}

impl CraftEstimate {
    /// Every attempt costs `attempt_cost` and succeeds independently with
    /// `success_chance`, so the attempts needed follow a geometric
    /// distribution: `1 / success_chance` on average. `finish_cost` is paid
    /// once, on the success.
    #[must_use]
    pub fn retry_until_success(attempt_cost: f64, success_chance: f64, finish_cost: f64) -> Self {
        let expected_attempts = 1.0 / success_chance;
        let unlucky_attempts = attempts_for_confidence(success_chance, UNLUCKY_CONFIDENCE);
        Self {
            attempt_cost,
            expected_attempts,
            expected_cost: attempt_cost * expected_attempts + finish_cost,
            unlucky_attempts,
            unlucky_cost: attempt_cost * f64::from(unlucky_attempts) + finish_cost,
        }
    }
}

/// Fewest attempts `n` with `1 - (1 - chance)^n >= confidence`.
#[must_use]
pub fn attempts_for_confidence(chance: f64, confidence: f64) -> u32 {
    if chance >= 1.0 {
        return 1;
    }
    let n = ((1.0 - confidence).ln() / (1.0 - chance).ln()).ceil();
    ceil_to_u32(n.max(1.0))
}

/// Smallest `u32` that is at least `x`, saturating at `u32::MAX`.
fn ceil_to_u32(x: f64) -> u32 {
    let (mut low, mut high) = (0, u32::MAX);
    while low < high {
        let mid = low + (high - low) / 2;
        if f64::from(mid) >= x {
            high = mid;
        } else {
            low = mid + 1;
        }
    }
    low
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attempts_for_confidence_covers_edge_cases() {
        // 1 - (7/8)^17 = 0.8971 < 0.9 <= 1 - (7/8)^18 = 0.9100
        assert_eq!(attempts_for_confidence(1.0 / 8.0, 0.9), 18);
        assert_eq!(attempts_for_confidence(0.5, 0.75), 2);
        assert_eq!(attempts_for_confidence(1.0, 0.9), 1);
        assert_eq!(attempts_for_confidence(0.99, 0.5), 1);
    }

    #[test]
    fn retry_until_success_costs_the_attempts_plus_the_finish() {
        let e = CraftEstimate::retry_until_success(10.0, 0.5, 7.0);
        assert!((e.expected_attempts - 2.0).abs() < 1e-9);
        assert!((e.expected_cost - 27.0).abs() < 1e-9);
        assert_eq!(e.unlucky_attempts, 4);
        assert!((e.unlucky_cost - 47.0).abs() < 1e-9);
    }
}
