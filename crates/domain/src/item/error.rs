use thiserror::Error;

#[derive(Debug, Error)]
pub enum ItemError {
    #[error("item not found")]
    NotFound,
    #[error("price fetch failed")]
    PriceFetchFailed,
}
