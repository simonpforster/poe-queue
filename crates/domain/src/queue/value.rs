use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct QueueItemId(Uuid);

impl QueueItemId {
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

impl Default for QueueItemId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position(i32);

impl Position {
    pub fn new(value: i32) -> Self {
        Self(value)
    }

    pub fn as_i32(&self) -> i32 {
        self.0
    }
}

use super::error::QueueError;
use crate::name::clean_name;

pub const MAX_CUSTOM_NAME_LEN: usize = 64;
pub const MAX_NOTES_LEN: usize = 500;
pub const MAX_TRADE_LINK_LEN: usize = 500;

/// User-editable fields of an entry, validated and normalised: values are
/// trimmed and empty strings become `None`, as do names with nothing visible.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryDetails {
    pub custom_name: Option<String>,
    pub trade_link: Option<String>,
    pub notes: Option<String>,
}

impl EntryDetails {
    pub fn new(
        custom_name: Option<&str>,
        trade_link: Option<&str>,
        notes: Option<&str>,
    ) -> Result<Self, QueueError> {
        fn clean(s: Option<&str>) -> Option<String> {
            s.map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        }
        let custom_name = custom_name.map(clean_name).filter(|n| !n.is_empty());
        if custom_name
            .as_ref()
            .is_some_and(|n| n.chars().count() > MAX_CUSTOM_NAME_LEN)
        {
            return Err(QueueError::CustomNameTooLong {
                max: MAX_CUSTOM_NAME_LEN,
            });
        }
        let notes = clean(notes);
        if notes
            .as_ref()
            .is_some_and(|n| n.chars().count() > MAX_NOTES_LEN)
        {
            return Err(QueueError::NotesTooLong { max: MAX_NOTES_LEN });
        }
        let trade_link = clean(trade_link);
        if let Some(link) = &trade_link {
            let lower = link.to_ascii_lowercase();
            let valid = (lower.starts_with("https://") || lower.starts_with("http://"))
                && link.len() <= MAX_TRADE_LINK_LEN
                && !link.chars().any(|c| c.is_whitespace() || c.is_control());
            if !valid {
                return Err(QueueError::InvalidTradeLink {
                    max: MAX_TRADE_LINK_LEN,
                });
            }
        }
        Ok(Self {
            custom_name,
            trade_link,
            notes,
        })
    }
}

/// Where a new entry goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    Staging,
    /// The end of the purchase queue.
    Queue,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum QueueStatus {
    Staged,
    Queued,
    Purchased,
}

impl std::fmt::Display for QueueStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            QueueStatus::Staged => write!(f, "staged"),
            QueueStatus::Queued => write!(f, "queued"),
            QueueStatus::Purchased => write!(f, "purchased"),
        }
    }
}

impl std::str::FromStr for QueueStatus {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "staged" => Ok(QueueStatus::Staged),
            "queued" => Ok(QueueStatus::Queued),
            "purchased" => Ok(QueueStatus::Purchased),
            other => Err(format!("unknown queue status: {other}")),
        }
    }
}
