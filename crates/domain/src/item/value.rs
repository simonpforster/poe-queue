use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct PoeItemId(Uuid);

impl PoeItemId {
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

impl Default for PoeItemId {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Price {
    pub amount: f64,
    pub currency: PriceCurrency,
}

impl Price {
    pub fn exalted(amount: f64) -> Self {
        Self {
            amount,
            currency: PriceCurrency::Exalted,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PriceCurrency {
    Exalted,
    Divine,
    Chaos,
}

impl std::fmt::Display for PriceCurrency {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PriceCurrency::Exalted => write!(f, "exalted"),
            PriceCurrency::Divine => write!(f, "divine"),
            PriceCurrency::Chaos => write!(f, "chaos"),
        }
    }
}

impl std::str::FromStr for PriceCurrency {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "exalted" => Ok(PriceCurrency::Exalted),
            "divine" => Ok(PriceCurrency::Divine),
            "chaos" => Ok(PriceCurrency::Chaos),
            other => Err(format!("unknown currency: {other}")),
        }
    }
}

impl std::fmt::Display for Price {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:.1} {}", self.amount, self.currency)
    }
}
