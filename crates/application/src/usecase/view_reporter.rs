//! Tells the tracker which searches poe-queue's users look at, so those stay
//! refreshed (ADR 0018). It only queues: nothing here waits on the tracker
//! except [`ViewReporter::flush`], which a background job calls.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use hmac::{Hmac, KeyInit, Mac};
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::league::League;
use poe_queue_domain::time::{now, to_unix_seconds};
use poe_queue_domain::trade::TradeSearchLink;
use poe_queue_domain::user::value::UserId;
use sha2::Sha256;

use crate::port::outbound::tracked_search_repo::{SearchKey, SearchKind, TrackedSearchRepository};
use crate::port::outbound::tracker::{
    ClientKey, PriceTracker, TrackerError, TrackerId, ViewReport,
};
use crate::usecase::tracked_gem::key as gem_key;

/// Reports waiting to go out, at most: when the tracker stays away, new ones
/// are dropped rather than kept without end.
const MOST_PENDING: usize = 20_000;
/// The tracker takes this many to a call.
const PER_CALL: usize = 500;

#[must_use]
pub fn link_key(link: &TradeSearchLink) -> SearchKey {
    (
        link.league().as_str().to_string(),
        link.search_id().to_string(),
    )
}

/// A user and a search: one report a day.
type Mark = (ClientKey, SearchKey);

#[derive(Clone)]
struct Queued {
    report: ViewReport,
    key: SearchKey,
}

#[derive(Default)]
struct Queue {
    /// Days since the epoch (UTC) that `seen_*` are for.
    day: i64,
    seen_views: HashSet<Mark>,
    seen_keepalives: HashSet<Mark>,
    views: Vec<Queued>,
    keepalives: Vec<Queued>,
    /// The tracker asked for quiet until then.
    quiet_until: Option<Instant>,
    /// The token was refused: nothing more is reported until a restart.
    refused: bool,
}

impl Queue {
    /// Put unsent reports back in front of newer ones. When they overflow the
    /// cap the oldest go, with their day marks lifted so a later look queues
    /// them again; the newer looks, which nobody will repeat soon, stay.
    fn wait(&mut self, unsent: Vec<Queued>, views: bool) {
        let (waiting, seen) = if views {
            (&mut self.views, &mut self.seen_views)
        } else {
            (&mut self.keepalives, &mut self.seen_keepalives)
        };
        waiting.splice(0..0, unsent);
        if let Some(over) = waiting.len().checked_sub(MOST_PENDING) {
            for u in waiting.drain(..over) {
                seen.remove(&(u.report.client, u.key));
            }
        }
    }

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

    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The opaque key the tracker knows `user` by: an HMAC of their id, cut to
    /// 16 bytes.
    #[must_use]
    pub fn client_key(&self, user: &UserId) -> ClientKey {
        // HMAC takes a key of any length.
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret)
            .unwrap_or_else(|_| unreachable!("HMAC accepts any key length"));
        // Never change this input (the hyphenated UUID text): every user's key,
        // and the tracker's count of distinct visitors, would change with it.
        mac.update(user.as_uuid().to_string().as_bytes());
        let digest = mac.finalize().into_bytes();
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(&digest[..16]);
        ClientKey::from_bytes(bytes)
    }

    /// `user` looked at the history of a search: a view, once a day.
    pub fn viewed(&self, user: &UserId, key: &SearchKey, id: &TrackerId) {
        let client = self.client_key(user);
        let mut q = self.queue();
        q.start_day();
        if q.refused
            || q.views.len() >= MOST_PENDING
            || !q.seen_views.insert((client.clone(), key.clone()))
        {
            return;
        }
        q.views.push(Queued {
            report: ViewReport {
                id: id.clone(),
                client,
            },
            key: key.clone(),
        });
    }

    /// `user` loaded a board with these links and 21/20 gems on it (in
    /// `league`): a keep-alive for each one the tracker has a search for,
    /// once a day.
    pub async fn board_loaded(
        &self,
        user: &UserId,
        league: &League,
        links: &[String],
        gems: &[GemTarget],
    ) {
        let client = self.client_key(user);
        let wanted: Vec<(SearchKind, SearchKey)> = {
            let mut q = self.queue();
            q.start_day();
            if q.refused {
                return;
            }
            let links = links
                .iter()
                .filter_map(|u| TradeSearchLink::parse(u).ok())
                .map(|l| (SearchKind::Link, link_key(&l)));
            let gems = gems.iter().map(|g| (SearchKind::Gem, gem_key(league, g)));
            links
                .chain(gems)
                .collect::<HashSet<_>>()
                .into_iter()
                .filter(|(_, k)| !q.seen_keepalives.contains(&(client.clone(), k.clone())))
                .collect()
        };
        for kind in [SearchKind::Link, SearchKind::Gem] {
            let keys: Vec<SearchKey> = wanted
                .iter()
                .filter(|(k, _)| *k == kind)
                .map(|(_, key)| key.clone())
                .collect();
            if !keys.is_empty() {
                self.keep_alive(&client, kind, &keys).await;
            }
        }
    }

    async fn keep_alive(&self, client: &ClientKey, kind: SearchKind, keys: &[SearchKey]) {
        let known = match self.searches.find(kind, keys).await {
            Ok(k) => k,
            Err(e) => {
                tracing::warn!(error = %e, "could not look up tracked searches for keep-alives");
                return;
            }
        };
        let mut q = self.queue();
        q.start_day();
        for (key, id) in known {
            if q.keepalives.len() >= MOST_PENDING
                || !q.seen_keepalives.insert((client.clone(), key.clone()))
            {
                continue;
            }
            q.keepalives.push(Queued {
                report: ViewReport {
                    id,
                    client: client.clone(),
                },
                key,
            });
        }
    }

    /// Send what is queued, 500 to a call. A call that fails is logged: its
    /// reports, and those after it, are dropped with their day marks lifted
    /// so a later look sends them again, unless the tracker asked for quiet
    /// (they wait) or refused the token (nothing more is sent until a restart).
    /// Calls the tracker already accepted keep their marks.
    pub async fn flush(&self) {
        let (views, keepalives) = {
            let mut q = self.queue();
            if q.refused || q.quiet_until.is_some_and(|t| Instant::now() < t) {
                return;
            }
            q.quiet_until = None;
            (
                std::mem::take(&mut q.views),
                std::mem::take(&mut q.keepalives),
            )
        };
        self.send(views, true).await;
        // A refusal or a request for quiet on the views call holds for this one.
        if self.halted() {
            self.keep_waiting(keepalives);
            return;
        }
        self.send(keepalives, false).await;
    }

    fn halted(&self) -> bool {
        let q = self.queue();
        q.refused || q.quiet_until.is_some_and(|t| Instant::now() < t)
    }

    /// Keep-alives not sent because the tracker said to stop: they wait if it
    /// asked for quiet, and are dropped if the token was refused.
    fn keep_waiting(&self, keepalives: Vec<Queued>) {
        let mut q = self.queue();
        if q.refused {
            return;
        }
        q.wait(keepalives, false);
    }

    async fn send(&self, queued: Vec<Queued>, views: bool) {
        let what = if views { "views" } else { "keep-alives" };
        let mut rest = queued.as_slice();
        while !rest.is_empty() {
            let (call, after) = rest.split_at(rest.len().min(PER_CALL));
            let reports: Vec<ViewReport> = call.iter().map(|q| q.report.clone()).collect();
            let result = if views {
                self.tracker.report_views(&reports).await
            } else {
                self.tracker.report_keepalives(&reports).await
            };
            match result {
                Ok(accepted) => {
                    tracing::debug!(
                        accepted,
                        sent = call.len(),
                        "reported {what} to the tracker"
                    );
                    rest = after;
                }
                Err(e) => {
                    self.failed(&e, what, rest, views);
                    return;
                }
            }
        }
    }

    fn failed(&self, error: &TrackerError, what: &str, unsent: &[Queued], views: bool) {
        let mut q = self.queue();
        match error {
            TrackerError::Unauthorized => {
                tracing::error!(
                    "TRACKER_TOKEN was refused: no more {what} are reported until restart"
                );
                q.refused = true;
                q.views.clear();
                q.keepalives.clear();
            }
            TrackerError::RateLimited { retry_after_secs } => {
                tracing::warn!(retry_after_secs, "the tracker asked for quiet: {what} wait");
                q.quiet_until = Some(Instant::now() + Duration::from_secs(*retry_after_secs));
                q.wait(unsent.to_vec(), views);
            }
            _ => {
                tracing::warn!(%error, count = unsent.len(), "could not report {what} to the tracker");
                let seen = if views {
                    &mut q.seen_views
                } else {
                    &mut q.seen_keepalives
                };
                for u in unsent {
                    seen.remove(&(u.report.client.clone(), u.key.clone()));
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
    const GEM_ID: &str = "2a78fd4b61b6b51320a9c4d1aa774b54";
    const LINK: &str = "https://www.pathofexile.com/trade2/search/poe2/Standard/abc123";

    #[derive(Default)]
    struct Recorder {
        views: Mutex<Vec<Vec<ViewReport>>>,
        keepalives: Mutex<Vec<Vec<ViewReport>>>,
        fail: Mutex<Option<TrackerError>>,
        calls: Mutex<usize>,
        keepalive_calls: Mutex<usize>,
        fail_from: Mutex<Option<usize>>,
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
            let call = {
                let mut calls = self.calls.lock().unwrap();
                *calls += 1;
                *calls
            };
            if self.fail_from.lock().unwrap().is_some_and(|n| call > n) {
                return Err(TrackerError::Unavailable("down".into()));
            }
            if let Some(e) = self.fail.lock().unwrap().clone() {
                return Err(e);
            }
            self.views.lock().unwrap().push(v.to_vec());
            Ok(u32::try_from(v.len()).unwrap())
        }
        async fn report_keepalives(&self, v: &[ViewReport]) -> Result<u32, TrackerError> {
            *self.keepalive_calls.lock().unwrap() += 1;
            self.keepalives.lock().unwrap().push(v.to_vec());
            Ok(u32::try_from(v.len()).unwrap())
        }
    }

    impl Recorder {
        /// Fail every call after the first `n`.
        fn fail_after(&self, n: usize) {
            *self.fail_from.lock().unwrap() = Some(n);
        }
    }

    struct Stored;

    #[async_trait]
    impl TrackedSearchRepository for Stored {
        async fn all(
            &self,
            kind: SearchKind,
        ) -> Result<Vec<(SearchKey, TrackerId, Timestamp)>, RepoError> {
            let (subject, id) = match kind {
                SearchKind::Link => ("abc123", ID),
                SearchKind::Gem => ("spark", GEM_ID),
            };
            Ok(vec![(
                ("Standard".into(), subject.into()),
                TrackerId::parse(id).unwrap(),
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

    fn key() -> SearchKey {
        ("Standard".into(), "abc123".into())
    }

    fn league() -> League {
        League::new("Standard").unwrap()
    }

    fn gem(entry: &str) -> GemTarget {
        GemTarget::from_entry_name(entry).unwrap()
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
        r.viewed(&alice, &key(), &id);
        r.viewed(&alice, &key(), &id);
        r.viewed(&bob, &key(), &id);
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
        r.viewed(&alice, &key(), &id);
        r.flush().await;
        assert_eq!(tracker.views.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_failed_report_is_sent_again_on_the_next_look() {
        let (r, tracker) = reporter();
        let (alice, id) = (UserId::new(), TrackerId::parse(ID).unwrap());
        *tracker.fail.lock().unwrap() = Some(TrackerError::Unavailable("down".into()));
        r.viewed(&alice, &key(), &id);
        r.flush().await;
        *tracker.fail.lock().unwrap() = None;
        r.viewed(&alice, &key(), &id);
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
        r.board_loaded(&alice, &league(), &urls, &[]).await;
        r.board_loaded(&alice, &league(), &urls, &[]).await;
        r.flush().await;
        let sent = tracker.keepalives.lock().unwrap().concat();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].id.as_str(), ID);
        assert!(tracker.views.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_board_load_keeps_known_gems_alive_once_a_day() {
        let (r, tracker) = reporter();
        let alice = UserId::new();
        let gems = [gem("Spark 21/20"), gem("spark 21/20"), gem("Arc 21/20")];
        r.board_loaded(&alice, &league(), &[], &gems).await;
        r.board_loaded(&alice, &league(), &[], &gems).await;
        r.flush().await;
        let sent = tracker.keepalives.lock().unwrap().concat();
        assert_eq!(sent.len(), 1, "Arc is unknown, Spark once");
        assert_eq!(sent[0].id.as_str(), GEM_ID);
    }

    #[tokio::test]
    async fn links_and_gems_on_one_board_are_both_kept_alive() {
        let (r, tracker) = reporter();
        let alice = UserId::new();
        r.board_loaded(
            &alice,
            &league(),
            &[LINK.to_string()],
            &[gem("Spark 21/20")],
        )
        .await;
        r.flush().await;
        let mut ids: Vec<String> = tracker
            .keepalives
            .lock()
            .unwrap()
            .concat()
            .iter()
            .map(|v| v.id.as_str().to_string())
            .collect();
        ids.sort();
        assert_eq!(ids, [ID, GEM_ID]);
    }

    #[tokio::test]
    async fn a_refused_token_stops_reporting_until_restart() {
        let (r, tracker) = reporter();
        let (alice, id) = (UserId::new(), TrackerId::parse(ID).unwrap());
        *tracker.fail.lock().unwrap() = Some(TrackerError::Unauthorized);
        r.viewed(&alice, &key(), &id);
        r.flush().await;
        *tracker.fail.lock().unwrap() = None;
        r.viewed(&UserId::new(), &key(), &id);
        r.flush().await;
        assert_eq!(*tracker.calls.lock().unwrap(), 1);
        assert_eq!(tracker.views.lock().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn a_tracker_asking_for_quiet_is_left_alone_and_the_reports_wait() {
        let (r, tracker) = reporter();
        let (alice, id) = (UserId::new(), TrackerId::parse(ID).unwrap());
        *tracker.fail.lock().unwrap() = Some(TrackerError::RateLimited {
            retry_after_secs: 3600,
        });
        r.viewed(&alice, &key(), &id);
        r.flush().await;
        *tracker.fail.lock().unwrap() = None;
        r.flush().await;
        assert_eq!(*tracker.calls.lock().unwrap(), 1, "quiet means quiet");
        // Their day mark stays, so a repeat look doesn't queue them twice.
        r.viewed(&alice, &key(), &id);
        assert_eq!(r.queue().views.len(), 1);
    }

    #[tokio::test]
    async fn calls_the_tracker_accepted_keep_their_marks_when_a_later_one_fails() {
        let (r, tracker) = reporter();
        let id = TrackerId::parse(ID).unwrap();
        // Two calls' worth; the second is the one that fails.
        for i in 0..=PER_CALL {
            r.viewed(&UserId::new(), &(format!("L{i}"), "s".into()), &id);
        }
        let first = r.queue().views[0].clone();
        let last = r.queue().views[PER_CALL].clone();
        tracker.fail_after(1);
        r.flush().await;
        let q = r.queue();
        assert!(q.seen_views.contains(&(first.report.client, first.key)));
        assert!(!q.seen_views.contains(&(last.report.client, last.key)));
    }

    #[tokio::test]
    async fn a_refusal_or_quiet_on_the_views_call_holds_back_the_keepalives_too() {
        for error in [
            TrackerError::Unauthorized,
            TrackerError::RateLimited {
                retry_after_secs: 3600,
            },
        ] {
            let (r, tracker) = reporter();
            let (alice, id) = (UserId::new(), TrackerId::parse(ID).unwrap());
            r.viewed(&alice, &key(), &id);
            r.board_loaded(&alice, &league(), &[LINK.to_string()], &[])
                .await;
            *tracker.fail.lock().unwrap() = Some(error);
            r.flush().await;
            assert_eq!(*tracker.calls.lock().unwrap(), 1);
            assert_eq!(*tracker.keepalive_calls.lock().unwrap(), 0);
        }
    }
}

#[cfg(test)]
mod fuzz_tests;
