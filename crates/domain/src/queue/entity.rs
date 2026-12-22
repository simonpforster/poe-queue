use crate::time::{Timestamp, now};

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
    created_at: Timestamp,
    updated_at: Timestamp,
}

/// The persisted fields of a [`QueueItem`], for rebuilding one from storage.
#[derive(Debug, Clone)]
pub struct QueueItemRecord {
    pub id: QueueItemId,
    pub group_id: GroupId,
    pub poe_item_id: Option<PoeItemId>,
    pub custom_name: Option<String>,
    pub trade_link: Option<String>,
    pub position: Option<Position>,
    pub status: QueueStatus,
    pub added_by: UserId,
    pub notes: Option<String>,
    pub icon: Option<ItemIcon>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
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
        let now = now();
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

    #[must_use]
    pub fn reconstitute(record: QueueItemRecord) -> Self {
        let QueueItemRecord {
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
        } = record;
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
        self.updated_at = now();
    }

    #[must_use]
    pub fn id(&self) -> &QueueItemId {
        &self.id
    }

    #[must_use]
    pub fn group_id(&self) -> &GroupId {
        &self.group_id
    }

    #[must_use]
    pub fn poe_item_id(&self) -> Option<&PoeItemId> {
        self.poe_item_id.as_ref()
    }

    #[must_use]
    pub fn custom_name(&self) -> Option<&str> {
        self.custom_name.as_deref()
    }

    #[must_use]
    pub fn trade_link(&self) -> Option<&str> {
        self.trade_link.as_deref()
    }

    #[must_use]
    pub fn position(&self) -> Option<&Position> {
        self.position.as_ref()
    }

    #[must_use]
    pub fn status(&self) -> &QueueStatus {
        &self.status
    }

    #[must_use]
    pub fn added_by(&self) -> &UserId {
        &self.added_by
    }

    #[must_use]
    pub fn notes(&self) -> Option<&str> {
        self.notes.as_deref()
    }

    #[must_use]
    pub fn icon(&self) -> Option<&ItemIcon> {
        self.icon.as_ref()
    }

    #[must_use]
    pub fn created_at(&self) -> &Timestamp {
        &self.created_at
    }

    #[must_use]
    pub fn updated_at(&self) -> &Timestamp {
        &self.updated_at
    }
}
