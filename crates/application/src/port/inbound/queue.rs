use async_trait::async_trait;
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::item::value::PoeItemId;
use poe_queue_domain::league::League;
use poe_queue_domain::queue::error::QueueError;
use poe_queue_domain::queue::value::{Destination, QueueItemId, QueueStatus};
use poe_queue_domain::time::Timestamp;
use poe_queue_domain::user::value::UserId;

use super::crafting::GemCraftView;
use super::item::ItemView;
use super::trade_link::TradeLinkPrice;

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
    /// Craft versus buy, for entries named like `Spark 21/20` (ADR 0011).
    /// Uses cached trade prices only, so purchased entries keep theirs.
    pub gem_craft: Option<GemCraftView>,
    /// The trade link's price, for entries with a link (ADR 0012). Uses
    /// cached trade searches only.
    pub trade_price: Option<TradeLinkPrice>,
    /// The entry's image: the catalogue item's, else the item's on the
    /// trade link's listings, else the 21/20 gem's on trade, else the last
    /// one the entry had (ADR 0013). Empty when there has never been one.
    pub icon_url: String,
    /// What kind of item it is, as far as anything tells: pictures entries
    /// without an image.
    pub category: Option<ItemCategory>,
    /// What the entry is worth, when anything prices it.
    pub value: Option<EntryValue>,
    pub added_by_name: String,
    pub updated_at: Timestamp,
}

/// An entry's value in exalted, and where it comes from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EntryValue {
    pub exalted: f64,
    /// The same value in Divine Orbs, when the divine rate is known.
    pub divine: Option<f64>,
    pub source: ValueSource,
}

/// Where an entry's value comes from, in order of preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValueSource {
    /// Instant buyout listings of the entry's trade link.
    TradeLink,
    /// The catalogue item's price.
    Catalogue,
    /// Trade listings of a 21/20 gem.
    Market,
    /// The expected cost of crafting a 21/20 gem, when nobody sells one.
    Craft,
}

impl EntryValue {
    /// The trade link's price; else the catalogue price; else, for a 21/20
    /// gem, the market price, then the expected craft cost (ADR 0011, 0012).
    /// `divine_rate` converts the trade link's price.
    #[must_use]
    pub fn of(
        trade: Option<&TradeLinkPrice>,
        item: Option<&ItemView>,
        gem: Option<&GemCraftView>,
        divine_rate: Option<f64>,
    ) -> Option<Self> {
        if let Some(exalted) = trade.and_then(|t| t.exalted) {
            return Some(Self {
                exalted,
                divine: divine_rate.map(|r| exalted / r),
                source: ValueSource::TradeLink,
            });
        }
        if let Some(i) = item
            && let Some(exalted) = i.price_exalted
        {
            return Some(Self {
                exalted,
                divine: i.price_divine,
                source: ValueSource::Catalogue,
            });
        }
        let gem = gem?;
        let (exalted, source) = match (&gem.buy, &gem.estimate) {
            (Some(b), _) => (b.exalted, ValueSource::Market),
            (None, Some(e)) => (e.expected_cost, ValueSource::Craft),
            (None, None) => return None,
        };
        Some(Self {
            exalted,
            divine: gem.divine_rate.map(|r| exalted / r),
            source,
        })
    }
}

#[derive(Debug, Clone)]
pub struct BoardView {
    pub group_id: GroupId,
    /// Prices are in this league.
    pub league: League,
    pub queued: Vec<EntryView>,
    pub staged: Vec<EntryView>,
    /// The purchased entries asked for, newest first.
    pub purchased: Vec<EntryView>,
    /// All purchased entries, shown or not.
    pub purchased_count: usize,
    /// Sum of queued entries' values, in exalted.
    pub queued_total_exalted: f64,
    pub queued_total_divine: Option<f64>,
    /// Queued entries without a value (custom entries or unpriced items).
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

/// How many purchased entries a board loads and prices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurchasedShown {
    /// The most recent ones.
    Latest(usize),
    All,
}

/// One line of the stream overlay: what shows, and nothing more (no names of
/// who added it, no notes or links).
#[derive(Debug, Clone, PartialEq)]
pub struct OverlayEntry {
    pub icon_url: String,
    pub category: Option<ItemCategory>,
    /// Worth in Divine Orbs; `None` when nothing prices the entry or the
    /// divine rate is unknown.
    pub divine: Option<f64>,
    /// The value is an expected craft cost, not a market price.
    pub estimated: bool,
    /// Not shown: lets the overlay keep the entry's search alive.
    pub trade_link: Option<String>,
    /// Not shown: the 21/20 gem the entry is named for, to keep its search alive.
    pub gem: Option<GemTarget>,
}

/// What a viewer may do in a group, without loading its queue.
#[derive(Debug, Clone)]
pub struct BoardAccess {
    pub league: League,
    pub can_modify: bool,
}

#[async_trait]
pub trait QueryQueue: Send + Sync {
    async fn board(
        &self,
        group_id: &GroupId,
        viewer: Option<&UserId>,
        purchased: PurchasedShown,
    ) -> Result<BoardView, QueueServiceError>;
    /// The group's league and whether the viewer may change its queue, for
    /// requests that don't need the board.
    async fn access(
        &self,
        group_id: &GroupId,
        viewer: Option<&UserId>,
    ) -> Result<BoardAccess, QueueServiceError>;
    /// The first `depth` queued entries in queue order, priced in `league`,
    /// for the stream overlay. Does no access check: the caller holds the
    /// overlay token, or is a member previewing it.
    async fn overlay_entries(
        &self,
        group_id: &GroupId,
        league: &League,
        depth: usize,
    ) -> Result<Vec<OverlayEntry>, QueueServiceError>;
    /// One entry a member may edit, as the board shows it.
    async fn editable_entry(
        &self,
        actor: &UserId,
        group_id: &GroupId,
        entry: &QueueItemId,
    ) -> Result<EntryView, QueueServiceError>;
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
