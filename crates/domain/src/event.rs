use crate::group::value::GroupId;
use crate::queue::value::QueueItemId;
use crate::user::value::UserId;

#[derive(Debug, Clone, serde::Serialize)]
pub enum DomainEvent {
    ItemAddedToQueue {
        group_id: GroupId,
        item_id: QueueItemId,
    },
    ItemRemovedFromQueue {
        group_id: GroupId,
        item_id: QueueItemId,
    },
    QueueReordered {
        group_id: GroupId,
    },
    ItemMovedToStaging {
        group_id: GroupId,
        item_id: QueueItemId,
    },
    ItemPromotedFromStaging {
        group_id: GroupId,
        item_id: QueueItemId,
    },
    ItemPurchased {
        group_id: GroupId,
        item_id: QueueItemId,
    },
    ItemAddedToStaging {
        group_id: GroupId,
        item_id: QueueItemId,
    },
    MemberJoined {
        group_id: GroupId,
        user_id: UserId,
    },
    MemberLeft {
        group_id: GroupId,
        user_id: UserId,
    },
    PriceUpdated {
        group_id: GroupId,
        item_id: QueueItemId,
    },
}
