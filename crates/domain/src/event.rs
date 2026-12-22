use crate::group::value::GroupId;

/// Something that happened and that people looking at a group may need to see.
///
/// Events are signals, not deltas: a subscriber re-reads the state it shows
/// rather than applying the event to a copy (ADR 0008). They carry only what
/// routing needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DomainEvent {
    /// An entry was added, moved, edited, staged, purchased or removed.
    QueueChanged { group_id: GroupId },
    /// A member joined, left or was kicked.
    MembersChanged { group_id: GroupId },
    /// The group's visibility or invite code changed.
    GroupSettingsChanged { group_id: GroupId },
    /// The group no longer exists.
    GroupDeleted { group_id: GroupId },
    /// The price catalogue was refreshed; affects every group.
    PricesRefreshed,
}

impl DomainEvent {
    /// The group the event belongs to; `None` for events that affect all groups.
    #[must_use]
    pub fn group_id(&self) -> Option<&GroupId> {
        match self {
            Self::QueueChanged { group_id }
            | Self::MembersChanged { group_id }
            | Self::GroupSettingsChanged { group_id }
            | Self::GroupDeleted { group_id } => Some(group_id),
            Self::PricesRefreshed => None,
        }
    }
}
