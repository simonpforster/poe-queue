use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Duration;
use poe_queue_domain::audit::entity::AuditEntry;
use poe_queue_domain::audit::value::AuditAction;
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::item::value::PoeItemId;
use poe_queue_domain::league::League;
use poe_queue_domain::queue::aggregate::{GroupQueue, MoveOutcome};
use poe_queue_domain::queue::entity::QueueItem;
use poe_queue_domain::queue::error::QueueError;
use poe_queue_domain::queue::value::{Destination, EntryDetails, QueueItemId, QueueStatus};
use poe_queue_domain::user::value::UserId;
use tokio::sync::OwnedMutexGuard;
use tracing::warn;

use super::item::{divine_rate, item_view};
use crate::port::inbound::crafting::{CompareGemCraft, GemCraftView};
use crate::port::inbound::entry_icon::{EntryIconError, KeepEntryIcons};
use crate::port::inbound::queue::{
    BoardAccess, BoardView, EntryEdit, EntryValue, EntryView, ManageQueue, NewEntry,
    PurchasedShown, QueryQueue, QueueServiceError,
};
use crate::port::inbound::trade_link::{PriceTradeLinks, TradeLinkPrice};
use crate::port::outbound::audit_repo::AuditRepository;
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::group_repo::GroupRepository;
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::user_repo::UserRepository;
use crate::port::outbound::RepoError;

const UNKNOWN_ITEM: &str = "(unknown item)";
const UNKNOWN_USER: &str = "(unknown user)";

impl From<RepoError> for QueueServiceError {
    fn from(e: RepoError) -> Self {
        QueueServiceError::Internal(e.to_string())
    }
}

pub struct QueueUseCase {
    groups: Arc<dyn GroupRepository>,
    queues: Arc<dyn QueueRepository>,
    items: Arc<dyn ItemRepository>,
    users: Arc<dyn UserRepository>,
    audit: Arc<dyn AuditRepository>,
    events: Arc<dyn EventPublisher>,
    stale_after: Duration,
    gem_craft: Option<Arc<dyn CompareGemCraft>>,
    trade_links: Option<Arc<dyn PriceTradeLinks>>,
    icons: Option<Arc<dyn KeepEntryIcons>>,
    /// Serialises read-modify-write cycles per group within this process.
    locks: Mutex<HashMap<GroupId, Arc<tokio::sync::Mutex<()>>>>,
}

impl QueueUseCase {
    pub fn new(
        groups: Arc<dyn GroupRepository>,
        queues: Arc<dyn QueueRepository>,
        items: Arc<dyn ItemRepository>,
        users: Arc<dyn UserRepository>,
        audit: Arc<dyn AuditRepository>,
        events: Arc<dyn EventPublisher>,
        stale_after: Duration,
    ) -> Self {
        Self {
            groups,
            queues,
            items,
            users,
            audit,
            events,
            stale_after,
            gem_craft: None,
            trade_links: None,
            icons: None,
            locks: Mutex::new(HashMap::new()),
        }
    }

    /// Show craft versus buy on entries named like `Spark 21/20`.
    pub fn with_gem_craft(mut self, gem_craft: Arc<dyn CompareGemCraft>) -> Self {
        self.gem_craft = Some(gem_craft);
        self
    }

    /// Price entries from their trade links.
    pub fn with_trade_links(mut self, trade_links: Arc<dyn PriceTradeLinks>) -> Self {
        self.trade_links = Some(trade_links);
        self
    }

    /// Keep the last known image on each entry.
    pub fn with_icons(mut self, icons: Arc<dyn KeepEntryIcons>) -> Self {
        self.icons = Some(icons);
        self
    }

    /// The image to store on an entry just added or edited, if there is a
    /// new one. A guess from its name counts only when `name_is_new`, so it
    /// never replaces a real image.
    async fn new_icon(&self, entry: &QueueItem, name_is_new: bool) -> Option<ItemIcon> {
        let icons = self.icons.as_ref()?;
        let found = async {
            let group = self.groups.find_by_id(entry.group_id()).await?;
            let Some(group) = group else {
                return Ok(None);
            };
            if let Some(icon) = icons.find(group.league(), entry).await? {
                return Ok(Some(icon));
            }
            match entry.custom_name() {
                Some(name) if name_is_new || entry.icon().is_none() => icons.guess(name).await,
                _ => Ok(None),
            }
        };
        found
            .await
            .inspect_err(
                |e: &EntryIconError| warn!(error = %e, "could not look up an entry's image"),
            )
            .ok()
            .flatten()
    }

    /// Cached trade-link prices for entries with a trade link, in one query.
    async fn trade_prices(&self, entries: &[&QueueItem]) -> HashMap<QueueItemId, TradeLinkPrice> {
        let Some(links) = &self.trade_links else {
            return HashMap::new();
        };
        let linked: Vec<(&QueueItemId, &str)> = entries
            .iter()
            .filter_map(|e| Some((e.id(), e.trade_link()?)))
            .collect();
        if linked.is_empty() {
            return HashMap::new();
        }
        let urls: Vec<&str> = linked.iter().map(|(_, url)| *url).collect();
        match links.cached_many(&urls).await {
            Ok(prices) => linked
                .into_iter()
                .zip(prices)
                .map(|((id, _), price)| (id.clone(), price))
                .collect(),
            Err(err) => {
                warn!(error = %err, "could not read trade link prices");
                HashMap::new()
            }
        }
    }

    /// Craft-versus-buy views for entries that name a 21/20 gem, in a few
    /// queries however many there are.
    async fn gem_crafts(
        &self,
        league: &League,
        entries: &[&QueueItem],
    ) -> HashMap<QueueItemId, GemCraftView> {
        let Some(craft) = &self.gem_craft else {
            return HashMap::new();
        };
        let named: Vec<(&QueueItemId, GemTarget)> = entries
            .iter()
            .filter_map(|e| Some((e.id(), GemTarget::from_entry_name(e.custom_name()?)?)))
            .collect();
        if named.is_empty() {
            return HashMap::new();
        }
        let mut targets: Vec<GemTarget> = named.iter().map(|(_, t)| t.clone()).collect();
        targets.sort_by_key(GemTarget::key);
        targets.dedup_by_key(|t| t.key());
        match craft.compare_cached(league, &targets).await {
            Ok(views) => named
                .into_iter()
                .filter_map(|(id, t)| Some((id.clone(), views.get(&t.key())?.clone())))
                .collect(),
            Err(err) => {
                warn!(error = %err, "could not compare craft and buy");
                HashMap::new()
            }
        }
    }

    /// Views of `entries`, in order, with the divine rate they were priced
    /// with. Costs the same few queries however many entries there are.
    async fn views(
        &self,
        league: &League,
        entries: &[&QueueItem],
    ) -> Result<(Vec<EntryView>, Option<f64>), QueueServiceError> {
        let item_ids: Vec<PoeItemId> = entries
            .iter()
            .filter_map(|e| e.poe_item_id().cloned())
            .collect();
        let items = if item_ids.is_empty() {
            HashMap::new()
        } else {
            self.items.find_by_ids(league, &item_ids).await?
        };
        let mut user_ids: Vec<UserId> = entries.iter().map(|e| e.added_by().clone()).collect();
        user_ids.sort_by_key(|id| *id.as_uuid());
        user_ids.dedup();
        let names = if user_ids.is_empty() {
            HashMap::new()
        } else {
            self.users.display_names(&user_ids).await?
        };
        let rate = divine_rate(self.items.as_ref(), league).await?;
        let crafts = self.gem_crafts(league, entries).await;
        let trade_prices = self.trade_prices(entries).await;
        let views = entries
            .iter()
            .map(|e| self.entry_view(e, &items, &names, rate, &crafts, &trade_prices))
            .collect();
        Ok((views, rate))
    }

    /// Lock the group's queue and load it, checking the actor is a member.
    async fn begin(
        &self,
        actor: &UserId,
        group_id: &GroupId,
    ) -> Result<(OwnedMutexGuard<()>, GroupQueue), QueueServiceError> {
        let group = self
            .groups
            .find_by_id(group_id)
            .await?
            .ok_or(QueueServiceError::GroupNotFound)?;
        let access = group.access_for(Some(actor));
        if !access.can_view() {
            return Err(QueueServiceError::GroupNotFound);
        }
        if !access.can_modify() {
            return Err(QueueServiceError::NotAMember);
        }
        let lock = self
            .locks
            .lock()
            .expect("queue lock map poisoned")
            .entry(group_id.clone())
            .or_default()
            .clone();
        let guard = lock.lock_owned().await;
        let entries = self.queues.load(group_id).await?;
        Ok((guard, GroupQueue::load(group_id.clone(), entries)))
    }

    async fn commit(
        &self,
        queue: &GroupQueue,
        actor: &UserId,
        action: AuditAction,
        details: Option<String>,
    ) -> Result<(), QueueServiceError> {
        self.commit_with_icon(queue, actor, action, details, None)
            .await
    }

    async fn commit_with_icon(
        &self,
        queue: &GroupQueue,
        actor: &UserId,
        action: AuditAction,
        details: Option<String>,
        icon: Option<(QueueItemId, ItemIcon)>,
    ) -> Result<(), QueueServiceError> {
        self.queues.save(queue).await?;
        if let Some(icon) = icon {
            self.queues.remember_icons(&[icon]).await?;
        }
        let entry = AuditEntry::new(queue.group_id().clone(), actor.clone(), action, details);
        if let Err(e) = self.audit.append(&entry).await {
            warn!(%action, error = %e, "failed to write audit entry");
        }
        self.events.publish(DomainEvent::QueueChanged {
            group_id: queue.group_id().clone(),
        });
        Ok(())
    }

    /// Name for the activity log: custom name, else the catalogue item's name.
    async fn entry_name(&self, entry: &QueueItem) -> String {
        if let Some(name) = entry.custom_name() {
            return name.to_string();
        }
        match entry.poe_item_id() {
            Some(id) => self
                .items
                .find_by_id(id)
                .await
                .ok()
                .flatten()
                .map(|i| i.name().to_string())
                .unwrap_or_else(|| UNKNOWN_ITEM.to_string()),
            None => UNKNOWN_ITEM.to_string(),
        }
    }

    fn entry_view(
        &self,
        entry: &QueueItem,
        items: &HashMap<PoeItemId, PoeItem>,
        names: &HashMap<UserId, String>,
        rate: Option<f64>,
        crafts: &HashMap<QueueItemId, GemCraftView>,
        trade_prices: &HashMap<QueueItemId, TradeLinkPrice>,
    ) -> EntryView {
        let item = entry
            .poe_item_id()
            .and_then(|id| items.get(id))
            .map(|i| item_view(i, rate, self.stale_after));
        let display_name = entry
            .custom_name()
            .map(str::to_string)
            .or_else(|| item.as_ref().map(|i| i.name.clone()))
            .unwrap_or_else(|| UNKNOWN_ITEM.to_string());
        let gem_craft = crafts.get(entry.id()).cloned();
        let trade_price = trade_prices.get(entry.id()).cloned();
        let icon_url = item
            .as_ref()
            .map(|i| i.icon_url.clone())
            .filter(|u| !u.is_empty())
            .or_else(|| {
                let link = trade_price.as_ref().and_then(|p| p.icon.as_ref());
                let gem = gem_craft.as_ref().and_then(|g| g.icon.as_ref());
                link.or(gem)
                    .or(entry.icon())
                    .map(|i| i.as_str().to_string())
            })
            .unwrap_or_default();
        let category = trade_price
            .as_ref()
            .and_then(|p| p.category)
            .or_else(|| {
                let i = item.as_ref()?;
                ItemCategory::from_catalogue(&i.category, &i.name, i.base_type.as_deref())
            })
            .or_else(|| {
                let name = entry.custom_name()?;
                match GemTarget::from_entry_name(name) {
                    Some(_) => Some(ItemCategory::Gem),
                    None => ItemCategory::from_name(name),
                }
            });
        let listed_name = trade_price
            .as_ref()
            .filter(|_| item.is_none())
            .and_then(|p| p.unique_name.clone());
        EntryView {
            icon_url,
            category,
            listed_name,
            value: EntryValue::of(
                trade_price.as_ref(),
                item.as_ref(),
                gem_craft.as_ref(),
                rate,
            ),
            gem_craft,
            trade_price,
            id: entry.id().clone(),
            status: *entry.status(),
            position: entry.position().map(|p| p.as_i32()),
            display_name,
            custom_name: entry.custom_name().map(str::to_string),
            item,
            trade_link: entry.trade_link().map(str::to_string),
            notes: entry.notes().map(str::to_string),
            added_by_name: names
                .get(entry.added_by())
                .cloned()
                .unwrap_or_else(|| UNKNOWN_USER.to_string()),
            updated_at: *entry.updated_at(),
        }
    }
}

#[async_trait]
impl QueryQueue for QueueUseCase {
    async fn board(
        &self,
        group_id: &GroupId,
        viewer: Option<&UserId>,
        purchased: PurchasedShown,
    ) -> Result<BoardView, QueueServiceError> {
        let group = self
            .groups
            .find_by_id(group_id)
            .await?
            .ok_or(QueueServiceError::GroupNotFound)?;
        let access = group.access_for(viewer);
        if !access.can_view() {
            return Err(QueueServiceError::GroupNotFound);
        }

        let queue = GroupQueue::load(group_id.clone(), self.queues.load(group_id).await?);
        let (queued, staged, all_purchased) = (queue.queued(), queue.staged(), queue.purchased());
        let purchased_count = all_purchased.len();
        let shown = match purchased {
            PurchasedShown::Latest(n) => n.min(purchased_count),
            PurchasedShown::All => purchased_count,
        };
        let league = group.league();
        let wanted: Vec<&QueueItem> = queued
            .iter()
            .chain(&staged)
            .chain(&all_purchased[..shown])
            .copied()
            .collect();
        let (mut views, rate) = self.views(league, &wanted).await?;
        let purchased_views = views.split_off(queued.len() + staged.len());
        let staged_views = views.split_off(queued.len());
        let queued_views = views;
        let prices: Vec<Option<f64>> = queued_views
            .iter()
            .map(|e| e.value.map(|v| v.exalted))
            .collect();
        let queued_total_exalted: f64 = prices.iter().flatten().sum();

        Ok(BoardView {
            group_id: group_id.clone(),
            league: league.clone(),
            staged: staged_views,
            purchased: purchased_views,
            purchased_count,
            queued_total_divine: rate.map(|r| queued_total_exalted / r),
            queued_unpriced: prices.iter().filter(|p| p.is_none()).count(),
            queued_total_exalted,
            queued: queued_views,
            can_modify: access.can_modify(),
        })
    }

    async fn access(
        &self,
        group_id: &GroupId,
        viewer: Option<&UserId>,
    ) -> Result<BoardAccess, QueueServiceError> {
        let group = self
            .groups
            .find_by_id(group_id)
            .await?
            .ok_or(QueueServiceError::GroupNotFound)?;
        let access = group.access_for(viewer);
        if !access.can_view() {
            return Err(QueueServiceError::GroupNotFound);
        }
        Ok(BoardAccess {
            league: group.league().clone(),
            can_modify: access.can_modify(),
        })
    }

    async fn editable_entry(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
    ) -> Result<EntryView, QueueServiceError> {
        let access = self.access(group_id, Some(actor)).await?;
        if !access.can_modify {
            return Err(QueueServiceError::NotAMember);
        }
        let entry = self
            .queues
            .find_entry(group_id, entry)
            .await?
            .ok_or(QueueError::NotFound)?;
        if *entry.status() == QueueStatus::Purchased {
            return Err(QueueError::EditPurchased.into());
        }
        let (mut views, _) = self.views(&access.league, &[&entry]).await?;
        Ok(views.remove(0))
    }
}

#[async_trait]
impl ManageQueue for QueueUseCase {
    async fn add(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: NewEntry,
    ) -> Result<QueueItemId, QueueServiceError> {
        let details = EntryDetails::new(
            entry.custom_name.as_deref(),
            entry.trade_link.as_deref(),
            entry.notes.as_deref(),
        )?;
        if let Some(id) = &entry.poe_item_id {
            if self.items.find_by_id(id).await?.is_none() {
                return Err(QueueServiceError::ItemNotFound);
            }
        }
        let (_guard, mut queue) = self.begin(actor, group_id).await?;
        let id = queue.add(entry.poe_item_id, actor.clone(), details, entry.destination)?;
        let added = queue.get(&id).expect("just added");
        let name = self.entry_name(added).await;
        let icon = self.new_icon(added, true).await.map(|i| (id.clone(), i));
        let action = match entry.destination {
            Destination::Queue => AuditAction::ItemAddedToQueue,
            Destination::Staging => AuditAction::ItemAddedToStaging,
        };
        self.commit_with_icon(&queue, actor, action, Some(name), icon)
            .await?;
        Ok(id)
    }

    async fn promote(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
    ) -> Result<(), QueueServiceError> {
        let (_guard, mut queue) = self.begin(actor, group_id).await?;
        queue.promote(entry)?;
        let name = self.entry_name(queue.get(entry).expect("exists")).await;
        self.commit(&queue, actor, AuditAction::ItemPromotedToQueue, Some(name))
            .await
    }

    async fn demote(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
    ) -> Result<(), QueueServiceError> {
        let (_guard, mut queue) = self.begin(actor, group_id).await?;
        queue.demote(entry)?;
        let name = self.entry_name(queue.get(entry).expect("exists")).await;
        self.commit(&queue, actor, AuditAction::ItemDemotedToStaging, Some(name))
            .await
    }

    async fn mark_purchased(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
    ) -> Result<(), QueueServiceError> {
        let (_guard, mut queue) = self.begin(actor, group_id).await?;
        queue.mark_purchased(entry)?;
        let name = self.entry_name(queue.get(entry).expect("exists")).await;
        self.commit(&queue, actor, AuditAction::ItemMarkedPurchased, Some(name))
            .await
    }

    async fn remove(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
    ) -> Result<(), QueueServiceError> {
        let (_guard, mut queue) = self.begin(actor, group_id).await?;
        let removed = queue.remove(entry)?;
        let name = self.entry_name(&removed).await;
        let action = match removed.status() {
            QueueStatus::Staged => AuditAction::ItemRemovedFromStaging,
            QueueStatus::Queued | QueueStatus::Purchased => AuditAction::ItemRemovedFromQueue,
        };
        self.commit(&queue, actor, action, Some(name)).await
    }

    async fn move_entry(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
        target: QueueStatus,
        index: usize,
    ) -> Result<(), QueueServiceError> {
        let (_guard, mut queue) = self.begin(actor, group_id).await?;
        let outcome = queue.move_entry(entry, target, index)?;
        let name = self.entry_name(queue.get(entry).expect("exists")).await;
        let (action, details) = match outcome {
            MoveOutcome::Unchanged => return Ok(()),
            MoveOutcome::Reordered { from, to } => (
                AuditAction::QueueReordered,
                format!(
                    "{name}: #{} \u{2192} #{}",
                    from.as_i32() + 1,
                    to.as_i32() + 1
                ),
            ),
            MoveOutcome::Promoted => (AuditAction::ItemPromotedToQueue, name),
            MoveOutcome::Demoted => (AuditAction::ItemDemotedToStaging, name),
            MoveOutcome::Purchased => (AuditAction::ItemMarkedPurchased, name),
        };
        self.commit(&queue, actor, action, Some(details)).await
    }

    async fn edit(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
        edit: EntryEdit,
    ) -> Result<(), QueueServiceError> {
        let details = EntryDetails::new(
            edit.custom_name.as_deref(),
            edit.trade_link.as_deref(),
            edit.notes.as_deref(),
        )?;
        let (_guard, mut queue) = self.begin(actor, group_id).await?;
        let old_name = queue
            .get(entry)
            .and_then(|e| e.custom_name().map(str::to_string));
        queue.update_details(entry, details)?;
        let edited = queue.get(entry).expect("exists");
        let name = self.entry_name(edited).await;
        let renamed = edited.custom_name() != old_name.as_deref();
        let icon = self
            .new_icon(edited, renamed)
            .await
            .map(|i| (entry.clone(), i));
        self.commit_with_icon(&queue, actor, AuditAction::ItemUpdated, Some(name), icon)
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;

    use poe_queue_domain::group::entity::Group;
    use poe_queue_domain::group::value::Visibility;
    use poe_queue_domain::item::value::Price;
    use poe_queue_domain::queue::error::QueueError;

    use super::*;
    use crate::port::inbound::crafting::TradeLookup;
    use crate::port::outbound::events::RecordedEvents;
    use crate::testing::{
        display_name_of, Calls, MemAudit, MemDisplayNames, MemGroups, MemItems, MemQueues,
    };
    use poe_queue_domain::item::icon::ItemIcon;
    use poe_queue_domain::league::League;

    fn priced(api_id: &str, name: &str, ex: f64) -> PoeItem {
        let mut i = PoeItem::new(
            api_id.into(),
            name.into(),
            None,
            "currency".into(),
            format!("https://catalogue.test/{api_id}.png"),
            true,
        );
        i.update_price(Price::exalted(ex));
        i
    }

    struct Fixture {
        uc: QueueUseCase,
        audit: Arc<MemAudit>,
        events: Arc<RecordedEvents>,
        group: GroupId,
        owner: UserId,
        hh: PoeItemId,
    }

    async fn fixture() -> Fixture {
        fixture_with(None).await
    }

    async fn fixture_with(craft: Option<Arc<dyn CompareGemCraft>>) -> Fixture {
        fixture_full(craft, None).await
    }

    async fn fixture_full(
        craft: Option<Arc<dyn CompareGemCraft>>,
        links: Option<Arc<dyn PriceTradeLinks>>,
    ) -> Fixture {
        let owner = UserId::new();
        let group = Group::create("G", owner.clone(), League::standard()).unwrap();
        let groups = Arc::new(MemGroups::default());
        groups.create(&group).await.unwrap();
        let divine = priced("divine", "Divine Orb", 300.0);
        let hh = priced("unique/hh", "Headhunter", 120_000.0);
        let hh_id = hh.id().clone();
        let audit = Arc::new(MemAudit::default());
        let items = Arc::new(MemItems::default());
        items
            .upsert_catalogue(&League::standard(), &[divine, hh])
            .await
            .unwrap();
        let events = Arc::new(RecordedEvents::default());
        let uc = QueueUseCase::new(
            groups,
            Arc::new(MemQueues::default()),
            items,
            Arc::new(MemDisplayNames::default()),
            audit.clone(),
            events.clone(),
            Duration::minutes(60),
        );
        let uc = match craft {
            Some(c) => uc.with_gem_craft(c),
            None => uc,
        };
        let uc = match links {
            Some(l) => uc.with_trade_links(l),
            None => uc,
        };
        Fixture {
            uc,
            audit,
            events,
            group: group.id().clone(),
            owner,
            hh: hh_id,
        }
    }

    fn new_entry(item: Option<PoeItemId>, name: Option<&str>, dest: Destination) -> NewEntry {
        NewEntry {
            poe_item_id: item,
            custom_name: name.map(Into::into),
            trade_link: None,
            notes: None,
            destination: dest,
        }
    }

    #[tokio::test]
    async fn board_shows_entries_with_prices_and_totals() {
        let f = fixture().await;
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(Some(f.hh.clone()), None, Destination::Queue),
        )
        .await
        .unwrap();
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, Some("Doom Visor"), Destination::Queue),
        )
        .await
        .unwrap();
        f.uc.add(
            &f.owner,
            &f.group,
            new_entry(None, Some("Maybe"), Destination::Staging),
        )
        .await
        .unwrap();

        let board =
            f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
                .await
                .unwrap();
        assert!(board.can_modify);
        let names: Vec<_> = board
            .queued
            .iter()
            .map(|e| e.display_name.as_str())
            .collect();
        assert_eq!(names, ["Headhunter", "Doom Visor"]);
        assert_eq!(
            board.queued[0].item.as_ref().unwrap().price_divine,
            Some(400.0)
        );
        assert_eq!(board.queued[1].added_by_name, display_name_of(&f.owner));
        assert_eq!(board.staged[0].display_name, "Maybe");
        assert_eq!(board.queued_total_exalted, 120_000.0);
        assert_eq!(board.queued_total_divine, Some(400.0));
        assert_eq!(board.queued_unpriced, 1);

        let actions: Vec<_> = f.audit.entries().iter().map(|a| *a.action()).collect();
        assert_eq!(
            actions,
            [
                AuditAction::ItemAddedToQueue,
                AuditAction::ItemAddedToQueue,
                AuditAction::ItemAddedToStaging
            ]
        );
    }

    #[tokio::test]
    async fn lifecycle_and_reorder_audit() {
        let f = fixture().await;
        let a =
            f.uc.add(
                &f.owner,
                &f.group,
                new_entry(None, Some("A"), Destination::Queue),
            )
            .await
            .unwrap();
        let b =
            f.uc.add(
                &f.owner,
                &f.group,
                new_entry(None, Some("B"), Destination::Queue),
            )
            .await
            .unwrap();

        f.uc.move_entry(&f.owner, &f.group, &b, QueueStatus::Queued, 0)
            .await
            .unwrap();
        let last = f.audit.entries().last().unwrap().clone();
        assert_eq!(*last.action(), AuditAction::QueueReordered);
        assert_eq!(last.details(), Some("B: #2 \u{2192} #1"));

        // A no-op move writes and publishes nothing.
        let before = f.audit.entries().len();
        f.events.take();
        f.uc.move_entry(&f.owner, &f.group, &b, QueueStatus::Queued, 0)
            .await
            .unwrap();
        assert_eq!(f.audit.entries().len(), before);
        assert!(f.events.take().is_empty());

        f.uc.mark_purchased(&f.owner, &f.group, &b).await.unwrap();
        f.uc.demote(&f.owner, &f.group, &a).await.unwrap();
        let board =
            f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
                .await
                .unwrap();
        assert!(board.queued.is_empty());
        assert_eq!(board.purchased[0].display_name, "B");
        assert_eq!(board.staged[0].display_name, "A");

        f.uc.promote(&f.owner, &f.group, &a).await.unwrap();
        f.uc.remove(&f.owner, &f.group, &b).await.unwrap();
        let changed = DomainEvent::QueueChanged {
            group_id: f.group.clone(),
        };
        assert_eq!(f.events.take(), vec![changed; 4]);
        let board =
            f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
                .await
                .unwrap();
        assert_eq!(board.queued.len(), 1);
        assert!(board.purchased.is_empty());
    }

    #[tokio::test]
    async fn validation_and_errors() {
        let f = fixture().await;
        assert!(matches!(
            f.uc.add(
                &f.owner,
                &f.group,
                new_entry(Some(PoeItemId::new()), None, Destination::Queue)
            )
            .await,
            Err(QueueServiceError::ItemNotFound)
        ));
        assert!(matches!(
            f.uc.add(
                &f.owner,
                &f.group,
                new_entry(None, None, Destination::Queue)
            )
            .await,
            Err(QueueServiceError::Queue(QueueError::MissingItem))
        ));
        let mut bad = new_entry(None, Some("X"), Destination::Queue);
        bad.trade_link = Some("javascript:alert(1)".into());
        assert!(matches!(
            f.uc.add(&f.owner, &f.group, bad).await,
            Err(QueueServiceError::Queue(
                QueueError::InvalidTradeLink { .. }
            ))
        ));

        assert!(
            f.events.take().is_empty(),
            "rejected changes publish nothing"
        );

        let id =
            f.uc.add(
                &f.owner,
                &f.group,
                new_entry(None, Some("X"), Destination::Queue),
            )
            .await
            .unwrap();
        f.uc.edit(
            &f.owner,
            &f.group,
            &id,
            EntryEdit {
                custom_name: Some("Y".into()),
                trade_link: Some("https://www.pathofexile.com/trade2/search/poe2/x".into()),
                notes: Some("buy at 5 div".into()),
            },
        )
        .await
        .unwrap();
        let board =
            f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
                .await
                .unwrap();
        assert_eq!(board.queued[0].display_name, "Y");
        assert_eq!(board.queued[0].notes.as_deref(), Some("buy at 5 div"));
    }

    #[tokio::test]
    async fn access_control() {
        let f = fixture().await;
        let stranger = UserId::new();
        assert!(matches!(
            f.uc.board(&f.group, Some(&stranger), PurchasedShown::All)
                .await,
            Err(QueueServiceError::GroupNotFound)
        ));
        assert!(matches!(
            f.uc.add(
                &stranger,
                &f.group,
                new_entry(None, Some("X"), Destination::Queue)
            )
            .await,
            Err(QueueServiceError::GroupNotFound)
        ));

        // Public: strangers can view read-only but not modify.
        let mut group = f.uc.groups.find_by_id(&f.group).await.unwrap().unwrap();
        group.set_visibility(&f.owner, Visibility::Public).unwrap();
        f.uc.groups.save(&group).await.unwrap();
        let board =
            f.uc.board(&f.group, None, PurchasedShown::All)
                .await
                .unwrap();
        assert!(!board.can_modify);
        assert!(matches!(
            f.uc.add(
                &stranger,
                &f.group,
                new_entry(None, Some("X"), Destination::Queue)
            )
            .await,
            Err(QueueServiceError::NotAMember)
        ));
    }

    /// Records what it was asked and answers with an empty comparison.
    #[derive(Default)]
    struct AskedCraft(StdMutex<Vec<String>>);
    #[async_trait]
    impl CompareGemCraft for AskedCraft {
        async fn compare(
            &self,
            _: &League,
            _: &GemTarget,
            _: TradeLookup,
        ) -> Result<GemCraftView, crate::port::inbound::crafting::CraftServiceError> {
            unreachable!("boards compare in batches")
        }
        async fn compare_cached(
            &self,
            league: &League,
            targets: &[GemTarget],
        ) -> Result<HashMap<String, GemCraftView>, crate::port::inbound::crafting::CraftServiceError>
        {
            let mut asked = self.0.lock().unwrap();
            Ok(targets
                .iter()
                .map(|t| {
                    asked.push(t.name().to_string());
                    let view = GemCraftView {
                        league: league.clone(),
                        target: t.clone(),
                        kind: Default::default(),
                        recipe: poe_queue_domain::crafting::gem::CorruptionRecipe::LEVEL_21,
                        inputs: vec![],
                        estimate: None,
                        divine_rate: None,
                        buy: None,
                        search_url: None,
                        icon: None,
                        problem: None,
                        verdict: None,
                    };
                    (t.key(), view)
                })
                .collect())
        }
    }

    #[tokio::test]
    async fn gem_entries_compare_craft_and_buy_from_cache() {
        let craft = Arc::new(AskedCraft::default());
        let f = fixture_with(Some(craft.clone())).await;
        for (name, dest) in [
            ("Spark 21/20", Destination::Queue),
            ("Herald of Ice 21/20", Destination::Staging),
            ("Doom Visor", Destination::Queue),
            ("Arc 21/20", Destination::Queue),
        ] {
            f.uc.add(&f.owner, &f.group, new_entry(None, Some(name), dest))
                .await
                .unwrap();
        }
        let arc =
            f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
                .await
                .unwrap()
                .queued[2]
                .id
                .clone();
        f.uc.mark_purchased(&f.owner, &f.group, &arc).await.unwrap();
        craft.0.lock().unwrap().clear();

        let board =
            f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
                .await
                .unwrap();
        let mut asked = craft.0.lock().unwrap().clone();
        asked.sort();
        assert_eq!(
            asked,
            ["Arc", "Herald of Ice", "Spark"],
            "every 21/20 gem entry, purchased too, once, and never a trade search"
        );
        assert!(board.queued[0].gem_craft.is_some());
        assert!(board.queued[1].gem_craft.is_none(), "not a 21/20 gem");
        assert!(board.staged[0].gem_craft.is_some());
        assert!(board.purchased[0].gem_craft.is_some());
    }

    /// Spark has listings, Arc only a craft estimate, Frost Bomb neither.
    struct PricedCraft;
    #[async_trait]
    impl CompareGemCraft for PricedCraft {
        async fn compare(
            &self,
            _: &League,
            _: &GemTarget,
            _: TradeLookup,
        ) -> Result<GemCraftView, crate::port::inbound::crafting::CraftServiceError> {
            unreachable!("boards compare in batches")
        }
        async fn compare_cached(
            &self,
            league: &League,
            targets: &[GemTarget],
        ) -> Result<HashMap<String, GemCraftView>, crate::port::inbound::crafting::CraftServiceError>
        {
            Ok(targets
                .iter()
                .map(|t| (t.key(), Self::view(league, t)))
                .collect())
        }
    }
    impl PricedCraft {
        fn view(league: &League, target: &GemTarget) -> GemCraftView {
            let estimate = poe_queue_domain::crafting::gem::CraftEstimate {
                attempt_cost: 1.0,
                expected_attempts: 8.0,
                expected_cost: 90.0,
                unlucky_attempts: 18,
                unlucky_cost: 190.0,
            };
            let name = target.name();
            GemCraftView {
                league: league.clone(),
                target: target.clone(),
                kind: Default::default(),
                recipe: poe_queue_domain::crafting::gem::CorruptionRecipe::LEVEL_21,
                inputs: vec![],
                estimate: (name != "Frost Bomb").then_some(estimate),
                divine_rate: Some(300.0),
                buy: (name == "Spark").then(|| crate::port::inbound::crafting::BuyPrice {
                    exalted: 150.0,
                    divine: Some(0.5),
                    listings: 5,
                    fetched_at: chrono::Utc::now(),
                }),
                search_url: None,
                icon: ItemIcon::parse(&format!("https://web.poecdn.com/gem/{name}.png")),
                problem: None,
                verdict: None,
            }
        }
    }

    #[tokio::test]
    async fn gems_are_valued_at_market_price_then_craft_cost() {
        let f = fixture_with(Some(Arc::new(PricedCraft))).await;
        for name in ["Spark 21/20", "Arc 21/20", "Frost Bomb 21/20"] {
            f.uc.add(
                &f.owner,
                &f.group,
                new_entry(None, Some(name), Destination::Queue),
            )
            .await
            .unwrap();
        }
        let board =
            f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
                .await
                .unwrap();
        let values: Vec<_> = board.queued.iter().map(|e| e.value).collect();
        assert_eq!(
            values,
            [
                Some(EntryValue {
                    exalted: 150.0,
                    divine: Some(0.5),
                    source: crate::port::inbound::queue::ValueSource::Market,
                }),
                Some(EntryValue {
                    exalted: 90.0,
                    divine: Some(0.3),
                    source: crate::port::inbound::queue::ValueSource::Craft,
                }),
                None,
            ],
            "market first, then the craft estimate"
        );
        assert_eq!(board.queued_total_exalted, 240.0);
        assert_eq!(board.queued_unpriced, 1);
    }

    /// Links ending in `/priced` are worth 600 exalted; others have no
    /// listings. Records the links it was asked about.
    #[derive(Default)]
    struct FakeLinks(StdMutex<Vec<String>>);
    #[async_trait]
    impl PriceTradeLinks for FakeLinks {
        async fn cached_many(
            &self,
            links: &[&str],
        ) -> Result<Vec<TradeLinkPrice>, crate::port::inbound::trade_link::TradeLinkServiceError>
        {
            use crate::port::inbound::trade_link::TradeLinkProblem;
            self.0
                .lock()
                .unwrap()
                .extend(links.iter().map(|l| l.to_string()));
            Ok(links
                .iter()
                .map(|link| {
                    let priced = link.ends_with("/priced");
                    TradeLinkPrice {
                        league: Some(League::standard()),
                        exalted: priced.then_some(600.0),
                        listings: if priced { 9 } else { 0 },
                        fetched_at: None,
                        icon: priced
                            .then(|| ItemIcon::parse("https://web.poecdn.com/link/item.png"))
                            .flatten(),
                        category: None,
                        unique_name: priced.then(|| "Headhunter".to_string()),
                        problem: (!priced).then_some(TradeLinkProblem::NoListings),
                    }
                })
                .collect())
        }
    }

    #[tokio::test]
    async fn trade_links_come_first_then_catalogue_then_gem_prices() {
        use crate::port::inbound::queue::ValueSource;
        let links = Arc::new(FakeLinks::default());
        let f = fixture_full(Some(Arc::new(PricedCraft)), Some(links.clone())).await;
        let link = |id: &str| {
            Some(format!(
                "https://www.pathofexile.com/trade2/search/poe2/Standard/{id}"
            ))
        };
        let entries = [
            (Some(f.hh.clone()), None, link("priced")),
            (Some(f.hh.clone()), None, link("empty")),
            (None, Some("Spark 21/20"), link("priced")),
            (None, Some("Arc 21/20"), None),
            (None, Some("Doom Visor"), link("empty")),
            (None, Some("Bought"), link("priced")),
        ];
        for (item, name, trade_link) in entries {
            let mut e = new_entry(item, name, Destination::Queue);
            e.trade_link = trade_link;
            f.uc.add(&f.owner, &f.group, e).await.unwrap();
        }
        let board =
            f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
                .await
                .unwrap();
        let bought = board.queued[5].id.clone();
        f.uc.mark_purchased(&f.owner, &f.group, &bought)
            .await
            .unwrap();
        links.0.lock().unwrap().clear();

        let board =
            f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
                .await
                .unwrap();
        let asked = links.0.lock().unwrap().len();
        assert_eq!(asked, 5, "every entry with a link, purchased too");
        let values: Vec<_> = board
            .queued
            .iter()
            .map(|e| e.value.map(|v| (v.exalted, v.source)))
            .collect();
        assert_eq!(
            values,
            [
                Some((600.0, ValueSource::TradeLink)),
                Some((120_000.0, ValueSource::Catalogue)),
                Some((600.0, ValueSource::TradeLink)),
                Some((90.0, ValueSource::Craft)),
                None,
            ],
            "a priced link beats the catalogue and gem prices; an unpriced one falls back"
        );
        assert_eq!(board.queued[0].value.unwrap().divine, Some(2.0));
        assert!(board.queued[4]
            .trade_price
            .as_ref()
            .unwrap()
            .problem
            .is_some());
        assert_eq!(
            board.purchased[0].value.map(|v| (v.exalted, v.source)),
            Some((600.0, ValueSource::TradeLink)),
            "a purchased entry keeps its link's price"
        );
        assert_eq!(
            board.purchased[0].icon_url,
            "https://web.poecdn.com/link/item.png"
        );
        assert_eq!(board.queued_total_exalted, 121_290.0);

        let icons: Vec<_> = board.queued.iter().map(|e| e.icon_url.as_str()).collect();
        let catalogue = "https://catalogue.test/unique/hh.png";
        assert_eq!(
            icons,
            [
                catalogue,
                catalogue,
                "https://web.poecdn.com/link/item.png",
                "https://web.poecdn.com/gem/Arc.png",
                "",
            ],
            "the catalogue's image first, then the trade link's, then the gem's"
        );
        let names: Vec<_> = board
            .queued
            .iter()
            .map(|e| e.listed_name.as_deref())
            .collect();
        assert_eq!(
            names,
            [None, None, Some("Headhunter"), None, None],
            "listed names only for custom entries"
        );
        assert_eq!(board.queued_unpriced, 1);
    }

    #[tokio::test]
    async fn moves_between_lists_are_audited_like_the_buttons() {
        let f = fixture().await;
        let add = |name: &'static str, dest| {
            f.uc.add(&f.owner, &f.group, new_entry(None, Some(name), dest))
        };
        let a = add("A", Destination::Queue).await.unwrap();
        add("B", Destination::Queue).await.unwrap();
        let s = add("S", Destination::Staging).await.unwrap();
        f.events.take();
        let last = || f.audit.entries().last().unwrap().clone();

        // Staging → queue at index 0.
        f.uc.move_entry(&f.owner, &f.group, &s, QueueStatus::Queued, 0)
            .await
            .unwrap();
        assert_eq!(*last().action(), AuditAction::ItemPromotedToQueue);
        assert_eq!(last().details(), Some("S"));
        let board =
            f.uc.board(&f.group, Some(&f.owner), PurchasedShown::All)
                .await
                .unwrap();
        let names: Vec<_> = board
            .queued
            .iter()
            .map(|e| e.display_name.as_str())
            .collect();
        assert_eq!(names, ["S", "A", "B"]);

        // Queue → purchased, then purchased → staging (undo).
        f.uc.move_entry(&f.owner, &f.group, &a, QueueStatus::Purchased, 0)
            .await
            .unwrap();
        assert_eq!(*last().action(), AuditAction::ItemMarkedPurchased);
        f.uc.move_entry(&f.owner, &f.group, &a, QueueStatus::Staged, 0)
            .await
            .unwrap();
        assert_eq!(*last().action(), AuditAction::ItemDemotedToStaging);
        assert_eq!(f.events.take().len(), 3);

        // Rejected and no-op moves write and publish nothing.
        let before = f.audit.entries().len();
        assert!(matches!(
            f.uc.move_entry(&f.owner, &f.group, &a, QueueStatus::Purchased, 0)
                .await,
            Err(QueueServiceError::Queue(
                QueueError::InvalidTransition { .. }
            ))
        ));
        f.uc.move_entry(&f.owner, &f.group, &a, QueueStatus::Staged, 3)
            .await
            .unwrap();
        assert_eq!(f.audit.entries().len(), before);
        assert!(f.events.take().is_empty());
    }

    /// Never searches: boards read cached prices only.
    struct NoTrade;
    #[async_trait]
    impl crate::port::outbound::trade::TradeSearch for NoTrade {
        async fn gem_listings(
            &self,
            _: &League,
            _: &GemTarget,
        ) -> Result<
            crate::port::outbound::trade::GemListings,
            crate::port::outbound::trade::TradeError,
        > {
            unreachable!("boards don't search")
        }
        async fn link_listings(
            &self,
            _: &poe_queue_domain::trade::TradeSearchLink,
        ) -> Result<
            crate::port::outbound::trade::SearchListings,
            crate::port::outbound::trade::TradeError,
        > {
            unreachable!("boards don't search")
        }
        fn link_category(
            &self,
            _: &poe_queue_domain::trade::TradeSearchLink,
        ) -> Option<ItemCategory> {
            None
        }
    }

    /// Repository calls to render a board with `n` priced 21/20 gems, `n`
    /// priced trade links and `n` purchased gems.
    async fn board_calls(n: usize) -> usize {
        use crate::port::outbound::gem_price_repo::{GemPriceRecord, GemPriceRepository};
        use crate::port::outbound::trade_link_price_repo::{
            LinkSearchOutcome, TradeLinkPriceRecord, TradeLinkPriceRepository,
        };
        use crate::testing::{MemGemPrices, MemLinkPrices};
        use crate::usecase::crafting::GemCraftUseCase;
        use crate::usecase::trade_link::TradeLinkPriceUseCase;
        use poe_queue_domain::trade::TradeSearchLink;

        let league = League::standard();
        let owner = UserId::new();
        let group = Group::create("G", owner.clone(), league.clone()).unwrap();
        let groups = Arc::new(MemGroups::default());
        groups.create(&group).await.unwrap();
        let items = Arc::new(MemItems::default());
        let catalogue: Vec<PoeItem> = [
            ("divine", 300.0),
            ("gcp", 3.0),
            ("perfect-jewellers-orb", 150.0),
            ("vaal", 5.0),
            ("uncut-skill-gem-18", 1.0),
            ("uncut-skill-gem-20", 900.0),
            ("uncut-spirit-gem-18", 10.0),
            ("uncut-spirit-gem-20", 900.0),
        ]
        .iter()
        .map(|(api, ex)| priced(api, api, *ex))
        .collect();
        items.upsert_catalogue(&league, &catalogue).await.unwrap();
        let queues = Arc::new(MemQueues::default());
        let users = Arc::new(MemDisplayNames::default());
        let gem_prices = Arc::new(MemGemPrices::default());
        let link_prices = Arc::new(MemLinkPrices::default());
        let events = Arc::new(RecordedEvents::default());
        let craft = GemCraftUseCase::new(
            items.clone(),
            gem_prices.clone(),
            Arc::new(NoTrade),
            queues.clone(),
            events.clone(),
            Duration::minutes(15),
        );
        let links = TradeLinkPriceUseCase::new(
            items.clone(),
            link_prices.clone(),
            Arc::new(NoTrade),
            queues.clone(),
            events.clone(),
            Duration::minutes(15),
        );
        let uc = QueueUseCase::new(
            groups.clone(),
            queues.clone(),
            items.clone(),
            users.clone(),
            Arc::new(MemAudit::default()),
            events,
            Duration::minutes(60),
        )
        .with_gem_craft(Arc::new(craft))
        .with_trade_links(Arc::new(links));

        for i in 0..n {
            let name = format!("Gem{i}");
            let target = GemTarget::new(&name).unwrap();
            gem_prices
                .save(&GemPriceRecord {
                    league: league.clone(),
                    target: target.clone(),
                    known: true,
                    kind: None,
                    price_exalted: Some(100.0),
                    listings: 3,
                    search_url: String::new(),
                    icon: None,
                    fetched_at: chrono::Utc::now(),
                })
                .await
                .unwrap();
            let link = format!("https://www.pathofexile.com/trade2/search/poe2/Standard/id{i}");
            link_prices
                .save(&TradeLinkPriceRecord {
                    link: TradeSearchLink::parse(&link).unwrap(),
                    outcome: LinkSearchOutcome::Priced,
                    price_exalted: Some(50.0),
                    listings: 5,
                    icon: None,
                    unique_name: None,
                    fetched_at: chrono::Utc::now(),
                })
                .await
                .unwrap();
            let gem = new_entry(None, Some(&format!("{name} 21/20")), Destination::Queue);
            uc.add(&owner, group.id(), gem).await.unwrap();
            let mut linked = new_entry(None, Some(&format!("Linked{i}")), Destination::Queue);
            linked.trade_link = Some(link);
            uc.add(&owner, group.id(), linked).await.unwrap();
            let bought = new_entry(None, Some(&format!("Gem{i} 21/20")), Destination::Queue);
            let id = uc.add(&owner, group.id(), bought).await.unwrap();
            uc.mark_purchased(&owner, group.id(), &id).await.unwrap();
        }
        let before = [
            &groups.calls,
            &items.calls,
            &queues.calls,
            &users.calls,
            &gem_prices.calls,
            &link_prices.calls,
        ]
        .map(Calls::count)
        .iter()
        .sum::<usize>();
        let board = uc
            .board(group.id(), Some(&owner), PurchasedShown::Latest(5))
            .await
            .unwrap();
        assert!(board.queued.iter().all(|e| e.value.is_some()));
        let after = [
            &groups.calls,
            &items.calls,
            &queues.calls,
            &users.calls,
            &gem_prices.calls,
            &link_prices.calls,
        ]
        .map(Calls::count)
        .iter()
        .sum::<usize>();
        after - before
    }

    #[tokio::test]
    async fn rendering_a_board_costs_the_same_however_many_entries_it_has() {
        let (few, many) = (board_calls(1).await, board_calls(10).await);
        eprintln!("board render repository calls: 1 -> {few}, 10 -> {many}");
        assert_eq!(few, many);
    }
}
