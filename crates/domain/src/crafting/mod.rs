//! Crafting processes and what they cost against buying the result.
//!
//! `odds`, `market` and `verdict` don't depend on any one process; `gem` is
//! the first process (ADR 0011). ADR 0014 lists the steps to add another.

pub mod gem;
pub mod market;
pub mod odds;
pub mod verdict;
