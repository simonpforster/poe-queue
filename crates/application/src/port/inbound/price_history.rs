//! The price history of an entry: its trade search's, read from the tracker
//! (ADR 0018), else its catalogue item's, read from `PoE2` Scout (ADR 0020),
//! else a 21/20 gem's buy price, read from the tracker.

use async_trait::async_trait;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::queue::value::QueueItemId;
use poe_queue_domain::user::value::UserId;

use super::queue::QueueServiceError;
use crate::port::outbound::tracker::{HistoryPoint, PriceUnit};

/// How far back a chart reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HistoryRange {
    /// The last 7 days, for the card.
    Week,
    /// Everything kept, for the detail view.
    All,
}

/// Where an entry's history comes from: the price the entry shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistorySource {
    /// Its trade link's search, from the tracker.
    Trade,
    /// Its catalogue item, from `PoE2` Scout.
    Catalogue,
    /// A 21/20 gem's buy price: its search, from the tracker.
    Gem,
}

/// Why an entry with something to chart has no history to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HistoryNote {
    /// `TRACKER_URL=off`.
    NoTracker,
    /// The tracker hasn't been given the link yet, or refused it.
    NotTracked,
    /// The tracker doesn't know the search.
    UnknownSearch,
    /// The tracker didn't answer, or answered something unusable.
    Unavailable,
    /// `PoE2` Scout hasn't told us the item's id yet (the catalogue refresh
    /// fills it in), so its history can't be asked for.
    NoCatalogueId,
    /// `PoE2` Scout didn't answer, or answered something unusable.
    CatalogueUnavailable,
}

/// What an entry's chart is drawn from.
#[derive(Debug, Clone, PartialEq)]
pub struct EntryHistory {
    /// Oldest first; empty when the entry has no trade search or it has no
    /// history yet.
    pub points: Vec<HistoryPoint>,
    /// What the points' prices are in: divine once the price is worth one,
    /// else exalted. A catalogue item's points are all at the league's
    /// current rate.
    pub unit: PriceUnit,
    /// Change of the median over the last 24 hours and 7 days, as a
    /// fraction (0.1 is up 10%); `None` without a priced point that old.
    pub change_24h: Option<f64>,
    pub change_7d: Option<f64>,
    pub source: HistorySource,
    /// The entry has something to chart: a trade link that is a trade
    /// search, a catalogue item, or a 21/20 gem.
    pub chartable: bool,
    /// The source has history, though maybe none in the range asked for.
    pub has_history: bool,
    /// Why there is no history, for an entry with none to show.
    pub note: Option<HistoryNote>,
    /// The name the board shows for the entry.
    pub entry_name: String,
}

#[async_trait]
pub trait ViewPriceHistory: Send + Sync {
    /// The history of the price the entry shows (its trade search, else its
    /// catalogue item), for anyone who may see the
    /// group (the same rule as the group page).
    ///
    /// # Errors
    ///
    /// [`QueueServiceError::GroupNotFound`] when the group is missing or the
    /// viewer may not see it, and a not-found queue error for a missing entry.
    async fn entry_history(
        &self,
        viewer: Option<&UserId>,
        group: &GroupId,
        entry: &QueueItemId,
        range: HistoryRange,
    ) -> Result<EntryHistory, QueueServiceError>;
}
