use crate::id::uuid_id;

uuid_id!(PoeItemId);

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Price {
    pub amount: f64,
}

impl Price {
    /// A price in Exalted Orbs, the unit every price is stored in.
    #[must_use]
    pub fn exalted(amount: f64) -> Self {
        Self { amount }
    }
}

impl std::fmt::Display for Price {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:.1} exalted", self.amount)
    }
}
