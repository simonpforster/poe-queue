//! In-memory adapters shared by use-case tests.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use poe_queue_domain::audit::entity::AuditEntry;
use poe_queue_domain::crafting::gem::{GemKind, GemTarget};
use poe_queue_domain::group::entity::Group;
use poe_queue_domain::group::overlay::OverlayTokenHash;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::item::entity::{PoeItem, PoeItemRecord};
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::item::value::{PoeItemId, Price};
use poe_queue_domain::league::League;
use poe_queue_domain::queue::aggregate::GroupQueue;
use poe_queue_domain::queue::entity::{QueueItem, QueueItemRecord};
use poe_queue_domain::queue::value::{Destination, EntryDetails, QueueItemId, QueueStatus};
use poe_queue_domain::time::Timestamp;
use poe_queue_domain::user::entity::User;
use poe_queue_domain::user::value::UserId;

use crate::port::outbound::RepoError;
use crate::port::outbound::audit_repo::AuditRepository;
use crate::port::outbound::gem_kind_repo::GemKindRepository;
use crate::port::outbound::group_repo::{GroupRepository, OverlayTarget};
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::league_repo::{KnownLeague, LeagueRepository};
use crate::port::outbound::pricing::{
    ExternalLeague, ExternalPricedItem, PricingError, PricingService,
};
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::tracked_search_repo::{SearchKey, SearchKind, TrackedSearchRepository};
use crate::port::outbound::tracker::{
    BatchOutcome, ClientKey, History, LatestPrices, PriceTracker, PriceUnit, Resolution,
    TrackedSearch, TrackerError, TrackerId, TrackerQuery, TrackerStatus, ViewReport,
};
use crate::port::outbound::user_repo::UserRepository;

/// Counts repository calls, one per method call, which is about one query
/// each on a real database.
#[derive(Default, Clone)]
pub struct Calls(Arc<AtomicUsize>);

impl Calls {
    pub fn hit(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    pub fn count(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

/// A price in one league, keyed by league and item `api_id`.
type Prices = HashMap<(League, String), (Price, Timestamp)>;

/// Items by `api_id`, and their prices per league.
#[derive(Default)]
pub struct MemItems {
    items: Mutex<HashMap<String, PoeItem>>,
    prices: Mutex<Prices>,
    pub calls: Calls,
}

impl MemItems {
    fn priced(&self, league: &League, item: &PoeItem) -> PoeItem {
        let price = self
            .prices
            .lock()
            .unwrap()
            .get(&(league.clone(), item.api_id().to_string()))
            .copied();
        PoeItem::reconstitute(PoeItemRecord {
            id: item.id().clone(),
            api_id: item.api_id().into(),
            name: item.name().into(),
            base_type: item.base_type().map(Into::into),
            category: item.category().into(),
            icon_url: item.icon_url().into(),
            current_price: price.map(|(p, _)| p),
            is_currency: item.is_currency(),
            last_price_update: price.map(|(_, at)| at),
            cached_at: *item.cached_at(),
            catalogue_id: item.catalogue_id(),
        })
    }
}

#[async_trait]
impl ItemRepository for MemItems {
    async fn upsert_catalogue(
        &self,
        league: &League,
        items: &[PoeItem],
    ) -> Result<usize, RepoError> {
        self.calls.hit();
        let mut map = self.items.lock().unwrap();
        let mut prices = self.prices.lock().unwrap();
        for item in items {
            let id = map
                .get(item.api_id())
                .map_or_else(|| item.id().clone(), |existing| existing.id().clone());
            let icon = match map.get(item.api_id()) {
                Some(old) if item.icon_url().is_empty() => old.icon_url().to_string(),
                _ => item.icon_url().to_string(),
            };
            let stored = PoeItem::reconstitute(PoeItemRecord {
                id,
                api_id: item.api_id().into(),
                name: item.name().into(),
                base_type: item.base_type().map(Into::into),
                category: item.category().into(),
                icon_url: icon,
                current_price: None,
                is_currency: item.is_currency(),
                last_price_update: None,
                cached_at: *item.cached_at(),
                catalogue_id: item
                    .catalogue_id()
                    .or(map.get(item.api_id()).and_then(PoeItem::catalogue_id)),
            });
            map.insert(item.api_id().into(), stored);
            if let (Some(p), Some(at)) = (item.current_price(), item.last_price_update()) {
                prices.insert((league.clone(), item.api_id().into()), (*p, *at));
            }
        }
        Ok(items.len())
    }
    async fn search(
        &self,
        league: &League,
        query: &str,
        limit: u32,
    ) -> Result<Vec<PoeItem>, RepoError> {
        self.calls.hit();
        let q = query.to_lowercase();
        let all: Vec<PoeItem> = self.items.lock().unwrap().values().cloned().collect();
        let mut hits: Vec<PoeItem> = all
            .iter()
            .filter(|i| i.name().to_lowercase().contains(&q))
            .map(|i| self.priced(league, i))
            .collect();
        hits.sort_by(|a, b| a.name().cmp(b.name()));
        hits.truncate(limit as usize);
        Ok(hits)
    }
    async fn find_by_id(&self, id: &PoeItemId) -> Result<Option<PoeItem>, RepoError> {
        self.calls.hit();
        Ok(self
            .items
            .lock()
            .unwrap()
            .values()
            .find(|i| i.id() == id)
            .cloned())
    }
    async fn all(&self) -> Result<Vec<PoeItem>, RepoError> {
        self.calls.hit();
        Ok(self.items.lock().unwrap().values().cloned().collect())
    }
    async fn find_by_ids(
        &self,
        league: &League,
        ids: &[PoeItemId],
    ) -> Result<HashMap<PoeItemId, PoeItem>, RepoError> {
        self.calls.hit();
        let all: Vec<PoeItem> = self.items.lock().unwrap().values().cloned().collect();
        Ok(all
            .iter()
            .filter(|i| ids.contains(i.id()))
            .map(|i| (i.id().clone(), self.priced(league, i)))
            .collect())
    }
    async fn find_by_api_id(
        &self,
        league: &League,
        api_id: &str,
    ) -> Result<Option<PoeItem>, RepoError> {
        self.calls.hit();
        let item = self.items.lock().unwrap().get(api_id).cloned();
        Ok(item.map(|i| self.priced(league, &i)))
    }
    async fn find_by_api_ids(
        &self,
        league: &League,
        api_ids: &[String],
    ) -> Result<HashMap<String, PoeItem>, RepoError> {
        self.calls.hit();
        let found: Vec<PoeItem> = self
            .items
            .lock()
            .unwrap()
            .values()
            .filter(|i| api_ids.iter().any(|a| a == i.api_id()))
            .cloned()
            .collect();
        Ok(found
            .iter()
            .map(|i| (i.api_id().to_string(), self.priced(league, i)))
            .collect())
    }
    async fn last_price_update(&self, league: &League) -> Result<Option<Timestamp>, RepoError> {
        self.calls.hit();
        Ok(self
            .prices
            .lock()
            .unwrap()
            .iter()
            .filter(|((l, _), _)| l == league)
            .map(|(_, (_, at))| *at)
            .max())
    }
    async fn lacks_catalogue_ids(&self) -> Result<bool, RepoError> {
        self.calls.hit();
        let items = self.items.lock().unwrap();
        Ok(!items.is_empty() && items.values().all(|i| i.catalogue_id().is_none()))
    }
}

/// Leagues, plus the leagues groups use (set by tests).
#[derive(Default)]
pub struct MemLeagues {
    pub known: Mutex<Vec<KnownLeague>>,
    pub in_use: Mutex<Vec<League>>,
    pub unassigned: Mutex<bool>,
    pub assigned: Mutex<Option<League>>,
}

#[async_trait]
impl LeagueRepository for MemLeagues {
    async fn replace_all(&self, leagues: &[KnownLeague]) -> Result<(), RepoError> {
        *self.known.lock().unwrap() = leagues.to_vec();
        Ok(())
    }
    async fn list(&self) -> Result<Vec<KnownLeague>, RepoError> {
        Ok(self.known.lock().unwrap().clone())
    }
    async fn in_use(&self) -> Result<Vec<League>, RepoError> {
        Ok(self.in_use.lock().unwrap().clone())
    }
    async fn has_unassigned(&self) -> Result<bool, RepoError> {
        Ok(*self.unassigned.lock().unwrap())
    }
    async fn assign_unassigned(&self, league: &League) -> Result<u64, RepoError> {
        *self.unassigned.lock().unwrap() = false;
        *self.assigned.lock().unwrap() = Some(league.clone());
        Ok(1)
    }
}

/// A price source with a fixed league list and catalogue per league.
pub struct FakePricing {
    pub leagues: Result<Vec<ExternalLeague>, ()>,
    pub catalogues: HashMap<String, Vec<ExternalPricedItem>>,
}

#[async_trait]
impl PricingService for FakePricing {
    async fn fetch_leagues(&self) -> Result<Vec<ExternalLeague>, PricingError> {
        self.leagues
            .clone()
            .map_err(|()| PricingError::Unavailable("down".into()))
    }
    async fn fetch_catalogue(
        &self,
        league: &League,
    ) -> Result<Vec<ExternalPricedItem>, PricingError> {
        self.catalogues
            .get(league.as_str())
            .cloned()
            .ok_or_else(|| PricingError::Unavailable(format!("no catalogue for {league}")))
    }
}

pub fn external(api_id: &str, name: &str, price: Option<f64>) -> ExternalPricedItem {
    ExternalPricedItem {
        api_id: api_id.into(),
        name: name.into(),
        base_type: None,
        category: "currency".into(),
        icon_url: String::new(),
        price_exalted: price,
        is_currency: true,
        catalogue_id: None,
    }
}

/// Groups by id. Like a database, `save` needs the group to exist and other
/// tasks may run between a load and its save.
#[derive(Default)]
pub struct MemGroups {
    groups: Mutex<HashMap<GroupId, Group>>,
    pub calls: Calls,
}

#[async_trait]
impl GroupRepository for MemGroups {
    async fn create(&self, group: &Group) -> Result<(), RepoError> {
        self.calls.hit();
        self.groups
            .lock()
            .unwrap()
            .insert(group.id().clone(), group.clone());
        Ok(())
    }
    async fn save(&self, group: &Group) -> Result<(), RepoError> {
        self.calls.hit();
        let mut groups = self.groups.lock().unwrap();
        let stored = groups.get_mut(group.id()).ok_or(RepoError::NotFound)?;
        *stored = group.clone();
        Ok(())
    }
    async fn find_by_id(&self, id: &GroupId) -> Result<Option<Group>, RepoError> {
        self.calls.hit();
        let found = self.groups.lock().unwrap().get(id).cloned();
        tokio::task::yield_now().await;
        Ok(found)
    }
    async fn find_by_invite_code(&self, code: &str) -> Result<Option<Group>, RepoError> {
        self.calls.hit();
        Ok(self
            .groups
            .lock()
            .unwrap()
            .values()
            .find(|g| g.invite_code() == code)
            .cloned())
    }
    async fn overlay_by_token(
        &self,
        hash: &OverlayTokenHash,
    ) -> Result<Option<OverlayTarget>, RepoError> {
        self.calls.hit();
        Ok(self
            .groups
            .lock()
            .unwrap()
            .values()
            .find(|g| g.overlay_token_hash() == Some(hash))
            .map(|g| OverlayTarget {
                group_id: g.id().clone(),
                league: g.league().clone(),
                owner: g
                    .members()
                    .iter()
                    .find(|m| *m.role() == poe_queue_domain::group::value::Role::Owner)
                    .map(|m| m.user_id().clone())
                    .expect("a group has an owner"),
                settings: *g.overlay_settings(),
            }))
    }
    async fn list_for_user(&self, user_id: &UserId) -> Result<Vec<Group>, RepoError> {
        self.calls.hit();
        Ok(self
            .groups
            .lock()
            .unwrap()
            .values()
            .filter(|g| g.is_member(user_id))
            .cloned()
            .collect())
    }
    async fn delete(&self, id: &GroupId) -> Result<(), RepoError> {
        self.calls.hit();
        self.groups.lock().unwrap().remove(id);
        Ok(())
    }
}

/// Entries of all groups. `add_open` seeds entries in groups of any league;
/// groups saved elsewhere count as `Standard`.
#[derive(Default)]
pub struct MemQueues {
    entries: Mutex<HashMap<QueueItemId, QueueItem>>,
    leagues: Mutex<HashMap<GroupId, League>>,
    pub calls: Calls,
}

impl MemQueues {
    /// A staged entry in a new group of `league`.
    pub fn add_open(
        &self,
        league: &League,
        custom_name: Option<&str>,
        trade_link: Option<&str>,
    ) -> QueueItemId {
        let group = GroupId::new();
        let mut queue = GroupQueue::load(group.clone(), vec![]);
        let details = EntryDetails::new(custom_name, trade_link, None).unwrap();
        queue
            .add(None, UserId::new(), details, Destination::Staging)
            .unwrap();
        self.keep(group, league, &queue)
    }

    /// A bought entry in a new group of `league`.
    pub fn add_purchased(
        &self,
        league: &League,
        custom_name: Option<&str>,
        trade_link: Option<&str>,
    ) -> QueueItemId {
        let group = GroupId::new();
        let mut queue = GroupQueue::load(group.clone(), vec![]);
        let details = EntryDetails::new(custom_name, trade_link, None).unwrap();
        queue
            .add(None, UserId::new(), details, Destination::Queue)
            .unwrap();
        let id = queue.entries().iter().next().unwrap().id().clone();
        queue.mark_purchased(&id).unwrap();
        self.keep(group, league, &queue)
    }

    fn keep(&self, group: GroupId, league: &League, queue: &GroupQueue) -> QueueItemId {
        self.leagues.lock().unwrap().insert(group, league.clone());
        let mut entries = self.entries.lock().unwrap();
        let mut last = None;
        for e in queue.entries() {
            entries.insert(e.id().clone(), e.clone());
            last = Some(e.id().clone());
        }
        last.unwrap()
    }

    fn set_icon(&self, id: &QueueItemId, icon: &ItemIcon) {
        let mut map = self.entries.lock().unwrap();
        if let Some(e) = map.get_mut(id) {
            *e = QueueItem::reconstitute(QueueItemRecord {
                id: e.id().clone(),
                group_id: e.group_id().clone(),
                poe_item_id: e.poe_item_id().cloned(),
                custom_name: e.custom_name().map(Into::into),
                trade_link: e.trade_link().map(Into::into),
                position: e.position().copied(),
                status: *e.status(),
                added_by: e.added_by().clone(),
                notes: e.notes().map(Into::into),
                icon: Some(icon.clone()),
                created_at: *e.created_at(),
                updated_at: *e.updated_at(),
            });
        }
    }

    fn league_of(&self, group: &GroupId) -> League {
        self.leagues
            .lock()
            .unwrap()
            .get(group)
            .cloned()
            .unwrap_or_else(League::standard)
    }

    fn open(e: &QueueItem) -> bool {
        matches!(e.status(), QueueStatus::Queued | QueueStatus::Staged)
    }
}

#[async_trait]
impl QueueRepository for MemQueues {
    async fn load(&self, group_id: &GroupId) -> Result<Vec<QueueItem>, RepoError> {
        self.calls.hit();
        Ok(self
            .entries
            .lock()
            .unwrap()
            .values()
            .filter(|e| e.group_id() == group_id)
            .cloned()
            .collect())
    }
    async fn find_entry(
        &self,
        group_id: &GroupId,
        entry: &QueueItemId,
    ) -> Result<Option<QueueItem>, RepoError> {
        self.calls.hit();
        Ok(self
            .entries
            .lock()
            .unwrap()
            .get(entry)
            .filter(|e| e.group_id() == group_id)
            .cloned())
    }
    async fn save(&self, queue: &GroupQueue) -> Result<(), RepoError> {
        self.calls.hit();
        let mut map = self.entries.lock().unwrap();
        for id in queue.removed() {
            map.remove(id);
        }
        for e in queue.entries() {
            map.insert(e.id().clone(), e.clone());
        }
        Ok(())
    }
    async fn custom_names(&self) -> Result<Vec<(League, String, bool)>, RepoError> {
        self.calls.hit();
        let mut names: std::collections::BTreeMap<(League, String), bool> =
            std::collections::BTreeMap::default();
        for e in self.entries.lock().unwrap().values() {
            if let Some(name) = e.custom_name() {
                *names
                    .entry((self.league_of(e.group_id()), name.to_string()))
                    .or_default() |= Self::open(e);
            }
        }
        Ok(names.into_iter().map(|((l, n), o)| (l, n, o)).collect())
    }
    async fn trade_links(&self) -> Result<Vec<(String, bool)>, RepoError> {
        self.calls.hit();
        let mut links: std::collections::BTreeMap<String, bool> =
            std::collections::BTreeMap::default();
        for e in self.entries.lock().unwrap().values() {
            if let Some(link) = e.trade_link() {
                *links.entry(link.to_string()).or_default() |= Self::open(e);
            }
        }
        Ok(links.into_iter().collect())
    }
    async fn all_entries(&self) -> Result<Vec<(League, QueueItem)>, RepoError> {
        self.calls.hit();
        Ok(self
            .entries
            .lock()
            .unwrap()
            .values()
            .map(|e| (self.league_of(e.group_id()), e.clone()))
            .collect())
    }
    async fn remember_icons(&self, icons: &[(QueueItemId, ItemIcon)]) -> Result<(), RepoError> {
        self.calls.hit();
        for (id, icon) in icons {
            self.set_icon(id, icon);
        }
        Ok(())
    }
}

/// Everyone is called `user-` and the first four characters of their id.
#[derive(Default)]
pub struct MemDisplayNames {
    pub calls: Calls,
}

pub fn display_name_of(id: &UserId) -> String {
    format!("user-{}", &id.as_uuid().to_string()[..4])
}

#[async_trait]
impl UserRepository for MemDisplayNames {
    async fn save(&self, _: &User) -> Result<(), RepoError> {
        Ok(())
    }
    async fn find_by_email(&self, _: &str) -> Result<Option<User>, RepoError> {
        Ok(None)
    }
    async fn display_names(&self, ids: &[UserId]) -> Result<HashMap<UserId, String>, RepoError> {
        self.calls.hit();
        Ok(ids
            .iter()
            .map(|id| (id.clone(), display_name_of(id)))
            .collect())
    }
}

#[derive(Default)]
pub struct MemAudit(Mutex<Vec<AuditEntry>>);

impl MemAudit {
    pub fn entries(&self) -> Vec<AuditEntry> {
        self.0.lock().unwrap().clone()
    }
}

#[async_trait]
impl AuditRepository for MemAudit {
    async fn append(&self, entry: &AuditEntry) -> Result<(), RepoError> {
        self.0.lock().unwrap().push(entry.clone());
        Ok(())
    }
    async fn list_for_group(
        &self,
        group_id: &GroupId,
        limit: u32,
    ) -> Result<Vec<AuditEntry>, RepoError> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .rev()
            .filter(|e| e.group_id() == group_id)
            .take(limit as usize)
            .cloned()
            .collect())
    }
}

#[derive(Default)]
pub struct MemGemKinds {
    pub kinds: Mutex<HashMap<String, GemKind>>,
    pub calls: Calls,
}

#[async_trait]
impl GemKindRepository for MemGemKinds {
    async fn find_many(
        &self,
        targets: &[GemTarget],
    ) -> Result<HashMap<String, GemKind>, RepoError> {
        self.calls.hit();
        let kinds = self.kinds.lock().unwrap();
        Ok(targets
            .iter()
            .filter_map(|t| Some((t.key(), *kinds.get(&t.key())?)))
            .collect())
    }
    async fn save(&self, target: &GemTarget, kind: GemKind) -> Result<(), RepoError> {
        self.kinds.lock().unwrap().insert(target.key(), kind);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn repository_calls_are_counted() {
        let items = MemItems::default();
        items
            .find_by_api_id(&League::standard(), "x")
            .await
            .unwrap();
        items.last_price_update(&League::standard()).await.unwrap();
        assert_eq!(items.calls.count(), 2);
    }
}

/// A price tracker that answers what it was told to, and counts its requests.
#[derive(Default)]
pub struct FakeTracker {
    pub registers: Mutex<HashMap<String, Result<TrackedSearch, TrackerError>>>,
    pub latest: Mutex<Option<Result<LatestPrices, TrackerError>>>,
    pub register_calls: Mutex<Vec<String>>,
    pub latest_calls: Mutex<Vec<Vec<TrackerId>>>,
    /// The order the tracker was called in.
    pub order: Mutex<Vec<&'static str>>,
    /// How long a registration takes.
    pub register_delay: Mutex<Option<std::time::Duration>>,
    /// Registrations under way now, and the most there have been at once.
    pub registering: std::sync::atomic::AtomicUsize,
    pub most_registering: std::sync::atomic::AtomicUsize,
    /// The size of each batch registration asked for.
    pub batch_calls: Mutex<Vec<usize>>,
    /// Answers batches with "not supported", as an older tracker would.
    pub no_batch: std::sync::atomic::AtomicBool,
    /// Answers every batch with this error.
    pub batch_error: Mutex<Option<TrackerError>>,
}

#[async_trait]
impl PriceTracker for FakeTracker {
    async fn register(
        &self,
        query: &TrackerQuery,
        _: Option<&ClientKey>,
    ) -> Result<TrackedSearch, TrackerError> {
        let link = match query {
            TrackerQuery::Link(link) => link,
            TrackerQuery::Query { json, .. } => json,
        };
        self.order.lock().unwrap().push("register");
        let now_registering = self
            .registering
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        self.most_registering
            .fetch_max(now_registering, std::sync::atomic::Ordering::SeqCst);
        let delay = *self.register_delay.lock().unwrap();
        if let Some(delay) = delay {
            tokio::time::sleep(delay).await;
        }
        self.registering
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        self.register_calls.lock().unwrap().push(link.clone());
        self.registers
            .lock()
            .unwrap()
            .get(link)
            .cloned()
            .unwrap_or(Err(TrackerError::Unavailable("down".into())))
    }
    async fn register_batch(
        &self,
        queries: &[TrackerQuery],
    ) -> Result<Vec<BatchOutcome>, TrackerError> {
        if self.no_batch.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(TrackerError::Unsupported);
        }
        self.order.lock().unwrap().push("register");
        self.batch_calls.lock().unwrap().push(queries.len());
        if let Some(e) = self.batch_error.lock().unwrap().clone() {
            return Err(e);
        }
        let mut outcomes = Vec::new();
        for query in queries {
            let link = match query {
                TrackerQuery::Link(link) => link,
                TrackerQuery::Query { json, .. } => json,
            };
            self.register_calls.lock().unwrap().push(link.clone());
            let answer = self
                .registers
                .lock()
                .unwrap()
                .get(link)
                .cloned()
                .unwrap_or(Err(TrackerError::Unavailable("down".into())));
            outcomes.push(match answer {
                Ok(search) => BatchOutcome::Taken {
                    id: search.id,
                    state: search.state,
                },
                Err(TrackerError::Rejected(why)) => BatchOutcome::Invalid(why),
                Err(e) => return Err(e),
            });
        }
        Ok(outcomes)
    }
    async fn latest_many(
        &self,
        ids: &[TrackerId],
        _: PriceUnit,
    ) -> Result<LatestPrices, TrackerError> {
        self.order.lock().unwrap().push("latest");
        self.latest_calls.lock().unwrap().push(ids.to_vec());
        self.latest
            .lock()
            .unwrap()
            .clone()
            .unwrap_or(Err(TrackerError::Unavailable("down".into())))
    }
    async fn history(
        &self,
        _: &TrackerId,
        _: poe_queue_domain::time::Timestamp,
        _: poe_queue_domain::time::Timestamp,
        _: Resolution,
        _: PriceUnit,
    ) -> Result<History, TrackerError> {
        unreachable!()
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

/// Tracker search ids kept in memory, by kind.
#[derive(Default)]
pub struct MemTrackedSearches(pub Mutex<HashMap<(SearchKind, SearchKey), (TrackerId, Timestamp)>>);

#[async_trait]
impl TrackedSearchRepository for MemTrackedSearches {
    async fn all(
        &self,
        kind: SearchKind,
    ) -> Result<Vec<(SearchKey, TrackerId, Timestamp)>, RepoError> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|((k, _), _)| *k == kind)
            .map(|((_, key), (id, at))| (key.clone(), id.clone(), *at))
            .collect())
    }
    async fn save(
        &self,
        kind: SearchKind,
        key: &SearchKey,
        id: &TrackerId,
        at: Timestamp,
    ) -> Result<(), RepoError> {
        self.0
            .lock()
            .unwrap()
            .insert((kind, key.clone()), (id.clone(), at));
        Ok(())
    }
    async fn forget(&self, kind: SearchKind, keys: &[SearchKey]) -> Result<(), RepoError> {
        self.0
            .lock()
            .unwrap()
            .retain(|(k, key), _| *k != kind || !keys.contains(key));
        Ok(())
    }
}
