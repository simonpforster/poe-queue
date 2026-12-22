use std::sync::Arc;

use poe_queue_domain::audit::entity::AuditEntry;
use poe_queue_domain::audit::value::AuditAction;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::queue::aggregate::GroupQueue;
use poe_queue_domain::queue::entity::QueueItem;
use poe_queue_domain::queue::value::QueueItemId;
use poe_queue_domain::time::Duration;
use poe_queue_domain::user::value::UserId;
use tokio::sync::OwnedMutexGuard;
use tracing::warn;

use super::keyed_locks::KeyedLocks;
use crate::port::inbound::crafting::CompareGemCraft;
use crate::port::inbound::entry_icon::{EntryIconError, KeepEntryIcons};
use crate::port::inbound::queue::QueueServiceError;
use crate::port::inbound::trade_link::PriceTradeLinks;
use crate::port::outbound::RepoError;
use crate::port::outbound::audit_repo::AuditRepository;
use crate::port::outbound::events::EventPublisher;
use crate::port::outbound::group_repo::GroupRepository;
use crate::port::outbound::item_repo::ItemRepository;
use crate::port::outbound::queue_repo::QueueRepository;
use crate::port::outbound::user_repo::UserRepository;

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
    locks: KeyedLocks<GroupId>,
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
            locks: KeyedLocks::new(),
        }
    }

    /// Show craft versus buy on entries named like `Spark 21/20`.
    #[must_use]
    pub fn with_gem_craft(mut self, gem_craft: Arc<dyn CompareGemCraft>) -> Self {
        self.gem_craft = Some(gem_craft);
        self
    }

    /// Price entries from their trade links.
    #[must_use]
    pub fn with_trade_links(mut self, trade_links: Arc<dyn PriceTradeLinks>) -> Self {
        self.trade_links = Some(trade_links);
        self
    }

    /// Keep the last known image on each entry.
    #[must_use]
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
        let guard = self.locks.lock(group_id).await;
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
                .map_or_else(|| UNKNOWN_ITEM.to_string(), |i| i.name().to_string()),
            None => UNKNOWN_ITEM.to_string(),
        }
    }
}

mod board;
mod manage;

#[cfg(test)]
mod tests;
