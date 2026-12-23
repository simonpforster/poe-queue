/// How the last search of a trade link ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkSearchOutcome {
    /// Priced from instant buyout listings.
    Priced,
    /// The search found no instant buyout listings.
    NoListings,
    /// The trade site can't run the search any more.
    Expired,
    /// Listings were found, but there are no currency prices in the link's
    /// league to convert them with.
    NoRates,
}

impl LinkSearchOutcome {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Priced => "priced",
            Self::NoListings => "no_listings",
            Self::Expired => "expired",
            Self::NoRates => "no_rates",
        }
    }

    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        [Self::Priced, Self::NoListings, Self::Expired, Self::NoRates]
            .into_iter()
            .find(|o| o.as_str() == s)
    }
}
