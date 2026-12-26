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

    use poe_queue_domain::group::entity::Group;
    use poe_queue_domain::item::entity::{PoeItem, PoeItemRecord};
    use poe_queue_domain::item::value::Price;
    use poe_queue_domain::queue::aggregate::GroupQueue;
    use poe_queue_domain::queue::value::{Destination, EntryDetails};

    use crate::port::outbound::catalogue_history::CatalogueHistory;
    use crate::port::outbound::group_repo::GroupRepository;
    use crate::port::outbound::item_repo::ItemRepository;
    use crate::port::outbound::pricing::PricingError;
    use crate::port::outbound::queue_repo::QueueRepository;
    use crate::port::outbound::tracked_search_repo::TrackedSearchRepository;
    use crate::port::outbound::tracker::{
        BatchOutcome, ClientKey, LatestPrices, TrackedSearch, TrackerQuery, TrackerStatus,
        ViewReport,
    };
    use crate::testing::{MemGroups, MemItems, MemQueues, MemTrackedSearches};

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

    #[test]
    fn a_price_exactly_twice_the_window_old_is_no_base() {
        let at = now();
        let points = [
            HistoryPoint {
                at: at - Duration::hours(48),
                ..priced(0, 100.0)
            },
            HistoryPoint {
                at,
                ..priced(0, 110.0)
            },
        ];
        assert_eq!(change_over(&points, Duration::hours(24), at), None);
    }

    #[test]
    fn only_an_unknown_search_has_its_own_note() {
        assert_eq!(
            note_for(&TrackerError::NotFound),
            HistoryNote::UnknownSearch
        );
        assert_eq!(
            note_for(&TrackerError::Unavailable("down".into())),
            HistoryNote::Unavailable
        );
    }

    type Asked = (Timestamp, Timestamp, PriceUnit);

    /// Answers every history read with the same points and records what was asked.
    struct Tracker {
        points: Vec<HistoryPoint>,
        asked: Mutex<Vec<Asked>>,
    }

    impl Tracker {
        fn new(points: Vec<HistoryPoint>) -> Arc<Self> {
            Arc::new(Self {
                points,
                asked: Mutex::new(Vec::new()),
            })
        }

        fn asked(&self) -> Vec<Asked> {
            self.asked.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl PriceTracker for Tracker {
        async fn register(
            &self,
            _: &TrackerQuery,
            _: Option<&ClientKey>,
        ) -> Result<TrackedSearch, TrackerError> {
            unreachable!()
        }
        async fn register_batch(
            &self,
            _: &[TrackerQuery],
        ) -> Result<Vec<BatchOutcome>, TrackerError> {
            unreachable!()
        }
        async fn latest_many(
            &self,
            _: &[TrackerId],
            _: PriceUnit,
        ) -> Result<LatestPrices, TrackerError> {
            unreachable!()
        }
        async fn history(
            &self,
            _: &TrackerId,
            from: Timestamp,
            to: Timestamp,
            resolution: Resolution,
            unit: PriceUnit,
        ) -> Result<History, TrackerError> {
            self.asked.lock().unwrap().push((from, to, unit));
            Ok(History {
                currency: "exalted".into(),
                resolution,
                points: self.points.clone(),
            })
        }
        async fn status(&self) -> Result<TrackerStatus, TrackerError> {
            unreachable!()
        }
        async fn report_views(&self, _: &[ViewReport]) -> Result<u32, TrackerError> {
            unreachable!()
        }
        async fn report_keepalives(&self, _: &[ViewReport]) -> Result<u32, TrackerError> {
            unreachable!()
        }
    }

    /// Answers with these points and records the `since` it was asked for.
    struct Scout {
        points: Vec<CataloguePoint>,
        since: Mutex<Vec<Timestamp>>,
    }

    #[async_trait]
    impl CatalogueHistory for Scout {
        async fn history(
            &self,
            _: &League,
            _: i64,
            since: Timestamp,
        ) -> Result<Vec<CataloguePoint>, PricingError> {
            self.since.lock().unwrap().push(since);
            Ok(self.points.clone())
        }
    }

    struct Rig {
        uc: PriceHistoryUseCase,
        searches: Arc<MemTrackedSearches>,
        queues: Arc<MemQueues>,
        group: GroupId,
        owner: UserId,
    }

    async fn rig_with(
        tracker: Option<Arc<dyn PriceTracker>>,
        scout: Arc<Scout>,
        items: Arc<MemItems>,
    ) -> Rig {
        let owner = UserId::new();
        let group = Group::create("G", owner.clone(), League::standard()).unwrap();
        let groups = Arc::new(MemGroups::default());
        groups.create(&group).await.unwrap();
        let searches = Arc::new(MemTrackedSearches::default());
        let queues = Arc::new(MemQueues::default());
        let uc = PriceHistoryUseCase::new(
            groups,
            queues.clone(),
            items,
            searches.clone(),
            tracker,
            None,
            CachedCatalogueHistory::new(scout),
        );
        Rig {
            uc,
            searches,
            queues,
            group: group.id().clone(),
            owner,
        }
    }

    async fn rig(tracker: Option<Arc<dyn PriceTracker>>, scout: Arc<Scout>) -> Rig {
        rig_with(tracker, scout, Arc::default()).await
    }

    fn no_scout() -> Arc<Scout> {
        Arc::new(Scout {
            points: Vec::new(),
            since: Mutex::new(Vec::new()),
        })
    }

    fn tracker_id(n: u32) -> TrackerId {
        TrackerId::parse(&format!("{n:032x}")).unwrap()
    }

    async fn add_entry(rig: &Rig, name: &str) -> QueueItemId {
        let mut queue = GroupQueue::load(rig.group.clone(), vec![]);
        let details = EntryDetails::new(Some(name), None, None).unwrap();
        queue
            .add(None, rig.owner.clone(), details, Destination::Queue)
            .unwrap();
        rig.queues.save(&queue).await.unwrap();
        queue.entries().iter().next().unwrap().id().clone()
    }

    const LONG_AGO: StdDuration = StdDuration::from_secs(61);

    fn age(rig: &Rig, id: &TrackerId, range: HistoryRange, divine: bool) {
        let mut cache = rig.uc.cache.lock().unwrap();
        let (when, _) = cache.get_mut(&(id.clone(), range, divine)).unwrap();
        *when = when.checked_sub(LONG_AGO).unwrap();
    }

    #[tokio::test]
    async fn a_read_is_reused_while_fresh_and_asked_again_once_stale() {
        let tracker = Tracker::new(vec![priced(0, 5.0)]);
        let rig = rig(Some(tracker.clone()), no_scout()).await;
        let id = tracker_id(1);
        let ask = |unit| {
            rig.uc
                .read(tracker.as_ref(), &id, HistoryRange::Week, unit, now())
        };
        ask(PriceUnit::Base).await.unwrap();
        ask(PriceUnit::Base).await.unwrap();
        assert_eq!(tracker.asked().len(), 1);
        ask(PriceUnit::Divine).await.unwrap();
        assert_eq!(tracker.asked().len(), 2, "each unit is its own read");

        age(&rig, &id, HistoryRange::Week, false);
        ask(PriceUnit::Base).await.unwrap();
        assert_eq!(tracker.asked().len(), 3);
    }

    #[tokio::test]
    async fn a_read_asks_for_the_days_before_now_that_its_range_shows() {
        let tracker = Tracker::new(vec![]);
        let rig = rig(Some(tracker.clone()), no_scout()).await;
        let id = tracker_id(1);
        let at = now();
        for (range, days) in [(HistoryRange::Week, 8), (HistoryRange::All, 120)] {
            rig.uc
                .read(tracker.as_ref(), &id, range, PriceUnit::Base, at)
                .await
                .unwrap();
            let (from, to, _) = *tracker.asked().last().unwrap();
            assert_eq!((from, to), (at - Duration::days(days), at));
        }
    }

    fn fill(rig: &Rig, fresh: usize, stale: usize) {
        let (fresh, stale) = (u32::try_from(fresh).unwrap(), u32::try_from(stale).unwrap());
        let mut cache = rig.uc.cache.lock().unwrap();
        let answer = Ok(History {
            currency: "exalted".into(),
            resolution: Resolution::Hour,
            points: vec![],
        });
        for n in 0..fresh + stale {
            let ago = if n < stale {
                LONG_AGO
            } else {
                StdDuration::ZERO
            };
            let when = Instant::now().checked_sub(ago).unwrap();
            cache.insert(
                (tracker_id(n + 100), HistoryRange::Week, false),
                (when, answer.clone()),
            );
        }
    }

    #[tokio::test]
    async fn a_full_cache_drops_its_stale_reads_and_keeps_the_fresh_ones() {
        let tracker = Tracker::new(vec![]);
        let rig = rig(Some(tracker.clone()), no_scout()).await;
        fill(&rig, CACHE_LIMIT - 100, 100);
        let id = tracker_id(1);
        rig.uc
            .read(
                tracker.as_ref(),
                &id,
                HistoryRange::Week,
                PriceUnit::Base,
                now(),
            )
            .await
            .unwrap();
        let cache = rig.uc.cache.lock().unwrap();
        assert_eq!(cache.len(), CACHE_LIMIT - 100 + 1);
        assert!(cache.contains_key(&(tracker_id(200), HistoryRange::Week, false)));
        assert!(!cache.contains_key(&(tracker_id(100), HistoryRange::Week, false)));
    }

    #[tokio::test]
    async fn a_cache_full_of_fresh_reads_starts_over_with_the_new_one() {
        let tracker = Tracker::new(vec![]);
        let rig = rig(Some(tracker.clone()), no_scout()).await;
        fill(&rig, CACHE_LIMIT, 0);
        let id = tracker_id(1);
        rig.uc
            .read(
                tracker.as_ref(),
                &id,
                HistoryRange::Week,
                PriceUnit::Base,
                now(),
            )
            .await
            .unwrap();
        let cache = rig.uc.cache.lock().unwrap();
        assert_eq!(cache.len(), 1);
        assert!(cache.contains_key(&(id, HistoryRange::Week, false)));
    }

    #[tokio::test]
    async fn the_tracked_search_of_a_key_is_found() {
        let rig = rig(None, no_scout()).await;
        let key = ("Standard".to_string(), "abc".to_string());
        assert_eq!(rig.uc.tracker_id(SearchKind::Gem, &key).await, None);
        rig.searches
            .save(SearchKind::Gem, &key, &tracker_id(7), now())
            .await
            .unwrap();
        assert_eq!(
            rig.uc.tracker_id(SearchKind::Gem, &key).await,
            Some(tracker_id(7))
        );
        assert_eq!(rig.uc.tracker_id(SearchKind::Link, &key).await, None);
    }

    async fn catalogue_rig(points: Vec<CataloguePoint>) -> (Rig, Arc<Scout>, PoeItemId) {
        let scout = Arc::new(Scout {
            points,
            since: Mutex::new(Vec::new()),
        });
        let item = PoeItem::reconstitute(PoeItemRecord {
            id: PoeItemId::new(),
            api_id: "x".into(),
            name: "X".into(),
            base_type: None,
            category: "currency".into(),
            icon_url: String::new(),
            current_price: Some(Price::exalted(2.0)),
            is_currency: true,
            last_price_update: Some(now()),
            cached_at: now(),
            catalogue_id: Some(7),
        });
        let id = item.id().clone();
        let items = Arc::new(MemItems::default());
        items
            .upsert_catalogue(&League::standard(), &[item])
            .await
            .unwrap();
        let rig = rig_with(None, scout.clone(), items).await;
        (rig, scout, id)
    }

    fn blank() -> EntryHistory {
        EntryHistory {
            points: Vec::new(),
            unit: PriceUnit::Base,
            change_24h: None,
            change_7d: None,
            source: HistorySource::Catalogue,
            chartable: true,
            has_history: false,
            note: None,
            entry_name: "X".into(),
        }
    }

    #[tokio::test]
    async fn a_catalogue_entry_shows_the_points_the_source_has() {
        let (rig, scout, item) = catalogue_rig(vec![scout(0, 4.0)]).await;
        let mut shown = blank();
        let at = now();
        rig.uc
            .fill_from_catalogue(
                &mut shown,
                &League::standard(),
                &item,
                HistoryRange::Week,
                at,
            )
            .await
            .unwrap();
        assert!(shown.has_history);
        assert_eq!(shown.points.len(), 1);
        assert_eq!(shown.note, None);
        assert_eq!(scout.since.lock().unwrap()[0], at - Duration::days(8));

        let (rig, scout, item) = catalogue_rig(vec![]).await;
        let mut shown = blank();
        rig.uc
            .fill_from_catalogue(
                &mut shown,
                &League::standard(),
                &item,
                HistoryRange::All,
                at,
            )
            .await
            .unwrap();
        assert!(!shown.has_history);
        assert_eq!(scout.since.lock().unwrap()[0], at - Duration::days(120));
    }

    #[tokio::test]
    async fn only_a_viewer_who_may_see_the_group_gets_its_history() {
        let rig = rig(None, no_scout()).await;
        let entry = add_entry(&rig, "Plain").await;
        let owner = rig.owner.clone();
        let seen = rig
            .uc
            .entry_history(Some(&owner), &rig.group, &entry, HistoryRange::Week)
            .await
            .unwrap();
        assert_eq!(seen.entry_name, "Plain");
        assert!(!seen.chartable);
        let stranger = UserId::new();
        for viewer in [Some(&stranger), None] {
            let denied = rig
                .uc
                .entry_history(viewer, &rig.group, &entry, HistoryRange::Week)
                .await;
            assert!(matches!(denied, Err(QueueServiceError::GroupNotFound)));
        }
    }

    #[tokio::test]
    async fn a_gem_entry_has_history_only_when_the_tracker_has_points() {
        for (points, has_history) in [(vec![priced(1, 5.0)], true), (vec![], false)] {
            let tracker = Tracker::new(points);
            let rig = rig(Some(tracker), no_scout()).await;
            let entry = add_entry(&rig, "Spark 21/20").await;
            let target = GemTarget::from_entry_name("Spark 21/20").unwrap();
            rig.searches
                .save(
                    SearchKind::Gem,
                    &gem_key(&League::standard(), &target),
                    &tracker_id(3),
                    now(),
                )
                .await
                .unwrap();
            let owner = rig.owner.clone();
            let shown = rig
                .uc
                .entry_history(Some(&owner), &rig.group, &entry, HistoryRange::Week)
                .await
                .unwrap();
            assert_eq!(shown.has_history, has_history);
            assert_eq!(shown.source, HistorySource::Gem);
        }
    }
}

#[cfg(test)]
mod fuzz_tests;
