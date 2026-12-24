use async_trait::async_trait;
use poe_queue_domain::league::League;

/// An item and its price as reported by an external source, already translated
/// out of the source's own API shape (ADR 0003 anti-corruption layer).
#[derive(Debug, Clone, PartialEq)]
pub struct ExternalPricedItem {
    /// Stable key across refreshes, e.g. `divine` or `unique/Headhunter Heavy Belt`.
    pub api_id: String,
    pub name: String,
    pub base_type: Option<String>,
    pub category: String,
    /// Empty when the source has no icon.
    pub icon_url: String,
    /// Price in Exalted Orbs; `None` when the source has no price.
    pub price_exalted: Option<f64>,
    /// Stackable items (currency, runes, gems…) rather than uniques.
    pub is_currency: bool,
    /// The source's own id for the item, which its history is read by.
    pub catalogue_id: Option<i64>,
}

/// A league as the source names it.
#[derive(Debug, Clone, PartialEq)]
pub struct ExternalLeague {
    pub name: String,
    /// The running challenge leagues (softcore and hardcore).
    pub is_current: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum PricingError {
    #[error("pricing source unavailable: {0}")]
    Unavailable(String),
    #[error("unexpected response from pricing source: {0}")]
    InvalidResponse(String),
}

#[async_trait]
pub trait PricingService: Send + Sync {
    /// Every league the source prices, in its own order.
    async fn fetch_leagues(&self) -> Result<Vec<ExternalLeague>, PricingError>;
    /// Every priced item in `league`.
    async fn fetch_catalogue(
        &self,
        league: &League,
    ) -> Result<Vec<ExternalPricedItem>, PricingError>;
}
