//! The price history of the price an entry shows: its trade search's, read
//! from the tracker (ADR 0018), else its catalogue item's, read from `PoE2`
//! Scout (ADR 0020), else a 21/20 gem's buy price, read from the tracker. Nothing is
//! stored here, and nothing stands in when a source has none.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration as StdDuration, Instant};

use async_trait::async_trait;
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::item::value::{MOST_SHOWN_EXALTED, PoeItemId};
use poe_queue_domain::queue::error::QueueError;
use poe_queue_domain::queue::value::QueueItemId;
use poe_queue_domain::time::{Duration, Timestamp, now, to_unix_seconds};
use poe_queue_domain::trade::TradeSearchLink;
use poe_queue_domain::user::value::UserId;

use poe_queue_domain::league::League;

use crate::port::inbound::price_history::{
    EntryHistory, HistoryNote, HistoryRange, HistorySource, ViewPriceHistory,
};
use crate::port::inbound::queue::QueueServiceError;
use crate::port::outbound::catalogue_history::CataloguePoint;
use crate::port::outbound::group_repo::GroupRepository;
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::tracked_search_repo::{SearchKey, SearchKind, TrackedSearchRepository};
use crate::port::outbound::tracker::{
    History, HistoryPoint, PriceTracker, PriceUnit, Resolution, TrackedOutcome, TrackerError,
    TrackerId,
};
use crate::usecase::catalogue_history::CachedCatalogueHistory;
use crate::usecase::item::divine_rate;
use crate::usecase::tracked_gem::key as gem_key;
use crate::usecase::view_reporter::{ViewReporter, link_key};

const UNKNOWN_ENTRY: &str = "Unknown item";

/// The card shows a week; the extra day finds a point a week old to compare
/// with. Hourly buckets: 192 of them.
const CARD_DAYS: i64 = 8;
const CARD_RESOLUTION: Resolution = Resolution::Hour;
/// The detail page reaches back about a league (four months) in 6 hour
/// buckets: 480 of the tracker's 1,500 at most.
pub const DETAIL_DAYS: i64 = 120;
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
    catalogue: CachedCatalogueHistory,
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
        catalogue: CachedCatalogueHistory,
    ) -> Self {
        Self {
            groups,
            queues,
            items,
            searches,
            tracker,
            views,
            catalogue,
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

    /// The history of the entry's catalogue item in the group's league.
    async fn fill_from_catalogue(
        &self,
        shown: &mut EntryHistory,
        league: &League,
        item: &PoeItemId,
        range: HistoryRange,
        at: Timestamp,
    ) -> Result<(), QueueServiceError> {
        let Some(catalogue_id) = self
            .items
            .find_by_id(item)
            .await?
            .and_then(|i| i.catalogue_id())
        else {
            shown.note = Some(HistoryNote::NoCatalogueId);
            return Ok(());
        };
        let days = match range {
            HistoryRange::Week => CARD_DAYS,
            HistoryRange::All => DETAIL_DAYS,
        };
        let Some(read) = self
            .catalogue
            .read(league, catalogue_id, range, at - Duration::days(days))
            .await
        else {
            shown.note = Some(HistoryNote::CatalogueUnavailable);
            return Ok(());
        };
        let rate = divine_rate(self.items.as_ref(), league).await?;
        let (points, unit) = catalogue_points(&read, rate);
        shown.has_history = !points.is_empty();
        shown.unit = unit;
        shown.change_24h = change_over(&points, Duration::hours(24), at);
        shown.change_7d = change_over(&points, Duration::days(7), at);
        shown.points = match range {
            HistoryRange::Week => within(points, 7, at),
            HistoryRange::All => points,
        };
        Ok(())
    }

    async fn tracker_id(&self, kind: SearchKind, key: &SearchKey) -> Option<TrackerId> {
        match self.searches.find(kind, std::slice::from_ref(key)).await {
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

/// Below this a price is noise, and dividing by it makes a change infinite.
const SMALLEST_SHOWN: f64 = 1e-9;

/// The prices the chart draws; an absurd one is no price.
fn valid(m: f64) -> bool {
    (SMALLEST_SHOWN..=MOST_SHOWN_EXALTED).contains(&m)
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

/// A catalogue history as chart points, in divine once the newest price is
/// worth one. The history has no rate of its own for each point, so the
/// league's current one stands in for all of them. The catalogue's quantity
/// is not a count of listings, so none is given.
fn catalogue_points(read: &[CataloguePoint], rate: Option<f64>) -> (Vec<HistoryPoint>, PriceUnit) {
    let divine = rate
        .zip(read.last())
        .is_some_and(|(rate, newest)| newest.price_exalted / rate >= 1.0);
    let (rate, unit) = match rate {
        Some(rate) if divine => (rate, PriceUnit::Divine),
        _ => (1.0, PriceUnit::Base),
    };
    let points = read
        .iter()
        .map(|p| {
            let price = p.price_exalted / rate;
            HistoryPoint {
                at: p.at,
                median: Some(price),
                low: Some(price),
                high: Some(price),
                total: 0,
                outcome: TrackedOutcome::Priced,
            }
        })
        .collect();
    (points, unit)
}

/// Which price an entry's chart is of, in the board's order: its trade
/// search's, else its catalogue item's, else its 21/20 gem's.
fn source_of(has_search: bool, has_item: bool, has_gem: bool) -> Option<HistorySource> {
    if has_search {
        Some(HistorySource::Trade)
    } else if has_item {
        Some(HistorySource::Catalogue)
    } else if has_gem {
        Some(HistorySource::Gem)
    } else {
        None
    }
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
        let link = entry
            .trade_link()
            .and_then(|url| TradeSearchLink::parse(url).ok());
        let gem = entry.custom_name().and_then(GemTarget::from_entry_name);
        let source = source_of(link.is_some(), entry.poe_item_id().is_some(), gem.is_some());
        let mut shown = EntryHistory {
            points: Vec::new(),
            unit: PriceUnit::Base,
            change_24h: None,
            change_7d: None,
            source: source.unwrap_or(HistorySource::Trade),
            chartable: source.is_some(),
            has_history: false,
            note: None,
            entry_name,
        };
        if let (HistorySource::Catalogue, Some(item)) = (shown.source, entry.poe_item_id()) {
            self.fill_from_catalogue(&mut shown, found.league(), item, range, now())
                .await?;
            return Ok(shown);
        }
        let (kind, key) = match (&link, &gem) {
            (Some(link), _) => (SearchKind::Link, link_key(link)),
            (None, Some(gem)) => (SearchKind::Gem, gem_key(found.league(), gem)),
            (None, None) => return Ok(shown),
        };
        let Some(tracker) = &self.tracker else {
            shown.note = Some(HistoryNote::NoTracker);
            return Ok(shown);
        };
        let Some(id) = self.tracker_id(kind, &key).await else {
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

    fn scout(hours_ago: i64, price_exalted: f64) -> CataloguePoint {
        CataloguePoint {
            at: now() - Duration::hours(hours_ago),
            price_exalted,
        }
    }

    #[test]
    fn a_trade_link_is_charted_first_then_a_catalogue_item_then_a_gem() {
        assert_eq!(source_of(true, true, true), Some(HistorySource::Trade));
        assert_eq!(source_of(true, false, false), Some(HistorySource::Trade));
        assert_eq!(source_of(false, true, true), Some(HistorySource::Catalogue));
        assert_eq!(
            source_of(false, true, false),
            Some(HistorySource::Catalogue)
        );
        assert_eq!(source_of(false, false, true), Some(HistorySource::Gem));
        assert_eq!(source_of(false, false, false), None);
    }

    #[test]
    fn a_catalogue_price_under_a_divine_stays_in_exalted() {
        let read = [scout(2, 100.0), scout(0, 299.0)];
        let (points, unit) = catalogue_points(&read, Some(300.0));
        assert_eq!(unit, PriceUnit::Base);
        assert_eq!(points.len(), 2);
        assert_eq!(points[1].median, Some(299.0));
        assert!(points.iter().all(|p| p.outcome == TrackedOutcome::Priced));
    }

    #[test]
    fn a_catalogue_price_of_a_divine_switches_every_point_at_todays_rate() {
        let read = [scout(2, 150.0), scout(0, 600.0)];
        let (points, unit) = catalogue_points(&read, Some(300.0));
        assert_eq!(unit, PriceUnit::Divine);
        assert_eq!(points[0].median, Some(0.5));
        assert_eq!(points[1].median, Some(2.0));
    }

    #[test]
    fn without_a_divine_rate_a_catalogue_history_stays_in_exalted() {
        let (points, unit) = catalogue_points(&[scout(0, 600.0)], None);
        assert_eq!((unit, points[0].median), (PriceUnit::Base, Some(600.0)));
        assert_eq!(catalogue_points(&[], Some(300.0)).0.len(), 0);
    }

    #[test]
    fn a_catalogue_history_has_the_same_changes_as_a_trade_one() {
        let read: Vec<_> = (0..=200)
            .rev()
            .map(|h| {
                scout(
                    h,
                    100.0 + 100.0 / 200.0 * f64::from(i32::try_from(200 - h).unwrap()),
                )
            })
            .collect();
        let (points, _) = catalogue_points(&read, None);
        let day = change_over(&points, Duration::hours(24), now()).unwrap();
        assert!(day > 0.0);
        assert!(change_over(&points, Duration::days(7), now()).is_some());
    }
}

#[cfg(test)]
mod fuzz_tests;
