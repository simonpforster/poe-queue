use async_trait::async_trait;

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
    /// Fetch every priced item for the configured league.
    async fn fetch_catalogue(&self) -> Result<Vec<ExternalPricedItem>, PricingError>;
}
