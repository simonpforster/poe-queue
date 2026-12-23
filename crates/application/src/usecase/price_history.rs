//! The price history of an entry's trade search, read from the tracker
//! (ADR 0018). Nothing is stored here, and nothing else stands in when the
//! tracker has none.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration as StdDuration, Instant};

use async_trait::async_trait;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::item::value::MOST_SHOWN_EXALTED;
use poe_queue_domain::queue::error::QueueError;
use poe_queue_domain::queue::value::QueueItemId;
use poe_queue_domain::time::{Duration, Timestamp, now, to_unix_seconds};
use poe_queue_domain::trade::TradeSearchLink;
use poe_queue_domain::user::value::UserId;

use crate::port::inbound::price_history::{
    EntryHistory, HistoryNote, HistoryRange, ViewPriceHistory,
};
use crate::port::inbound::queue::QueueServiceError;
use crate::port::outbound::group_repo::GroupRepository;
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::tracked_search_repo::{SearchKey, SearchKind, TrackedSearchRepository};
use crate::port::outbound::tracker::{
    History, HistoryPoint, PriceTracker, PriceUnit, Resolution, TrackedOutcome, TrackerError,
    TrackerId,
};
use crate::usecase::view_reporter::{ViewReporter, link_key};

const UNKNOWN_ENTRY: &str = "Unknown item";

/// The card shows a week; the extra day finds a point a week old to compare
/// with. Hourly buckets: 192 of them.
const CARD_DAYS: i64 = 8;
const CARD_RESOLUTION: Resolution = Resolution::Hour;
/// The detail page reaches back about a league (four months) in 6 hour
/// buckets: 480 of the tracker's 1,500 at most.
const DETAIL_DAYS: i64 = 120;
const DETAIL_RESOLUTION: Resolution = Resolution::Hours6;

/// How long a read of the tracker is reused, for failures as well, so a card
/// that opens on every board doesn't ask again and again.
const CACHE_TTL: StdDuration = StdDuration::from_secs(60);
const CACHE_LIMIT: usize = 256;
/// A read that takes longer is given up on: the page shows a note instead.
const READ_TIMEOUT: StdDuration = StdDuration::from_secs(8);

type CacheKey = (TrackerId, HistoryRange, bool);
type Cached = (Instant, Result<History, TrackerError>);

pub struct PriceHistoryUseCase {
    groups: Arc<dyn GroupRepository>,
    queues: Arc<dyn QueueRepository>,
    items: Arc<dyn ItemRepository>,
    searches: Arc<dyn TrackedSearchRepository>,
    /// `None` when `TRACKER_URL=off`.
    tracker: Option<Arc<dyn PriceTracker>>,
    /// `None` without a service token and a client key secret.
    views: Option<Arc<ViewReporter>>,
    cache: Mutex<HashMap<CacheKey, Cached>>,
}

impl PriceHistoryUseCase {
    pub fn new(
        groups: Arc<dyn GroupRepository>,
        queues: Arc<dyn QueueRepository>,
        items: Arc<dyn ItemRepository>,
        searches: Arc<dyn TrackedSearchRepository>,
        tracker: Option<Arc<dyn PriceTracker>>,
        views: Option<Arc<ViewReporter>>,
    ) -> Self {
        Self {
            groups,
            queues,
            items,
            searches,
            tracker,
            views,
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// The history of a search in one unit, from the cache while it is fresh.
    async fn read(
        &self,
        tracker: &dyn PriceTracker,
        id: &TrackerId,
        range: HistoryRange,
        unit: PriceUnit,
        at: Timestamp,
    ) -> Result<History, TrackerError> {
        let key = (id.clone(), range, unit == PriceUnit::Divine);
        {
            let cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some((when, result)) = cache.get(&key)
                && when.elapsed() < CACHE_TTL
            {
                return result.clone();
            }
        }
        let (days, resolution) = match range {
            HistoryRange::Week => (CARD_DAYS, CARD_RESOLUTION),
            HistoryRange::All => (DETAIL_DAYS, DETAIL_RESOLUTION),
        };
        let result = match tokio::time::timeout(
            READ_TIMEOUT,
            tracker.history(id, at - Duration::days(days), at, resolution, unit),
        )
        .await
        {
            Ok(r) => r,
            Err(_) => Err(TrackerError::Unavailable("timed out".into())),
        };
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.len() >= CACHE_LIMIT {
            cache.retain(|_, (when, _)| when.elapsed() < CACHE_TTL);
            if cache.len() >= CACHE_LIMIT {
                cache.clear();
            }
        }
        cache.insert(key, (Instant::now(), result.clone()));
        result
    }

    /// Divine once the newest price is worth one, else exalted.
    async fn read_in_best_unit(
        &self,
        tracker: &dyn PriceTracker,
        id: &TrackerId,
        range: HistoryRange,
        at: Timestamp,
    ) -> Result<(History, PriceUnit), TrackerError> {
        // Whichever read fails, the other still shows the history.
        let divine = self.read(tracker, id, range, PriceUnit::Divine, at).await;
        if let Ok(h) = &divine
            && worth_a_divine(h)
        {
            return Ok((divine?, PriceUnit::Divine));
        }
        match self.read(tracker, id, range, PriceUnit::Base, at).await {
            Ok(base) => Ok((base, PriceUnit::Base)),
            Err(e) => divine.map(|h| (h, PriceUnit::Divine)).map_err(|_| e),
        }
    }

    async fn tracker_id(&self, key: &SearchKey) -> Option<TrackerId> {
        match self
            .searches
            .find(SearchKind::Link, std::slice::from_ref(key))
            .await
        {
            Ok(found) => found.into_iter().next().map(|(_, id)| id),
            Err(e) => {
                tracing::warn!(error = %e, "could not look up the tracked search");
                None
            }
        }
    }
}

/// Whether the newest price is worth a divine or more.
fn worth_a_divine(history: &History) -> bool {
    history
        .points
        .iter()
        .rev()
        .find_map(|p| p.median.filter(|m| valid(*m)))
        .is_some_and(|m| m >= 1.0)
}

/// The prices the chart draws; an absurd one is no price.
fn valid(m: f64) -> bool {
    m > 0.0 && m <= MOST_SHOWN_EXALTED
}

/// The change from the newest bucket to the last priced one at least `window`
/// before `at`, and no more than twice `window`: a price older than that says
/// nothing of this window. Only for a newest bucket that is priced and within
/// `window` of `at`, so an old price isn't called a day's change.
fn change_over(points: &[HistoryPoint], window: Duration, at: Timestamp) -> Option<f64> {
    let last = points.last()?;
    let latest = last.median.filter(|m| valid(*m))?;
    if last.outcome != TrackedOutcome::Priced || last.at <= at - window {
        return None;
    }
    let before = points
        .iter()
        .rev()
        .find(|p| p.at <= at - window && p.median.is_some_and(valid))
        .filter(|p| p.at > at - window * 2)?
        .median?;
    Some((latest - before) / before)
}

/// Buckets that belong to the last `days`, for the card.
fn within(points: Vec<HistoryPoint>, days: i64, at: Timestamp) -> Vec<HistoryPoint> {
    let from = to_unix_seconds(at - Duration::days(days));
    points
        .into_iter()
        .filter(|p| to_unix_seconds(p.at) >= from)
        .collect()
}

fn note_for(e: &TrackerError) -> HistoryNote {
    match e {
        TrackerError::NotFound => HistoryNote::UnknownSearch,
        _ => HistoryNote::Unavailable,
    }
}

#[async_trait]
impl ViewPriceHistory for PriceHistoryUseCase {
    async fn entry_history(
        &self,
        viewer: Option<&UserId>,
        group: &GroupId,
        entry: &QueueItemId,
        range: HistoryRange,
    ) -> Result<EntryHistory, QueueServiceError> {
        let found = self
            .groups
            .find_by_id(group)
            .await?
            .ok_or(QueueServiceError::GroupNotFound)?;
        if !found.access_for(viewer).can_view() {
            return Err(QueueServiceError::GroupNotFound);
        }
        let entry = self
            .queues
            .find_entry(group, entry)
            .await?
            .ok_or(QueueError::NotFound)?;
        let entry_name = match (entry.custom_name(), entry.poe_item_id()) {
            (Some(name), _) => name.to_string(),
            (None, Some(id)) => self
                .items
                .find_by_id(id)
                .await?
                .map_or_else(|| UNKNOWN_ENTRY.to_string(), |i| i.name().to_string()),
            (None, None) => UNKNOWN_ENTRY.to_string(),
        };
        let mut shown = EntryHistory {
            points: Vec::new(),
            unit: PriceUnit::Base,
            change_24h: None,
            change_7d: None,
            has_search: false,
            has_history: false,
            note: None,
            entry_name,
        };
        let link = entry
            .trade_link()
            .and_then(|url| TradeSearchLink::parse(url).ok());
        let Some(link) = link else {
            return Ok(shown);
        };
        shown.has_search = true;
        let Some(tracker) = &self.tracker else {
            shown.note = Some(HistoryNote::NoTracker);
            return Ok(shown);
        };
        let key = link_key(&link);
        let Some(id) = self.tracker_id(&key).await else {
            shown.note = Some(HistoryNote::NotTracked);
            return Ok(shown);
        };
        // Someone looking at the history is demand for the search; queued
        // here, sent by the flush job, only after the access check.
        if let (Some(user), Some(views)) = (viewer, &self.views) {
            views.viewed(user, &key, &id);
        }
        let at = now();
        match self
            .read_in_best_unit(tracker.as_ref(), &id, range, at)
            .await
        {
            Ok((history, unit)) => {
                let points = history.points;
                shown.has_history = !points.is_empty();
                shown.unit = unit;
                shown.change_24h = change_over(&points, Duration::hours(24), at);
                shown.change_7d = change_over(&points, Duration::days(7), at);
                shown.points = match range {
                    HistoryRange::Week => within(points, 7, at),
                    HistoryRange::All => points,
                };
            }
            Err(e) => {
                tracing::debug!(error = %e, "no price history from the tracker");
                shown.note = Some(note_for(&e));
            }
        }
        Ok(shown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bucket(hours_ago: i64, median: Option<f64>, outcome: TrackedOutcome) -> HistoryPoint {
        HistoryPoint {
            at: now() - Duration::hours(hours_ago),
            median,
            low: median,
            high: median,
            total: 1,
            outcome,
        }
    }

    fn priced(hours_ago: i64, median: f64) -> HistoryPoint {
        bucket(hours_ago, Some(median), TrackedOutcome::Priced)
    }

    #[test]
    fn change_compares_with_the_last_priced_point_a_window_ago() {
        let points = [
            priced(200, 80.0),
            priced(30, 100.0),
            priced(25, 110.0),
            priced(2, 120.0),
            priced(0, 150.0),
        ];
        let day = change_over(&points, Duration::hours(24), now()).unwrap();
        assert!((day - (150.0 - 110.0) / 110.0).abs() < 1e-9);
        let week = change_over(&points, Duration::days(7), now()).unwrap();
        assert!((week - (150.0 - 80.0) / 80.0).abs() < 1e-9);
    }

    #[test]
    fn a_price_older_than_the_window_is_not_a_change_over_it() {
        let stale = [priced(100, 100.0), priced(30, 110.0)];
        assert_eq!(change_over(&stale, Duration::hours(24), now()), None);
    }

    #[test]
    fn no_change_without_an_old_enough_or_a_current_price() {
        let fresh = [priced(2, 100.0), priced(0, 110.0)];
        assert_eq!(change_over(&fresh, Duration::hours(24), now()), None);
        let sold_out = [
            priced(30, 100.0),
            bucket(0, None, TrackedOutcome::NoListings),
        ];
        assert_eq!(change_over(&sold_out, Duration::hours(24), now()), None);
        assert_eq!(change_over(&[], Duration::hours(24), now()), None);
    }

    #[test]
    fn a_base_price_far_older_than_the_window_is_no_base() {
        let points = [priced(100, 80.0), priced(0, 150.0)];
        assert_eq!(change_over(&points, Duration::hours(24), now()), None);
    }

    #[test]
    fn an_absurd_price_is_no_price() {
        let points = [priced(30, 100.0), priced(0, MOST_SHOWN_EXALTED * 2.0)];
        assert_eq!(change_over(&points, Duration::hours(24), now()), None);
    }

    #[test]
    fn the_card_keeps_only_its_week() {
        let points = vec![priced(200, 1.0), priced(167, 2.0), priced(1, 3.0)];
        let kept = within(points, 7, now());
        assert_eq!(kept.len(), 2);
    }
}
