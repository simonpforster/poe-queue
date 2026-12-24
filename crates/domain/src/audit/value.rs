use crate::id::uuid_id;

uuid_id!(AuditEntryId);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
    OverlayLinkCreated,
    OverlayLinkDisabled,
    OverlaySettingsChanged,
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
            AuditAction::OverlayLinkCreated => write!(f, "overlay_link_created"),
            AuditAction::OverlayLinkDisabled => write!(f, "overlay_link_disabled"),
            AuditAction::OverlaySettingsChanged => write!(f, "overlay_settings_changed"),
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
            "overlay_link_created" => Ok(AuditAction::OverlayLinkCreated),
            "overlay_link_disabled" => Ok(AuditAction::OverlayLinkDisabled),
            "overlay_settings_changed" => Ok(AuditAction::OverlaySettingsChanged),
            other => Err(format!("unknown audit action: {other}")),
        }
    }
}
