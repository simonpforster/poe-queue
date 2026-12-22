//! Craft versus buy use cases. `prices` and `trade` hold what every process
//! reuses; each process has its own module (ADR 0014).

pub mod gem;
mod prices;
mod trade;

use crate::port::inbound::crafting::CraftServiceError;
use crate::port::outbound::RepoError;

impl From<RepoError> for CraftServiceError {
    fn from(e: RepoError) -> Self {
        CraftServiceError::Internal(e.to_string())
    }
}
