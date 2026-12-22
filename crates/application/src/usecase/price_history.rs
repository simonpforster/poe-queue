//! Charts of an entry's trade search prices (ADR 0016).

use std::sync::Arc;

use async_trait::async_trait;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::queue::error::QueueError;
use poe_queue_domain::queue::value::QueueItemId;
use poe_queue_domain::time::{Duration, Timestamp, from_unix_seconds, now};
use poe_queue_domain::trade::TradeSearchLink;
use poe_queue_domain::user::value::UserId;

use crate::port::inbound::price_history::{EntryHistory, HistoryRange, ViewPriceHistory};
use crate::port::inbound::queue::QueueServiceError;
use crate::port::outbound::RepoError;
use crate::port::outbound::group_repo::GroupRepository;
use crate::port::outbound::price_history_repo::{PriceHistoryRepository, PricePoint, SeriesKey};
use crate::port::outbound::queue_repo::QueueRepository;

pub struct PriceHistoryUseCase {
    groups: Arc<dyn GroupRepository>,
    queues: Arc<dyn QueueRepository>,
    history: Arc<dyn PriceHistoryRepository>,
}

impl PriceHistoryUseCase {
    pub fn new(
        groups: Arc<dyn GroupRepository>,
        queues: Arc<dyn QueueRepository>,
        history: Arc<dyn PriceHistoryRepository>,
    ) -> Self {
        Self {
            groups,
            queues,
            history,
        }
    }
}

fn internal(e: &RepoError) -> QueueServiceError {
    QueueServiceError::Internal(e.to_string())
}

/// The change from the newest point to the last priced one at least `window`
/// older, when the newest point is priced.
fn change_over(points: &[PricePoint], window: Duration) -> Option<f64> {
    let last = points.last()?;
    let latest = last.median_exalted.filter(|m| *m > 0.0)?;
    let cutoff = last.recorded_at - window;
    let before = points
        .iter()
        .rev()
        .find(|p| p.recorded_at <= cutoff && p.median_exalted.is_some_and(|m| m > 0.0))?
        .median_exalted?;
    Some((latest - before) / before)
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
            .await
            .map_err(|e| internal(&e))?
            .ok_or(QueueServiceError::GroupNotFound)?;
        if !found.access_for(viewer).can_view() {
            return Err(QueueServiceError::GroupNotFound);
        }
        let entry = self
            .queues
            .find_entry(group, entry)
            .await
            .map_err(|e| internal(&e))?
            .ok_or(QueueError::NotFound)?;
        let link = entry
            .trade_link()
            .and_then(|url| TradeSearchLink::parse(url).ok());
        let Some(link) = link else {
            return Ok(EntryHistory {
                points: Vec::new(),
                change_24h: None,
                change_7d: None,
                has_search: false,
            });
        };
        let at = now();
        // The 7 day change needs a point older than a week, so look back
        // further than the week the card draws.
        let since = match range {
            HistoryRange::Week => at - Duration::days(30),
            HistoryRange::All => epoch(),
        };
        let mut points = self
            .history
            .series(&SeriesKey::trade_link(&link), since)
            .await
            .map_err(|e| internal(&e))?;
        let (change_24h, change_7d) = (
            change_over(&points, Duration::hours(24)),
            change_over(&points, Duration::days(7)),
        );
        if range == HistoryRange::Week {
            points.retain(|p| p.recorded_at >= at - Duration::days(7));
        }
        Ok(EntryHistory {
            points,
            change_24h,
            change_7d,
            has_search: true,
        })
    }
}

fn epoch() -> Timestamp {
    from_unix_seconds(0).unwrap_or_else(|_| now())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::outbound::price_history_repo::PriceSource;
    use crate::port::outbound::trade_link_price_repo::LinkSearchOutcome;
    use poe_queue_domain::league::League;

    fn point(hours_ago: i64, median: Option<f64>, outcome: LinkSearchOutcome) -> PricePoint {
        PricePoint {
            series: SeriesKey {
                source: PriceSource::TradeLink,
                league: League::standard(),
                subject: "s".into(),
            },
            recorded_at: now() - Duration::hours(hours_ago),
            outcome,
            median_exalted: median,
            cheapest_exalted: median,
            total: 1,
            divine_exalted: None,
            asks: Vec::new(),
        }
    }

    fn priced(hours_ago: i64, median: f64) -> PricePoint {
        point(hours_ago, Some(median), LinkSearchOutcome::Priced)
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
        let day = change_over(&points, Duration::hours(24)).unwrap();
        assert!((day - (150.0 - 110.0) / 110.0).abs() < 1e-9);
        let week = change_over(&points, Duration::days(7)).unwrap();
        assert!((week - (150.0 - 80.0) / 80.0).abs() < 1e-9);
    }

    #[test]
    fn no_change_without_an_old_enough_or_a_current_price() {
        let fresh = [priced(2, 100.0), priced(0, 110.0)];
        assert_eq!(change_over(&fresh, Duration::hours(24)), None);
        let sold_out = [
            priced(30, 100.0),
            point(0, None, LinkSearchOutcome::NoListings),
        ];
        assert_eq!(change_over(&sold_out, Duration::hours(24)), None);
        assert_eq!(change_over(&[], Duration::hours(24)), None);
    }
}
