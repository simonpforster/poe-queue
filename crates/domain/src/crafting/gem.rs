//! Crafting a 21/20 gem with five support sockets versus buying one.
//!
//! The recipe, as agreed in issue #19 (GGG doesn't publish corruption odds):
//! prepare a cheap low-level gem (quality and a Perfect Jeweller's Orb), then
//! corrupt it with a Vaal Orb. One attempt in eight gains +1 level; failures
//! are counted as worthless. Only the success is levelled to 20 with an uncut
//! level 20 gem, which keeps the corruption's +1 and makes it 21/20.

use std::fmt;

use super::odds::CraftEstimate;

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

/// How a corrupted 21st level is crafted: attempts repeat until one succeeds
/// (see `CraftEstimate::retry_until_success`).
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
        CraftEstimate::retry_until_success(self.attempt_cost(p), self.success_chance, p.final_gem)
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
    fn uncut_gem_keys_match_the_catalogue() {
        assert_eq!(GemKind::Skill.uncut_api_id(18), "uncut-skill-gem-18");
        assert_eq!(GemKind::Spirit.uncut_api_id(20), "uncut-spirit-gem-20");
    }

    #[test]
    fn kinds_parse_from_their_names() {
        for kind in [GemKind::Skill, GemKind::Spirit] {
            assert_eq!(GemKind::parse(kind.as_str()), Some(kind));
            assert_eq!(kind.to_string(), kind.as_str());
        }
        assert_eq!(GemKind::Skill.as_str(), "skill");
        assert_eq!(GemKind::Spirit.as_str(), "spirit");
        for other in ["support", "", "Skill", "SPIRIT", " skill"] {
            assert_eq!(GemKind::parse(other), None, "{other:?}");
        }
        assert_eq!(GemKind::default(), GemKind::Skill);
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
