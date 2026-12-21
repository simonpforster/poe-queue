use async_trait::async_trait;
use chrono::{DateTime, Utc};
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::item::value::PoeItemId;
use poe_queue_domain::league::League;
use poe_queue_domain::queue::error::QueueError;
use poe_queue_domain::queue::value::{Destination, QueueItemId, QueueStatus};
use poe_queue_domain::user::value::UserId;

use super::crafting::GemCraftView;
use super::item::ItemView;

#[derive(Debug, thiserror::Error)]
pub enum QueueServiceError {
    /// The group doesn't exist or the caller may not see it.
    #[error("group not found")]
    GroupNotFound,
    #[error("only group members can change the queue")]
    NotAMember,
    #[error("item not found")]
    ItemNotFound,
    #[error(transparent)]
    Queue(#[from] QueueError),
    #[error("internal error: {0}")]
    Internal(String),
}

#[derive(Debug, Clone)]
pub struct EntryView {
    pub id: QueueItemId,
    pub status: QueueStatus,
    /// 0-based position, for queued entries.
    pub position: Option<i32>,
    /// The custom name if set, otherwise the catalogue item's name.
    pub display_name: String,
    pub custom_name: Option<String>,
    /// Catalogue item with its current price; `None` for custom entries.
    pub item: Option<ItemView>,
    pub trade_link: Option<String>,
    pub notes: Option<String>,
    /// Craft versus buy, for queued and staged entries named like
    /// `Spark 21/20` (ADR 0011). Uses cached trade prices only.
    pub gem_craft: Option<GemCraftView>,
    pub added_by_name: String,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct BoardView {
    pub group_id: GroupId,
    /// Prices are in this league.
    pub league: League,
    pub queued: Vec<EntryView>,
    pub staged: Vec<EntryView>,
    pub purchased: Vec<EntryView>,
    /// Sum of priced queued entries, in exalted.
    pub queued_total_exalted: f64,
    pub queued_total_divine: Option<f64>,
    /// Queued entries without a price (custom entries or unpriced items).
    pub queued_unpriced: usize,
    pub can_modify: bool,
}

#[derive(Debug, Clone)]
pub struct NewEntry {
    pub poe_item_id: Option<PoeItemId>,
    pub custom_name: Option<String>,
    pub trade_link: Option<String>,
    pub notes: Option<String>,
    pub destination: Destination,
}

#[derive(Debug, Clone, Default)]
pub struct EntryEdit {
    pub custom_name: Option<String>,
    pub trade_link: Option<String>,
    pub notes: Option<String>,
}

#[async_trait]
pub trait QueryQueue: Send + Sync {
    async fn board(
        &self,
        group_id: &GroupId,
        viewer: Option<&UserId>,
    ) -> Result<BoardView, QueueServiceError>;
}

#[async_trait]
pub trait ManageQueue: Send + Sync {
    async fn add(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: NewEntry,
    ) -> Result<QueueItemId, QueueServiceError>;
    async fn promote(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
    ) -> Result<(), QueueServiceError>;
    async fn demote(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
    ) -> Result<(), QueueServiceError>;
    async fn mark_purchased(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
    ) -> Result<(), QueueServiceError>;
    async fn remove(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
    ) -> Result<(), QueueServiceError>;
    /// Move an entry to the `target` list, at a 0-based `index` when that is
    /// the queue (staging and purchased are unordered). One change, audited
    /// as the matching button would be: reordered, promoted, demoted or
    /// marked purchased.
    async fn move_entry(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
        target: QueueStatus,
        index: usize,
    ) -> Result<(), QueueServiceError>;
    async fn edit(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
        edit: EntryEdit,
    ) -> Result<(), QueueServiceError>;
}
