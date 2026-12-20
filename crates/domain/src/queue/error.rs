use thiserror::Error;

#[derive(Debug, Error)]
pub enum QueueError {
    #[error("queue item not found")]
    NotFound,
    #[error("item is already in queue")]
    AlreadyQueued,
}
