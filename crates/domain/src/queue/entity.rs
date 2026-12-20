use chrono::{DateTime, Utc};

use super::value::{Position, QueueItemId, QueueStatus};
use crate::group::value::GroupId;
use crate::item::value::PoeItemId;
use crate::user::value::UserId;

#[derive(Debug, Clone)]
pub struct QueueItem {
    id: QueueItemId,
    group_id: GroupId,
    poe_item_id: PoeItemId,
    custom_name: Option<String>,
    trade_link: Option<String>,
    position: Option<Position>,
    status: QueueStatus,
    added_by: UserId,
    notes: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl QueueItem {
    pub fn stage(
        group_id: GroupId,
        poe_item_id: PoeItemId,
        added_by: UserId,
        custom_name: Option<String>,
        trade_link: Option<String>,
        notes: Option<String>,
    ) -> Self {
        let now = Utc::now();
        Self {
            id: QueueItemId::new(),
            group_id,
            poe_item_id,
            custom_name,
            trade_link,
            position: None,
            status: QueueStatus::Staged,
            added_by,
            notes,
            created_at: now,
            updated_at: now,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn reconstitute(
        id: QueueItemId,
        group_id: GroupId,
        poe_item_id: PoeItemId,
        custom_name: Option<String>,
        trade_link: Option<String>,
        position: Option<Position>,
        status: QueueStatus,
        added_by: UserId,
        notes: Option<String>,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id,
            group_id,
            poe_item_id,
            custom_name,
            trade_link,
            position,
            status,
            added_by,
            notes,
            created_at,
            updated_at,
        }
    }

    pub fn promote_to_queue(&mut self, position: Position) {
        self.status = QueueStatus::Queued;
        self.position = Some(position);
        self.updated_at = Utc::now();
    }

    pub fn demote_to_staging(&mut self) {
        self.status = QueueStatus::Staged;
        self.position = None;
        self.updated_at = Utc::now();
    }

    pub fn mark_purchased(&mut self) {
        self.status = QueueStatus::Purchased;
        self.updated_at = Utc::now();
    }

    pub fn reposition(&mut self, new_position: Position) {
        self.position = Some(new_position);
        self.updated_at = Utc::now();
    }

    pub fn set_trade_link(&mut self, link: Option<String>) {
        self.trade_link = link;
        self.updated_at = Utc::now();
    }

    pub fn set_custom_name(&mut self, name: Option<String>) {
        self.custom_name = name;
        self.updated_at = Utc::now();
    }

    pub fn id(&self) -> &QueueItemId {
        &self.id
    }

    pub fn group_id(&self) -> &GroupId {
        &self.group_id
    }

    pub fn poe_item_id(&self) -> &PoeItemId {
        &self.poe_item_id
    }

    pub fn custom_name(&self) -> Option<&str> {
        self.custom_name.as_deref()
    }

    pub fn trade_link(&self) -> Option<&str> {
        self.trade_link.as_deref()
    }

    pub fn position(&self) -> Option<&Position> {
        self.position.as_ref()
    }

    pub fn status(&self) -> &QueueStatus {
        &self.status
    }

    pub fn added_by(&self) -> &UserId {
        &self.added_by
    }

    pub fn notes(&self) -> Option<&str> {
        self.notes.as_deref()
    }

    pub fn created_at(&self) -> &DateTime<Utc> {
        &self.created_at
    }

    pub fn updated_at(&self) -> &DateTime<Utc> {
        &self.updated_at
    }
}
