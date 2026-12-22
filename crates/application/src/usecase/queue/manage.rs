use async_trait::async_trait;
use poe_queue_domain::audit::value::AuditAction;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::queue::aggregate::MoveOutcome;
use poe_queue_domain::queue::value::{Destination, EntryDetails, QueueItemId, QueueStatus};
use poe_queue_domain::user::value::UserId;

use super::QueueUseCase;
use crate::port::inbound::queue::{EntryEdit, ManageQueue, NewEntry, QueueServiceError};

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
