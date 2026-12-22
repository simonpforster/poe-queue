use async_trait::async_trait;
use poe_queue_domain::league::League;
use poe_queue_domain::time::Timestamp;
use poe_queue_domain::trade::TradeSearchLink;

use super::RepoError;
use super::trade::TradeListing;
use super::trade_link_price_repo::LinkSearchOutcome;

/// What a series of prices is a history of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PriceSource {
    /// A trade site search (ADR 0012).
    TradeLink,
}

impl PriceSource {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TradeLink => "trade_link",
        }
    }
}

/// One history: a source's subject in a league.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SeriesKey {
    pub source: PriceSource,
    pub league: League,
    /// The search id for a trade link.
    pub subject: String,
}

impl SeriesKey {
    #[must_use]
    pub fn trade_link(link: &TradeSearchLink) -> Self {
        Self {
            source: PriceSource::TradeLink,
            league: link.league().clone(),
            subject: link.search_id().to_string(),
        }
    }
}

/// A search's price at one moment (ADR 0016).
#[derive(Debug, Clone, PartialEq)]
pub struct PricePoint {
    pub series: SeriesKey,
    pub recorded_at: Timestamp,
    pub outcome: LinkSearchOutcome,
    /// Median of the 5 cheapest asking prices; set only when priced.
    pub median_exalted: Option<f64>,
    pub cheapest_exalted: Option<f64>,
    /// All results the search found, not only those fetched.
    pub total: u32,
    /// The league's divine rate in exalted then, when it had one.
    pub divine_exalted: Option<f64>,
    /// The listings the median came from, as the sellers priced them.
    pub asks: Vec<TradeListing>,
}

/// Append-only history of prices.
#[async_trait]
pub trait PriceHistoryRepository: Send + Sync {
    /// Add a point, creating its series if needed. A second point of the
    /// same series in the same second is dropped.
    async fn record(&self, point: &PricePoint) -> Result<(), RepoError>;
    /// The series' newest point, if it has any.
    async fn latest(&self, key: &SeriesKey) -> Result<Option<PricePoint>, RepoError>;
    /// The series' points from `since` on, oldest first.
    async fn series(&self, key: &SeriesKey, since: Timestamp)
    -> Result<Vec<PricePoint>, RepoError>;
}
