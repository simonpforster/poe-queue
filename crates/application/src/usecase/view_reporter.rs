//! Tells the tracker which searches poe-queue's users look at, so those stay
//! refreshed (ADR 0018). It only queues: nothing here waits on the tracker
//! except [`ViewReporter::flush`], which a background job calls.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

use hmac::{Hmac, KeyInit, Mac};
use poe_queue_domain::time::{now, to_unix_seconds};
use poe_queue_domain::trade::TradeSearchLink;
use poe_queue_domain::user::value::UserId;
use sha2::Sha256;

use crate::port::outbound::tracked_search_repo::{SearchKey, SearchKind, TrackedSearchRepository};
use crate::port::outbound::tracker::{ClientKey, PriceTracker, TrackerId, ViewReport};

/// Reports waiting to go out, at most: when the tracker stays away, new ones
/// are dropped rather than kept without end.
const MOST_PENDING: usize = 20_000;

#[must_use]
pub fn link_key(link: &TradeSearchLink) -> SearchKey {
    (
        link.league().as_str().to_string(),
        link.search_id().to_string(),
    )
}

type Seen = HashSet<(ClientKey, TrackerId)>;

#[derive(Default)]
struct Queue {
    /// Days since the epoch (UTC) that `seen_*` are for.
    day: i64,
    seen_views: Seen,
    seen_keepalives: Seen,
    views: Vec<ViewReport>,
    keepalives: Vec<ViewReport>,
}

impl Queue {
    fn start_day(&mut self) {
        let day = to_unix_seconds(now()).div_euclid(86_400);
        if day != self.day {
            self.day = day;
            self.seen_views.clear();
            self.seen_keepalives.clear();
        }
    }
}

pub struct ViewReporter {
    tracker: Arc<dyn PriceTracker>,
    searches: Arc<dyn TrackedSearchRepository>,
    secret: Vec<u8>,
    queue: Mutex<Queue>,
}

impl ViewReporter {
    pub fn new(
        tracker: Arc<dyn PriceTracker>,
        searches: Arc<dyn TrackedSearchRepository>,
        secret: &str,
    ) -> Self {
        Self {
            tracker,
            searches,
            secret: secret.as_bytes().to_vec(),
            queue: Mutex::new(Queue::default()),
        }
    }

    /// The opaque key the tracker knows `user` by: an HMAC of their id, cut to
    /// 16 bytes.
    #[must_use]
    pub fn client_key(&self, user: &UserId) -> ClientKey {
        // HMAC takes a key of any length.
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret)
            .unwrap_or_else(|_| unreachable!("HMAC accepts any key length"));
        mac.update(user.as_uuid().to_string().as_bytes());
        let digest = mac.finalize().into_bytes();
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        ClientKey::from_bytes(bytes)
    }

    /// `user` looked at the history of a search: a view, once a day.
    pub fn viewed(&self, user: &UserId, id: &TrackerId) {
        let client = self.client_key(user);
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        q.start_day();
        if q.views.len() >= MOST_PENDING || !q.seen_views.insert((client.clone(), id.clone())) {
            return;
        }
        q.views.push(ViewReport {
            id: id.clone(),
            client,
        });
    }

    /// `user` loaded a board with these links on it: a keep-alive for each
    /// one the tracker has a search for, once a day.
    pub async fn board_loaded(&self, user: &UserId, urls: &[String]) {
        let keys: HashSet<SearchKey> = urls
            .iter()
            .filter_map(|u| TradeSearchLink::parse(u).ok())
            .map(|l| link_key(&l))
            .collect();
        if keys.is_empty() {
            return;
        }
        let known = match self.searches.all(SearchKind::Link).await {
            Ok(k) => k,
            Err(e) => {
                tracing::warn!(error = %e, "could not look up searches searches for keep-alives");
                return;
            }
        };
        let client = self.client_key(user);
        let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        q.start_day();
        for (key, id, _) in known {
            if !keys.contains(&key) {
                continue;
            }
            if q.keepalives.len() >= MOST_PENDING
                || !q.seen_keepalives.insert((client.clone(), id.clone()))
            {
                continue;
            }
            q.keepalives.push(ViewReport {
                id,
                client: client.clone(),
            });
        }
    }

    /// Send what is queued. A failed send is logged and forgotten, and the
    /// day's mark of those reports is lifted so a later look sends them again.
    pub async fn flush(&self) {
        let (views, keepalives) = {
            let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
            (
                std::mem::take(&mut q.views),
                std::mem::take(&mut q.keepalives),
            )
        };
        if !views.is_empty() {
            let result = self.tracker.report_views(&views).await;
            self.settle("views", &views, result, true);
        }
        if !keepalives.is_empty() {
            let result = self.tracker.report_keepalives(&keepalives).await;
            self.settle("keep-alives", &keepalives, result, false);
        }
    }

    fn settle(
        &self,
        what: &str,
        sent: &[ViewReport],
        result: Result<u32, crate::port::outbound::tracker::TrackerError>,
        views: bool,
    ) {
        match result {
            Ok(accepted) => {
                tracing::debug!(
                    accepted,
                    sent = sent.len(),
                    "reported {what} to the tracker"
                );
            }
            Err(e) => {
                tracing::warn!(error = %e, count = sent.len(), "could not report {what} to the tracker");
                let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
                let seen = if views {
                    &mut q.seen_views
                } else {
                    &mut q.seen_keepalives
                };
                for r in sent {
                    seen.remove(&(r.client.clone(), r.id.clone()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::port::outbound::RepoError;
    use crate::port::outbound::tracker::{
        BatchOutcome, History, LatestPrices, PriceUnit, Resolution, TrackedSearch, TrackerError,
        TrackerQuery, TrackerStatus,
    };
    use async_trait::async_trait;
    use poe_queue_domain::time::{Timestamp, from_unix_seconds};

    const ID: &str = "1e78fd4b61b6b51320a9c4d1aa774b54";
    const LINK: &str = "https://www.pathofexile.com/trade2/search/poe2/Standard/abc123";

    #[derive(Default)]
    struct Recorder {
        views: Mutex<Vec<Vec<ViewReport>>>,
        keepalives: Mutex<Vec<Vec<ViewReport>>>,
        fail: Mutex<bool>,
    }

    #[async_trait]
    impl PriceTracker for Recorder {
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
            _: Timestamp,
            _: Timestamp,
            _: Resolution,
            _: PriceUnit,
        ) -> Result<History, TrackerError> {
            unreachable!()
        }
        async fn status(&self) -> Result<TrackerStatus, TrackerError> {
            unreachable!()
        }
        async fn report_views(&self, v: &[ViewReport]) -> Result<u32, TrackerError> {
            if *self.fail.lock().unwrap() {
                return Err(TrackerError::Unavailable("down".into()));
            }
            self.views.lock().unwrap().push(v.to_vec());
            Ok(u32::try_from(v.len()).unwrap())
        }
        async fn report_keepalives(&self, v: &[ViewReport]) -> Result<u32, TrackerError> {
            self.keepalives.lock().unwrap().push(v.to_vec());
            Ok(u32::try_from(v.len()).unwrap())
        }
    }

    struct Stored;

    #[async_trait]
    impl TrackedSearchRepository for Stored {
        async fn all(
            &self,
            _: SearchKind,
        ) -> Result<Vec<(SearchKey, TrackerId, Timestamp)>, RepoError> {
            Ok(vec![(
                ("Standard".into(), "abc123".into()),
                TrackerId::parse(ID).unwrap(),
                from_unix_seconds(0).unwrap(),
            )])
        }
        async fn save(
            &self,
            _: SearchKind,
            _: &SearchKey,
            _: &TrackerId,
            _: Timestamp,
        ) -> Result<(), RepoError> {
            unreachable!()
        }
        async fn forget(&self, _: SearchKind, _: &[SearchKey]) -> Result<(), RepoError> {
            unreachable!()
        }
    }

    fn reporter() -> (ViewReporter, Arc<Recorder>) {
        let tracker = Arc::new(Recorder::default());
        let r = ViewReporter::new(tracker.clone(), Arc::new(Stored), "0123456789abcdef-secret");
        (r, tracker)
    }

    #[tokio::test]
    async fn a_user_is_one_view_a_day_per_search_under_a_stable_opaque_key() {
        let (r, tracker) = reporter();
        let (alice, bob) = (UserId::new(), UserId::new());
        let id = TrackerId::parse(ID).unwrap();
        r.viewed(&alice, &id);
        r.viewed(&alice, &id);
        r.viewed(&bob, &id);
        r.flush().await;
        let sent = tracker.views.lock().unwrap().concat();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].client, r.client_key(&alice));
        assert_ne!(sent[0].client, sent[1].client);
        assert!(
            !sent[0]
                .client
                .as_str()
                .contains(&alice.as_uuid().to_string())
        );
        // Nothing is left to send, and a repeat the same day stays quiet.
        r.viewed(&alice, &id);
        r.flush().await;
        assert_eq!(tracker.views.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_failed_report_is_sent_again_on_the_next_look() {
        let (r, tracker) = reporter();
        let (alice, id) = (UserId::new(), TrackerId::parse(ID).unwrap());
        *tracker.fail.lock().unwrap() = true;
        r.viewed(&alice, &id);
        r.flush().await;
        *tracker.fail.lock().unwrap() = false;
        r.viewed(&alice, &id);
        r.flush().await;
        assert_eq!(tracker.views.lock().unwrap().concat().len(), 1);
    }

    #[tokio::test]
    async fn a_board_load_keeps_known_links_alive_once_a_day() {
        let (r, tracker) = reporter();
        let alice = UserId::new();
        let urls = vec![
            LINK.to_string(),
            "https://www.pathofexile.com/trade2/search/poe2/Standard/unknown".into(),
            "not a link".into(),
        ];
        r.board_loaded(&alice, &urls).await;
        r.board_loaded(&alice, &urls).await;
        r.flush().await;
        let sent = tracker.keepalives.lock().unwrap().concat();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].id.as_str(), ID);
        assert!(tracker.views.lock().unwrap().is_empty());
    }
}
