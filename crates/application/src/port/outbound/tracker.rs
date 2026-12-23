//! poe-trade-tracker, the service that searches the trade site and keeps the
//! prices over time (ADR 0018). Ids are the tracker's own: poe-queue never
//! computes one.

use std::fmt;

use async_trait::async_trait;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::time::Timestamp;

/// A tracked search's id: 32 lowercase hex characters.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TrackerId(String);

impl TrackerId {
    /// `None` unless `s` is 32 lowercase hexadecimal characters.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        is_hex_key(s).then(|| Self(s.to_string()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for TrackerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An opaque, stable key standing for one poe-queue user, so the tracker can
/// count distinct viewers without learning who they are: 16 bytes in hex.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ClientKey(String);

impl ClientKey {
    /// `None` unless `s` is 32 lowercase hexadecimal characters.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        is_hex_key(s).then(|| Self(s.to_string()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The key of 16 bytes, such as a truncated HMAC of a user id.
    #[must_use]
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        use fmt::Write as _;
        let mut hex = String::with_capacity(32);
        for b in bytes {
            let _ = write!(hex, "{b:02x}");
        }
        Self(hex)
    }
}

// A user's key is a pseudonym, kept out of logs.
impl fmt::Debug for ClientKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ClientKey(..)")
    }
}

fn is_hex_key(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// What to register. The league is the trade site's spelling.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackerQuery {
    /// A pathofexile.com `/trade` or `/trade2` search link.
    Link(String),
    /// The trade site's query, as JSON text.
    Query {
        realm: Realm,
        league: String,
        json: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Realm {
    Poe1,
    Poe2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackedState {
    /// No snapshot yet.
    Pending,
    Active,
    /// Nobody looked for 14 days: refreshing stopped, the last price stays.
    Dormant,
    Expired,
    /// The league is over; never refreshed again.
    Ended,
    /// A state this client doesn't know (a newer tracker): shown as no price.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackedOutcome {
    Priced,
    NoListings,
    Expired,
    NoRates,
    /// An outcome this client doesn't know (a newer tracker): shown as no price.
    Unknown,
}

/// The unit prices come in: exalted on `PoE2` (`Base`), or divine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriceUnit {
    Base,
    Divine,
}

/// An item property as the trade site shows it, e.g. `Reservation` with
/// `["35 Spirit"]` on a gem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemProperty {
    pub name: String,
    pub values: Vec<String>,
}

/// The item of a search's cheapest listing, as far as the tracker keeps it.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackedItem {
    /// The unique's name; rares have random ones.
    pub name: Option<String>,
    pub type_line: String,
    pub base_type: Option<String>,
    /// The trade site's frame type as a lowercase word. An open set.
    pub rarity: Option<String>,
    /// Only ever an image on the game's image server.
    pub icon: Option<ItemIcon>,
    /// Empty on a batch `latest`; the search itself carries them.
    pub properties: Vec<ItemProperty>,
}

impl TrackedItem {
    /// The unique's name, when the listing is of a unique.
    #[must_use]
    pub fn unique_name(&self) -> Option<&str> {
        let unique = self
            .rarity
            .as_deref()
            .is_some_and(|r| r.eq_ignore_ascii_case("unique"));
        self.name
            .as_deref()
            .filter(|n| unique && !n.trim().is_empty())
    }

    /// The first value of a property, e.g. `35 Spirit` of `Reservation`.
    #[must_use]
    pub fn property(&self, name: &str) -> Option<&str> {
        self.properties
            .iter()
            .find(|p| p.name.eq_ignore_ascii_case(name))
            .and_then(|p| p.values.first())
            .map(String::as_str)
    }
}

/// One entry of the trade site's list of item types or gems.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemTypeEntry {
    /// The base type, or the gem's name.
    pub base_type: String,
    pub name: Option<String>,
}

/// The tracker's answer for its list of item types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemTypes {
    /// Unchanged since the version the caller sent.
    NotModified,
    Listed {
        /// To send back as `If-None-Match`.
        etag: Option<String>,
        entries: Vec<ItemTypeEntry>,
    },
}

/// A search's newest snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackedPrice {
    pub taken_at: Timestamp,
    pub outcome: TrackedOutcome,
    /// The median of the 5 cheapest instant buyout listings.
    pub median: Option<f64>,
    pub cheapest: Option<f64>,
    /// Listings the trade site found.
    pub total: u32,
    /// What the prices are in, as the tracker names it (`exalted`, `divine`).
    pub currency: String,
    /// The cheapest listing's item; `None` with no listing, or on a snapshot
    /// older than the tracker's item details.
    pub cheapest_item: Option<TrackedItem>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackedSearch {
    pub id: TrackerId,
    pub state: TrackedState,
    pub latest: Option<TrackedPrice>,
    /// When it is next refreshed; `None` unless pending or active.
    pub next_refresh_at: Option<Timestamp>,
}

/// One search in a batch read.
#[derive(Debug, Clone, PartialEq)]
pub struct LatestItem {
    pub id: TrackerId,
    pub state: TrackedState,
    pub latest: Option<TrackedPrice>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LatestPrices {
    pub items: Vec<LatestItem>,
    /// Ids the tracker doesn't know.
    pub not_found: Vec<TrackerId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Minutes15,
    Hour,
    Hours6,
    Day,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HistoryPoint {
    /// Bucket start.
    pub at: Timestamp,
    pub median: Option<f64>,
    pub low: Option<f64>,
    pub high: Option<f64>,
    /// Mean listings found; 0 when none.
    pub total: u32,
    pub outcome: TrackedOutcome,
}

#[derive(Debug, Clone, PartialEq)]
pub struct History {
    pub currency: String,
    pub resolution: Resolution,
    pub points: Vec<HistoryPoint>,
}

/// Whether the tracker is searching, from `GET /status` (API 1.1.0).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TrackerStatus {
    /// The trade site restricted the tracker: prices are not being refreshed.
    pub paused: bool,
    pub paused_until: Option<Timestamp>,
    /// Above 1, refreshes are slower than their tier asks, because demand
    /// exceeds the budget.
    pub stretch_factor: Option<f64>,
}

/// A person looked at a search.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewReport {
    pub id: TrackerId,
    pub client: ClientKey,
}

#[derive(Debug, Clone, thiserror::Error, PartialEq)]
pub enum TrackerError {
    #[error("price service unavailable: {0}")]
    Unavailable(String),
    #[error("unexpected response from the price service: {0}")]
    InvalidResponse(String),
    #[error("the price service is rate limiting us for {retry_after_secs}s")]
    RateLimited { retry_after_secs: u64 },
    /// The tracker refused the query: not a trade search, an unreadable id,
    /// an unknown league, an account filter.
    #[error("the price service refused the search: {0}")]
    Rejected(String),
    /// The tracker answered that no such search exists (and not merely that
    /// no such address exists, which is [`Self::Unsupported`]).
    #[error("the price service does not know that search")]
    NotFound,
    /// The tracker has no such endpoint: an older version.
    #[error("the price service doesn't offer that")]
    Unsupported,
    /// The service token is missing or wrong.
    #[error("the price service refused our token")]
    Unauthorized,
}

/// What the tracker said about one search of a batch registration.
#[derive(Debug, Clone, PartialEq)]
pub enum BatchOutcome {
    /// Registered now or already known.
    Taken { id: TrackerId, state: TrackedState },
    /// The tracker refused this search.
    Invalid(String),
    /// An answer this client doesn't know: nothing is taken or refused.
    Unknown,
}

#[async_trait]
pub trait PriceTracker: Send + Sync {
    /// Register a search; idempotent. With a `viewer` (and a service token) the
    /// registration also counts as that user's view and wakes a dormant search.
    async fn register(
        &self,
        query: &TrackerQuery,
        viewer: Option<&ClientKey>,
    ) -> Result<TrackedSearch, TrackerError>;

    /// Register up to 200 searches in one call, answered in order. Needs the
    /// service token. Unlike [`Self::register`] it takes no snapshot at once
    /// and wakes no dormant search, and spends none of the interactive lane.
    /// [`TrackerError::Unsupported`] when the tracker or the token can't do it.
    async fn register_batch(
        &self,
        queries: &[TrackerQuery],
    ) -> Result<Vec<BatchOutcome>, TrackerError>;

    /// One search with its latest snapshot, whose item carries its properties
    /// (a batch `latest` leaves them out). Counts as a view there.
    async fn search(&self, id: &TrackerId) -> Result<TrackedSearch, TrackerError>;

    /// The trade site's items of one category (`gem`) for a realm, as the
    /// tracker keeps them. `if_none_match` is the `etag` of an earlier answer.
    /// [`TrackerError::Unavailable`] until the tracker's first fetch is done.
    async fn item_types(
        &self,
        realm: Realm,
        category: &str,
        if_none_match: Option<&str>,
    ) -> Result<ItemTypes, TrackerError>;

    /// The newest price of up to 100 searches at once. Not a view.
    async fn latest_many(
        &self,
        ids: &[TrackerId],
        unit: PriceUnit,
    ) -> Result<LatestPrices, TrackerError>;

    /// A search's price history in buckets, `from` inclusive to `to`
    /// exclusive. Not a view. The adapter widens the range to whole buckets
    /// (the tracker's rule) and refuses an empty one or one of over 1,500
    /// buckets, as [`TrackerError::Rejected`].
    async fn history(
        &self,
        id: &TrackerId,
        from: Timestamp,
        to: Timestamp,
        resolution: Resolution,
        unit: PriceUnit,
    ) -> Result<History, TrackerError>;

    async fn status(&self) -> Result<TrackerStatus, TrackerError>;

    /// Tell the tracker that people looked at searches, which keeps them
    /// refreshed; the count the tracker accepted. Without a service token this
    /// does nothing and counts 0. A large batch goes in several calls, so after
    /// an error some views may already have been counted: don't resend the
    /// whole batch.
    async fn report_views(&self, views: &[ViewReport]) -> Result<u32, TrackerError>;

    /// Tell the tracker that people saw searches on a board: it resets their
    /// dormancy clock without adding to their demand; the count accepted.
    /// Without a service token this does nothing and counts 0.
    async fn report_keepalives(&self, views: &[ViewReport]) -> Result<u32, TrackerError>;
}
