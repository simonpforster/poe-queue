//! Crafting a 21/20 gem with five support sockets versus buying one.
//!
//! The recipe, as agreed in issue #19 (GGG doesn't publish corruption odds):
//! prepare a cheap low-level gem (quality and a Perfect Jeweller's Orb), then
//! corrupt it with a Vaal Orb. One attempt in eight gains +1 level; failures
//! are counted as worthless. Only the success is levelled to 20 with an uncut
//! level 20 gem, which keeps the corruption's +1 and makes it 21/20.

use std::fmt;

/// Which uncut gem a gem is cut from; the two are priced separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GemKind {
    #[default]
    Skill,
    Spirit,
}

impl GemKind {
    /// The catalogue key of the uncut gem of this kind at `level`.
    #[must_use]
    pub fn uncut_api_id(self, level: u8) -> String {
        format!("uncut-{}-gem-{level}", self.as_str())
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            GemKind::Skill => "skill",
            GemKind::Spirit => "spirit",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "skill" => Some(GemKind::Skill),
            "spirit" => Some(GemKind::Spirit),
            _ => None,
        }
    }
}

impl fmt::Display for GemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub const MAX_GEM_NAME_LEN: usize = 64;
/// How a queue entry names the target, after the gem: `Spark 21/20`.
pub const TARGET_SUFFIX: &str = "21/20";

/// The gem to price: the named gem, corrupted to level 21, with 20% quality
/// and five support sockets.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GemTarget {
    name: String,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("gem name must be 1-64 letters, digits, spaces, apostrophes or hyphens")]
pub struct InvalidGemName;

impl GemTarget {
    /// A gem by name, e.g. `Spark`. Spacing is tidied; case is kept (the trade
    /// site spells names one way, and the lookup matches them ignoring case).
    ///
    /// # Errors
    ///
    /// Returns [`InvalidGemName`] when the name is empty, too long or has a
    /// character other than letters, digits, spaces, apostrophes and hyphens.
    pub fn new(name: &str) -> Result<Self, InvalidGemName> {
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        let allowed = |c: char| c.is_alphanumeric() || matches!(c, ' ' | '\'' | '-');
        if name.is_empty() || name.chars().count() > MAX_GEM_NAME_LEN || !name.chars().all(allowed)
        {
            return Err(InvalidGemName);
        }
        Ok(Self { name })
    }

    /// The target a queue entry names, e.g. `Spark 21/20` (any case, spacing).
    pub fn from_entry_name(entry: &str) -> Option<Self> {
        let entry = entry.trim();
        let split = entry.len().checked_sub(TARGET_SUFFIX.len())?;
        let (gem, suffix) = (entry.get(..split)?, entry.get(split..)?);
        if suffix != TARGET_SUFFIX || !gem.ends_with(char::is_whitespace) {
            return None;
        }
        Self::new(gem).ok()
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The key a gem is stored under: names differ only in case at most.
    #[must_use]
    pub fn key(&self) -> String {
        self.name.to_lowercase()
    }
}

impl fmt::Display for GemTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {TARGET_SUFFIX}", self.name)
    }
}

/// Prices of the craft's inputs, in Exalted Orbs each.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CraftInputPrices {
    /// The uncut gem each attempt starts from (`CorruptionRecipe::base_level`).
    pub base_gem: f64,
    /// The uncut level 20 gem used on the success.
    pub final_gem: f64,
    pub gemcutters_prism: f64,
    pub perfect_jewellers_orb: f64,
    pub vaal_orb: f64,
}

/// How a corrupted 21st level is crafted. Every attempt costs the same and
/// succeeds independently, so the attempts needed follow a geometric
/// distribution: `1 / success_chance` on average.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CorruptionRecipe {
    /// Level of the uncut gem each attempt starts from.
    pub base_level: u8,
    /// Level of the uncut gem that levels up the success.
    pub final_level: u8,
    /// Gemcutter's Prisms to reach 20% quality (5% each).
    pub prisms: u32,
    /// Chance that a Vaal Orb gives +1 level.
    pub success_chance: f64,
}

/// Probability the unlucky case covers: that many attempts succeed 9 times in 10.
pub const UNLUCKY_CONFIDENCE: f64 = 0.9;

impl CorruptionRecipe {
    /// The recipe agreed in issue #19.
    pub const LEVEL_21: Self = Self {
        base_level: 18,
        final_level: 20,
        prisms: 4,
        success_chance: 1.0 / 8.0,
    };

    /// What one attempt uses up: the base gem, its quality, its sockets and
    /// the Vaal Orb. A failure loses all of it.
    #[must_use]
    pub fn attempt_cost(&self, p: &CraftInputPrices) -> f64 {
        p.base_gem
            + f64::from(self.prisms) * p.gemcutters_prism
            + p.perfect_jewellers_orb
            + p.vaal_orb
    }

    #[must_use]
    pub fn estimate(&self, p: &CraftInputPrices) -> CraftEstimate {
        let attempt_cost = self.attempt_cost(p);
        let expected_attempts = 1.0 / self.success_chance;
        let unlucky_attempts = attempts_for_confidence(self.success_chance, UNLUCKY_CONFIDENCE);
        CraftEstimate {
            attempt_cost,
            expected_attempts,
            expected_cost: attempt_cost * expected_attempts + p.final_gem,
            unlucky_attempts,
            unlucky_cost: attempt_cost * f64::from(unlucky_attempts) + p.final_gem,
        }
    }
}

/// Expected and unlucky cost of crafting one gem, in Exalted Orbs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CraftEstimate {
    pub attempt_cost: f64,
    pub expected_attempts: f64,
    /// Average over many crafts: attempts × attempt cost, plus the final gem.
    pub expected_cost: f64,
    /// Attempts that succeed with `UNLUCKY_CONFIDENCE` probability.
    pub unlucky_attempts: u32,
    pub unlucky_cost: f64,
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

/// Whether crafting or buying is cheaper on average, and by how much (exalted).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Verdict {
    Craft {
        saving: f64,
    },
    /// Also when they cost the same: buying is less work.
    Buy {
        saving: f64,
    },
}

impl Verdict {
    #[must_use]
    pub fn compare(expected_craft_cost: f64, buy_price: f64) -> Self {
        if expected_craft_cost < buy_price {
            Verdict::Craft {
                saving: buy_price - expected_craft_cost,
            }
        } else {
            Verdict::Buy {
                saving: expected_craft_cost - buy_price,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Conquerors of Wraeclast prices on 2026-12-21, rounded.
    fn prices() -> CraftInputPrices {
        CraftInputPrices {
            base_gem: 0.75,
            final_gem: 970.0,
            gemcutters_prism: 3.25,
            perfect_jewellers_orb: 154.5,
            vaal_orb: 4.75,
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn expected_cost_is_eight_attempts_plus_the_final_gem() {
        let e = CorruptionRecipe::LEVEL_21.estimate(&prices());
        assert!(close(e.attempt_cost, 0.75 + 4.0 * 3.25 + 154.5 + 4.75));
        assert!(close(e.expected_attempts, 8.0));
        assert!(close(e.expected_cost, 173.0 * 8.0 + 970.0));
        assert_eq!(e.unlucky_attempts, 18);
        assert!(close(e.unlucky_cost, 173.0 * 18.0 + 970.0));
    }

    #[test]
    fn attempts_for_confidence_covers_edge_cases() {
        // 1 - (7/8)^17 = 0.8971 < 0.9 <= 1 - (7/8)^18 = 0.9100
        assert_eq!(attempts_for_confidence(1.0 / 8.0, 0.9), 18);
        assert_eq!(attempts_for_confidence(0.5, 0.75), 2);
        assert_eq!(attempts_for_confidence(1.0, 0.9), 1);
        assert_eq!(attempts_for_confidence(0.99, 0.5), 1);
    }

    #[test]
    fn uncut_gem_keys_match_the_catalogue() {
        assert_eq!(GemKind::Skill.uncut_api_id(18), "uncut-skill-gem-18");
        assert_eq!(GemKind::Spirit.uncut_api_id(20), "uncut-spirit-gem-20");
        assert_eq!(GemKind::parse("spirit"), Some(GemKind::Spirit));
        assert_eq!(GemKind::parse("support"), None);
    }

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

    #[test]
    fn verdict_names_the_cheaper_side() {
        assert_eq!(
            Verdict::compare(2354.0, 3000.0),
            Verdict::Craft { saving: 646.0 }
        );
        assert_eq!(
            Verdict::compare(2000.0, 1500.0),
            Verdict::Buy { saving: 500.0 }
        );
        assert_eq!(Verdict::compare(10.0, 10.0), Verdict::Buy { saving: 0.0 });
    }

    #[test]
    fn targets_are_tidied_and_validated() {
        assert_eq!(
            GemTarget::new("  Herald   of Ice ").unwrap().name(),
            "Herald of Ice"
        );
        assert_eq!(
            GemTarget::new("Alchemist's Boon").unwrap().key(),
            "alchemist's boon"
        );
        assert_eq!(GemTarget::new(""), Err(InvalidGemName));
        assert_eq!(GemTarget::new("Spark<script>"), Err(InvalidGemName));
        assert_eq!(GemTarget::new(&"x".repeat(65)), Err(InvalidGemName));
    }

    #[test]
    fn queue_entry_names_mark_targets_with_21_20() {
        let t = GemTarget::from_entry_name(" Spark 21/20 ").unwrap();
        assert_eq!(t.name(), "Spark");
        assert_eq!(t.to_string(), "Spark 21/20");
        assert_eq!(
            GemTarget::from_entry_name("herald of ice  21/20")
                .unwrap()
                .name(),
            "herald of ice"
        );
        for not_a_target in [
            "Spark",
            "Spark 20/20",
            "Spark21/20",
            "21/20",
            "Spark 21/20 x",
            "é21/20",
        ] {
            assert_eq!(
                GemTarget::from_entry_name(not_a_target),
                None,
                "{not_a_target}"
            );
        }
    }
}
