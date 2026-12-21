use thiserror::Error;

use super::value::QueueStatus;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum QueueError {
    #[error("queue entry not found")]
    NotFound,
    #[error("can't {action}: the item is {from}")]
    InvalidTransition {
        from: QueueStatus,
        action: &'static str,
    },
    #[error("purchased items can't be edited: undo the purchase first")]
    EditPurchased,
    #[error("choose an item or enter a name")]
    MissingItem,
    #[error("name must be at most {max} characters")]
    CustomNameTooLong { max: usize },
    #[error("notes must be at most {max} characters")]
    NotesTooLong { max: usize },
    #[error("trade link must be an http(s) URL of at most {max} characters")]
    InvalidTradeLink { max: usize },
}
