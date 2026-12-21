use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct AuditEntryId(Uuid);

impl AuditEntryId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    pub fn from_uuid(id: Uuid) -> Self {
        Self(id)
    }

    pub fn as_uuid(&self) -> &Uuid {
        &self.0
    }
}

impl Default for AuditEntryId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AuditAction {
    ItemAddedToQueue,
    ItemRemovedFromQueue,
    ItemAddedToStaging,
    ItemRemovedFromStaging,
    ItemPromotedToQueue,
    ItemDemotedToStaging,
    ItemMarkedPurchased,
    ItemUpdated,
    QueueReordered,
    MemberJoined,
    MemberLeft,
    MemberKicked,
    GroupCreated,
    GroupVisibilityChanged,
    InviteCodeRegenerated,
    GroupLeagueChanged,
}

impl std::fmt::Display for AuditAction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuditAction::ItemAddedToQueue => write!(f, "item_added_to_queue"),
            AuditAction::ItemRemovedFromQueue => write!(f, "item_removed_from_queue"),
            AuditAction::ItemAddedToStaging => write!(f, "item_added_to_staging"),
            AuditAction::ItemRemovedFromStaging => write!(f, "item_removed_from_staging"),
            AuditAction::ItemPromotedToQueue => write!(f, "item_promoted_to_queue"),
            AuditAction::ItemDemotedToStaging => write!(f, "item_demoted_to_staging"),
            AuditAction::ItemMarkedPurchased => write!(f, "item_marked_purchased"),
            AuditAction::ItemUpdated => write!(f, "item_updated"),
            AuditAction::QueueReordered => write!(f, "queue_reordered"),
            AuditAction::MemberJoined => write!(f, "member_joined"),
            AuditAction::MemberLeft => write!(f, "member_left"),
            AuditAction::MemberKicked => write!(f, "member_kicked"),
            AuditAction::GroupCreated => write!(f, "group_created"),
            AuditAction::GroupVisibilityChanged => write!(f, "group_visibility_changed"),
            AuditAction::InviteCodeRegenerated => write!(f, "invite_code_regenerated"),
            AuditAction::GroupLeagueChanged => write!(f, "group_league_changed"),
        }
    }
}

impl std::str::FromStr for AuditAction {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "item_added_to_queue" => Ok(AuditAction::ItemAddedToQueue),
            "item_removed_from_queue" => Ok(AuditAction::ItemRemovedFromQueue),
            "item_added_to_staging" => Ok(AuditAction::ItemAddedToStaging),
            "item_removed_from_staging" => Ok(AuditAction::ItemRemovedFromStaging),
            "item_promoted_to_queue" => Ok(AuditAction::ItemPromotedToQueue),
            "item_demoted_to_staging" => Ok(AuditAction::ItemDemotedToStaging),
            "item_marked_purchased" => Ok(AuditAction::ItemMarkedPurchased),
            "item_updated" => Ok(AuditAction::ItemUpdated),
            "queue_reordered" => Ok(AuditAction::QueueReordered),
            "member_joined" => Ok(AuditAction::MemberJoined),
            "member_left" => Ok(AuditAction::MemberLeft),
            "member_kicked" => Ok(AuditAction::MemberKicked),
            "group_created" => Ok(AuditAction::GroupCreated),
            "group_visibility_changed" => Ok(AuditAction::GroupVisibilityChanged),
            "invite_code_regenerated" => Ok(AuditAction::InviteCodeRegenerated),
            "group_league_changed" => Ok(AuditAction::GroupLeagueChanged),
            other => Err(format!("unknown audit action: {other}")),
        }
    }
}
