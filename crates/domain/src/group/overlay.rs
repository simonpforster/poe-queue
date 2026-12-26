use std::fmt::Write as _;

use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::error::GroupError;

pub const MIN_OVERLAY_DEPTH: u8 = 1;
pub const MAX_OVERLAY_DEPTH: u8 = 10;
pub const DEFAULT_OVERLAY_DEPTH: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayLayout {
    Horizontal,
    Vertical,
}

impl std::fmt::Display for OverlayLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OverlayLayout::Horizontal => write!(f, "horizontal"),
            OverlayLayout::Vertical => write!(f, "vertical"),
        }
    }
}

impl std::str::FromStr for OverlayLayout {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "horizontal" => Ok(OverlayLayout::Horizontal),
            "vertical" => Ok(OverlayLayout::Vertical),
            other => Err(format!("unknown overlay layout: {other}")),
        }
    }
}

/// How many queue entries the overlay shows, from 1 to 10.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayDepth(u8);

impl OverlayDepth {
    /// # Errors
    ///
    /// Returns [`GroupError::InvalidOverlayDepth`] when `depth` is outside 1 to 10.
    pub fn new(depth: u8) -> Result<Self, GroupError> {
        if (MIN_OVERLAY_DEPTH..=MAX_OVERLAY_DEPTH).contains(&depth) {
            Ok(Self(depth))
        } else {
            Err(GroupError::InvalidOverlayDepth)
        }
    }

    #[must_use]
    pub fn get(self) -> u8 {
        self.0
    }
}

impl Default for OverlayDepth {
    fn default() -> Self {
        Self(DEFAULT_OVERLAY_DEPTH)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlaySettings {
    pub depth: OverlayDepth,
    pub layout: OverlayLayout,
    /// Prices on the overlay are always in divine, whatever the group's unit.
    pub show_prices: bool,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            depth: OverlayDepth::default(),
            layout: OverlayLayout::Horizontal,
            show_prices: true,
        }
    }
}

/// A group's overlay: its settings and, once a link exists, the hash of its token.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overlay {
    pub settings: OverlaySettings,
    pub token_hash: Option<OverlayTokenHash>,
}

/// The secret in an overlay link. Shown once when made; only its hash is kept.
#[derive(Clone)]
pub struct OverlayToken(String);

impl OverlayToken {
    /// 244 random bits from two v4 UUIDs, as 64 hex characters (URL-safe).
    #[must_use]
    pub fn generate() -> Self {
        Self(format!(
            "{}{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        ))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn hash(&self) -> OverlayTokenHash {
        OverlayTokenHash::of(&self.0)
    }
}

impl std::fmt::Debug for OverlayToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OverlayToken(..)")
    }
}

/// SHA-256 of a token, in lowercase hex. Plain SHA-256 is enough because the
/// token is random, not chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayTokenHash(String);

impl OverlayTokenHash {
    #[must_use]
    pub fn of(token: &str) -> Self {
        let mut hex = String::with_capacity(64);
        for byte in Sha256::digest(token.as_bytes()) {
            write!(hex, "{byte:02x}").expect("writing to a String");
        }
        Self(hex)
    }

    /// Rebuilds a hash read back from storage.
    #[must_use]
    pub fn from_stored(hex: String) -> Self {
        Self(hex)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_is_one_to_ten() {
        assert_eq!(OverlayDepth::new(0), Err(GroupError::InvalidOverlayDepth));
        assert!(OverlayDepth::new(11).is_err());
        assert_eq!(OverlayDepth::new(1).unwrap().get(), 1);
        assert_eq!(OverlayDepth::new(10).unwrap().get(), 10);
    }

    #[test]
    fn defaults_are_three_horizontal_with_prices() {
        let s = OverlaySettings::default();
        assert_eq!(s.depth.get(), 3);
        assert_eq!(s.layout, OverlayLayout::Horizontal);
        assert!(s.show_prices);
    }

    #[test]
    fn layout_round_trips_and_rejects_unknown() {
        for l in [OverlayLayout::Horizontal, OverlayLayout::Vertical] {
            assert_eq!(l.to_string().parse::<OverlayLayout>().unwrap(), l);
        }
        assert!("diagonal".parse::<OverlayLayout>().is_err());
    }

    #[test]
    fn tokens_are_long_unique_url_safe_and_hash_stably() {
        let (a, b) = (OverlayToken::generate(), OverlayToken::generate());
        assert_ne!(a.hash(), b.hash());
        assert!(a.as_str().len() >= 43, "at least 128 bits");
        assert!(a.as_str().bytes().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(a.hash(), OverlayTokenHash::of(a.as_str()));
        assert_ne!(a.hash(), b.hash());
        assert_eq!(a.hash().as_str().len(), 64);
        assert!(!a.hash().as_str().contains(a.as_str()));
        assert_eq!(
            OverlayTokenHash::of("abc").as_str(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn token_debug_hides_the_secret() {
        let t = OverlayToken::generate();
        let shown = format!("{t:?}");
        assert!(!shown.contains(t.as_str()));
        assert!(!shown.contains(&t.as_str()[..8]));
        assert_eq!(shown, "OverlayToken(..)");
    }

    #[test]
    fn stored_hash_round_trips() {
        let h = OverlayTokenHash::of("abc");
        assert_eq!(OverlayTokenHash::from_stored(h.as_str().to_owned()), h);
        assert_eq!(
            OverlayTokenHash::from_stored("deadbeef".into()).as_str(),
            "deadbeef"
        );
    }

    #[test]
    fn overlay_defaults_have_no_link() {
        assert!(Overlay::default().token_hash.is_none());
        assert_eq!(Overlay::default().settings, OverlaySettings::default());
    }

    #[test]
    fn layout_displays_as_lowercase_word() {
        assert_eq!(OverlayLayout::Horizontal.to_string(), "horizontal");
        assert_eq!(OverlayLayout::Vertical.to_string(), "vertical");
    }
}
