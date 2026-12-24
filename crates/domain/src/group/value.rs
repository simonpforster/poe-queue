use crate::id::uuid_id;

uuid_id!(GroupId);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Owner,
    Member,
}

impl std::fmt::Display for Role {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Role::Owner => write!(f, "owner"),
            Role::Member => write!(f, "member"),
        }
    }
}

impl std::str::FromStr for Role {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "owner" => Ok(Role::Owner),
            "member" => Ok(Role::Member),
            other => Err(format!("unknown role: {other}")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Private,
    Public,
}

impl std::fmt::Display for Visibility {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Visibility::Private => write!(f, "private"),
            Visibility::Public => write!(f, "public"),
        }
    }
}

impl std::str::FromStr for Visibility {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "private" => Ok(Visibility::Private),
            "public" => Ok(Visibility::Public),
            other => Err(format!("unknown visibility: {other}")),
        }
    }
}

impl Role {
    #[must_use]
    pub fn can_invite(&self) -> bool {
        matches!(self, Role::Owner)
    }

    #[must_use]
    pub fn can_kick(&self) -> bool {
        matches!(self, Role::Owner)
    }

    #[must_use]
    pub fn can_delete_group(&self) -> bool {
        matches!(self, Role::Owner)
    }

    #[must_use]
    pub fn can_manage_overlay(&self) -> bool {
        matches!(self, Role::Owner)
    }

    #[must_use]
    pub fn can_change_visibility(&self) -> bool {
        matches!(self, Role::Owner)
    }
}

/// What a viewer is allowed to do with a group (see ADR 0006).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Access {
    /// Not allowed to see the group at all.
    None,
    /// Read-only access to a public group.
    Viewer,
    /// A member: may view and modify the queue.
    Member,
    /// The owner: may also manage group settings and members.
    Owner,
}

impl Access {
    #[must_use]
    pub fn can_view(&self) -> bool {
        *self >= Access::Viewer
    }

    #[must_use]
    pub fn can_modify(&self) -> bool {
        *self >= Access::Member
    }

    #[must_use]
    pub fn is_owner(&self) -> bool {
        *self == Access::Owner
    }
}
