//! Path of Exile 2 leagues. Each group prices its items in one league, and
//! prices are kept per league (ADR 0010).

use std::fmt;

pub const MAX_LEAGUE_LEN: usize = 64;

/// A league's name as the trade site and `PoE2` Scout spell it, e.g.
/// `Standard` or `HC Conquerors of Wraeclast`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct League(String);

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("league name must be 1-64 characters")]
pub struct InvalidLeague;

impl League {
    /// # Errors
    ///
    /// Returns [`InvalidLeague`] when the trimmed name is empty or over 64 characters.
    pub fn new(name: &str) -> Result<Self, InvalidLeague> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > MAX_LEAGUE_LEN {
            return Err(InvalidLeague);
        }
        Ok(Self(name.to_string()))
    }

    #[must_use]
    pub fn standard() -> Self {
        Self("Standard".to_string())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Hardcore leagues: `Hardcore` itself and `HC <challenge league>`.
    #[must_use]
    pub fn is_hardcore(&self) -> bool {
        self.0 == "Hardcore" || self.0.starts_with("HC ")
    }

    /// Standard and Hardcore run permanently; challenge leagues end.
    #[must_use]
    pub fn is_permanent(&self) -> bool {
        self.0 == "Standard" || self.0 == "Hardcore"
    }
}

impl fmt::Display for League {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(League::new("  Standard ").unwrap().as_str(), "Standard");
        assert_eq!(League::new(""), Err(InvalidLeague));
        assert_eq!(League::new(&"x".repeat(65)), Err(InvalidLeague));
    }

    #[test]
    fn hardcore_and_permanent_leagues() {
        let l = |n| League::new(n).unwrap();
        assert!(l("Hardcore").is_hardcore() && l("HC Conquerors of Wraeclast").is_hardcore());
        assert!(!l("Conquerors of Wraeclast").is_hardcore() && !l("Standard").is_hardcore());
        assert!(l("Standard").is_permanent() && l("Hardcore").is_permanent());
        assert!(!l("Conquerors of Wraeclast").is_permanent());
    }
}
