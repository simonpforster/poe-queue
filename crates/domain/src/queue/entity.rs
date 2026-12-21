use chrono::{DateTime, Utc};

use super::value::{EntryDetails, Position, QueueItemId, QueueStatus};
use crate::group::value::GroupId;
use crate::item::icon::ItemIcon;
use crate::item::value::PoeItemId;
use crate::user::value::UserId;

/// One entry in a group's queue or staging area. State changes go through
/// [`super::aggregate::GroupQueue`], which owns the ordering invariants.
#[derive(Debug, Clone)]
pub struct QueueItem {
    id: QueueItemId,
    group_id: GroupId,
    /// `None` for custom entries (e.g. rares) identified only by their name.
    poe_item_id: Option<PoeItemId>,
    custom_name: Option<String>,
    trade_link: Option<String>,
    position: Option<Position>,
    status: QueueStatus,
    added_by: UserId,
    notes: Option<String>,
    /// The last image found for the entry; storage updates it separately, as
    /// lookups finish (ADR 0013).
    icon: Option<ItemIcon>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl QueueItem {
    pub(super) fn new(
        group_id: GroupId,
        poe_item_id: Option<PoeItemId>,
        added_by: UserId,
        details: EntryDetails,
        status: QueueStatus,
        position: Option<Position>,
    ) -> Self {
        let now = Utc::now();
        Self {
            id: QueueItemId::new(),
            group_id,
            poe_item_id,
            custom_name: details.custom_name,
            trade_link: details.trade_link,
            position,
            status,
            added_by,
            notes: details.notes,
            icon: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn reconstitute(
        id: QueueItemId,
        group_id: GroupId,
        poe_item_id: Option<PoeItemId>,
        custom_name: Option<String>,
        trade_link: Option<String>,
        position: Option<Position>,
        status: QueueStatus,
        added_by: UserId,
        notes: Option<String>,
        icon: Option<ItemIcon>,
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
            icon,
            created_at,
            updated_at,
        }
    }

    pub(super) fn set_status(&mut self, status: QueueStatus, position: Option<Position>) {
        self.status = status;
        self.position = position;
        self.touch();
    }

    /// Renumbering doesn't count as a user edit, so `updated_at` is unchanged.
    pub(super) fn set_position(&mut self, position: Option<Position>) {
        self.position = position;
    }

    pub(super) fn set_details(&mut self, details: EntryDetails) {
        self.custom_name = details.custom_name;
        self.trade_link = details.trade_link;
        self.notes = details.notes;
        self.touch();
    }

    fn touch(&mut self) {
        self.updated_at = Utc::now();
    }

    pub fn id(&self) -> &QueueItemId {
        &self.id
    }

    pub fn group_id(&self) -> &GroupId {
        &self.group_id
    }

    pub fn poe_item_id(&self) -> Option<&PoeItemId> {
        self.poe_item_id.as_ref()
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

    pub fn icon(&self) -> Option<&ItemIcon> {
        self.icon.as_ref()
    }

    pub fn created_at(&self) -> &DateTime<Utc> {
        &self.created_at
    }

    pub fn updated_at(&self) -> &DateTime<Utc> {
        &self.updated_at
    }
}
