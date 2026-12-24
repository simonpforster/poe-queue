//! poe-trade-tracker client (ADR 0018): `GET /api/v1/latest`, `/searches/{id}/history`
//! and `/status`, `POST /api/v1/searches` and `/api/v1/views`.
//!
//! Nothing in the app calls it yet. `/status` is API 1.1.0; `/views` and the `client`
//! field of a registration are API 1.2.0 and need the service token, which is sent on
//! those calls only, so a wrong or rotated token can't break price reads. Requests time
//! out after 10 s; the chunks of a long call go one after another. No `ETag` handling yet.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{AUTHORIZATION, HeaderValue, RETRY_AFTER};
use reqwest::{Response, StatusCode};
use serde::Deserialize;
use serde_json::json;

use poe_queue_application::port::outbound::tracker::{
    BatchOutcome, ClientKey, History, HistoryPoint, ItemProperty, ItemTypeEntry, ItemTypes,
    LatestItem, LatestPrices, PriceTracker, PriceUnit, Realm, Resolution, TrackedItem,
    TrackedOutcome, TrackedPrice, TrackedSearch, TrackedState, TrackerError, TrackerId,
    TrackerQuery, TrackerStatus, ViewReport,
};
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::time::{Timestamp, from_unix_seconds, to_unix_seconds};

use crate::url::encode_component;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// A registration can wait up to 15 s for the tracker's first snapshot.
const REGISTER_TIMEOUT: Duration = Duration::from_secs(30);
const USER_AGENT: &str = concat!("poe-queue/", env!("CARGO_PKG_VERSION"));
/// The tracker takes up to 100 ids a call.
const LATEST_PER_CALL: usize = 100;
/// The tracker takes about 500 views a call.
const VIEWS_PER_CALL: usize = 500;
/// When a 429 doesn't say how long to wait.
const DEFAULT_RETRY_SECS: u64 = 60;
/// The longest wait a 429 can ask for.
const MAX_RETRY_SECS: u64 = 3600;

pub struct HttpPriceTracker {
    http: reqwest::Client,
    base_url: String,
    /// The service token, sent only where it matters: views and registrations.
    /// Public reads go without it, so a wrong or rotated token can't break them.
    token: Option<HeaderValue>,
    /// Set once the tracker has refused the token, so that is logged once.
    refusal_logged: AtomicBool,
    /// How long a registration is waited for.
    register_timeout: Duration,
}

// The token stays out of debug output.
impl fmt::Debug for HttpPriceTracker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpPriceTracker")
            .field("base_url", &self.base_url)
            .field("token", &self.token.as_ref().map(|_| "set"))
            .finish_non_exhaustive()
    }
}

impl HttpPriceTracker {
    /// # Errors
    ///
    /// Returns [`TrackerError::Unavailable`] when the HTTP client can't be built,
    /// or when the token can't be sent as a header.
    pub fn new(base_url: &str, token: Option<&str>) -> Result<Self, TrackerError> {
        Self::with_timeout(base_url, token, REQUEST_TIMEOUT)
    }

    /// Like [`Self::new`], with another time to wait for each request.
    ///
    /// # Errors
    ///
    /// As [`Self::new`].
    pub fn with_timeout(
        base_url: &str,
        token: Option<&str>,
        timeout: Duration,
    ) -> Result<Self, TrackerError> {
        let token = token
            .map(|token| {
                let mut value =
                    HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
                        TrackerError::Unavailable("the service token isn't a header".into())
                    })?;
                // Kept out of debug output and HTTP/2 header compression tables.
                value.set_sensitive(true);
                Ok::<_, TrackerError>(value)
            })
            .transpose()?;
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(timeout)
            .build()
            .map_err(|e| TrackerError::Unavailable(e.to_string()))?;
        Ok(Self {
            register_timeout: timeout.max(REGISTER_TIMEOUT),
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            token,
            refusal_logged: AtomicBool::new(false),
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}/api/v1{path}", self.base_url)
    }

    /// A request with the service token, when there is one.
    fn with_token(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.token {
            Some(token) => request.header(AUTHORIZATION, token.clone()),
            None => request,
        }
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, TrackerError> {
        let response = send(self.http.get(self.url(path))).await?;
        read(check(response, false, &self.refusal_logged).await?).await
    }

    /// The accepted count of every call, added up. Nothing is sent without a
    /// token, which the tracker would refuse.
    async fn post_views(
        &self,
        views: &[ViewReport],
        kind: &'static str,
    ) -> Result<u32, TrackerError> {
        if self.token.is_none() {
            return Ok(0);
        }
        let mut accepted = 0;
        for chunk in views.chunks(VIEWS_PER_CALL) {
            let items: Vec<_> = chunk
                .iter()
                .map(|v| json!({ "id": v.id.as_str(), "client": v.client.as_str(), "kind": kind }))
                .collect();
            let request = self
                .with_token(self.http.post(self.url("/views")))
                .json(&json!({ "views": items }));
            let response = check(send(request).await?, true, &self.refusal_logged).await?;
            // An answer that isn't the counts doesn't undo the views.
            let counts: Option<ViewsDto> = response.json().await.ok();
            accepted += counts.map_or(0, |c| c.accepted);
        }
        Ok(accepted)
    }
}

async fn send(request: reqwest::RequestBuilder) -> Result<Response, TrackerError> {
    request.send().await.map_err(|e| {
        // The message names the URL, never a header.
        TrackerError::Unavailable(e.without_url().to_string())
    })
}

/// A successful response, or the error its status stands for. `with_token`
/// says the request carried the service token.
async fn check(
    response: Response,
    with_token: bool,
    refusal_logged: &AtomicBool,
) -> Result<Response, TrackerError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    let retry_after = response
        .headers()
        .get(RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok());
    let problem: Option<Problem> = response.json().await.ok();
    let kind = problem
        .as_ref()
        .and_then(|p| p.kind.as_deref())
        .and_then(|k| k.rsplit_once("problem-"))
        .map(|(_, name)| name.to_string());
    let detail = problem
        .as_ref()
        .map(|p| {
            p.detail
                .clone()
                .unwrap_or_else(|| p.title.clone().unwrap_or_default())
        })
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| status.to_string());
    Err(match status {
        StatusCode::BAD_REQUEST | StatusCode::PAYLOAD_TOO_LARGE => TrackerError::Rejected(detail),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN if with_token => {
            if !refusal_logged.swap(true, Ordering::Relaxed) {
                tracing::error!(%status, "the price service refused TRACKER_TOKEN: check the setting");
            }
            TrackerError::Unauthorized
        }
        // A tracker that wants no token for this call isn't refusing ours.
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            TrackerError::Unavailable(format!("{status}: {detail}"))
        }
        // Only a missing search says the id is unknown. A missing route (a
        // wrong path, an older tracker) must not look like one: the caller
        // would forget a search the tracker still has.
        StatusCode::NOT_FOUND => match kind.as_deref() {
            Some("search-not-found") => TrackerError::NotFound,
            Some("route-not-found") => TrackerError::Unsupported,
            _ => TrackerError::Unavailable(format!("{status}: {detail}")),
        },
        StatusCode::TOO_MANY_REQUESTS => TrackerError::RateLimited {
            retry_after_secs: retry_after
                .or(problem.and_then(|p| p.retry_after_s))
                .unwrap_or(DEFAULT_RETRY_SECS)
                .clamp(1, MAX_RETRY_SECS),
        },
        _ => TrackerError::Unavailable(format!("{status}: {detail}")),
    })
}

async fn read<T: serde::de::DeserializeOwned>(response: Response) -> Result<T, TrackerError> {
    response
        .json()
        .await
        .map_err(|e| TrackerError::InvalidResponse(e.without_url().to_string()))
}

#[async_trait]
impl PriceTracker for HttpPriceTracker {
    async fn register(
        &self,
        query: &TrackerQuery,
        viewer: Option<&ClientKey>,
    ) -> Result<TrackedSearch, TrackerError> {
        let mut body = search_body(query)?;
        if let (Some(_), Some(viewer)) = (&self.token, viewer) {
            body["client"] = json!(viewer.as_str());
        }
        let request = self.with_token(
            self.http
                .post(self.url("/searches"))
                .timeout(self.register_timeout)
                .json(&body),
        );
        let response = check(
            send(request).await?,
            self.token.is_some(),
            &self.refusal_logged,
        )
        .await?;
        let search: SearchDto = read(response).await?;
        search.into_domain()
    }

    async fn latest_many(
        &self,
        ids: &[TrackerId],
        unit: PriceUnit,
    ) -> Result<LatestPrices, TrackerError> {
        let mut all = LatestPrices::default();
        for chunk in ids.chunks(LATEST_PER_CALL) {
            let list: Vec<&str> = chunk.iter().map(TrackerId::as_str).collect();
            let path = format!("/latest?ids={}&unit={}", list.join(","), unit_name(unit));
            let page: LatestManyDto = self.get(&path).await?;
            // One item the client can't read is dropped, not the whole read.
            for item in page.items {
                let read = (|| {
                    Ok::<_, TrackerError>(LatestItem {
                        id: id_of(&item.id)?,
                        state: state_of(&item.state),
                        latest: item.latest.map(PriceDto::into_domain).transpose()?,
                    })
                })();
                match read {
                    Ok(item) => all.items.push(item),
                    Err(e) => tracing::warn!(error = %e, "tracker item skipped"),
                }
            }
            for id in page.not_found {
                match id_of(&id) {
                    Ok(id) => all.not_found.push(id),
                    Err(e) => tracing::warn!(error = %e, "tracker id skipped"),
                }
            }
        }
        Ok(all)
    }

    async fn history(
        &self,
        id: &TrackerId,
        from: Timestamp,
        to: Timestamp,
        resolution: Resolution,
        unit: PriceUnit,
    ) -> Result<History, TrackerError> {
        let (from, to) = aligned(from, to, resolution)?;
        let path = format!(
            "/searches/{id}/history?from={from}&to={to}&resolution={}&unit={}",
            resolution_name(resolution),
            unit_name(unit),
        );
        let dto: HistoryDto = self.get(&path).await?;
        Ok(History {
            currency: dto.currency,
            resolution: resolution_of(&dto.resolution)?,
            points: dto
                .points
                .into_iter()
                .map(HistoryPointDto::into_domain)
                .collect::<Result<_, _>>()?,
        })
    }

    async fn search(&self, id: &TrackerId) -> Result<TrackedSearch, TrackerError> {
        let dto: SearchDto = self
            .get(&format!("/searches/{}?unit=base", id.as_str()))
            .await?;
        dto.into_domain()
    }

    async fn item_types(
        &self,
        realm: Realm,
        category: &str,
        if_none_match: Option<&str>,
    ) -> Result<ItemTypes, TrackerError> {
        let realm = match realm {
            Realm::Poe1 => "poe1",
            Realm::Poe2 => "poe2",
        };
        let path = format!(
            "/item-types?realm={realm}&category={}",
            encode_component(category)
        );
        let mut request = self.http.get(self.url(&path));
        if let Some(etag) = if_none_match {
            request = request.header(reqwest::header::IF_NONE_MATCH, etag);
        }
        let response = send(request).await?;
        if response.status() == StatusCode::NOT_MODIFIED {
            return Ok(ItemTypes::NotModified);
        }
        // Not ready yet: the tracker says when to come back. Only this call
        // reads a 503 that way; for the others it is an outage.
        if response.status() == StatusCode::SERVICE_UNAVAILABLE
            && let Some(retry_after_secs) = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.trim().parse::<u64>().ok())
        {
            return Err(TrackerError::RateLimited {
                retry_after_secs: retry_after_secs.clamp(1, MAX_RETRY_SECS),
            });
        }
        let response = check(response, false, &self.refusal_logged).await?;
        let etag = response
            .headers()
            .get(reqwest::header::ETAG)
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string);
        let list: ItemTypesDto = read(response).await?;
        let entries = list
            .categories
            .into_iter()
            .filter(|c| c.id == category)
            .flat_map(|c| c.entries)
            .map(|e| ItemTypeEntry {
                base_type: e.base_type,
                name: e.name,
            })
            .collect();
        Ok(ItemTypes::Listed { etag, entries })
    }

    async fn register_batch(
        &self,
        queries: &[TrackerQuery],
    ) -> Result<Vec<BatchOutcome>, TrackerError> {
        if self.token.is_none() {
            return Err(TrackerError::Unsupported);
        }
        let mut outcomes = vec![BatchOutcome::Unknown; queries.len()];
        let mut sent = Vec::new();
        let mut bodies = Vec::new();
        for (i, query) in queries.iter().enumerate() {
            match search_body(query) {
                Ok(body) => {
                    sent.push(i);
                    bodies.push(body);
                }
                Err(e) => outcomes[i] = BatchOutcome::Invalid(e.to_string()),
            }
        }
        if bodies.is_empty() {
            return Ok(outcomes);
        }
        let request = self.with_token(
            self.http
                .post(self.url("/searches/batch"))
                .timeout(self.register_timeout)
                .json(&json!({ "searches": bodies })),
        );
        let response = check(send(request).await?, true, &self.refusal_logged).await?;
        let answer: BatchDto = read(response).await?;
        for item in answer.results {
            let Some(slot) = sent.get(item.index).copied() else {
                continue;
            };
            outcomes[slot] = match (
                item.result.as_str(),
                item.id.as_deref().and_then(TrackerId::parse),
            ) {
                ("created" | "existing", Some(id)) => BatchOutcome::Taken {
                    id,
                    state: item
                        .state
                        .as_deref()
                        .map_or(TrackedState::Pending, state_of),
                },
                ("invalid", _) => BatchOutcome::Invalid(
                    item.problem
                        .and_then(|p| p.detail.or(p.title))
                        .unwrap_or_else(|| "refused".into()),
                ),
                _ => BatchOutcome::Unknown,
            };
        }
        Ok(outcomes)
    }

    async fn status(&self) -> Result<TrackerStatus, TrackerError> {
        let dto: StatusDto = self.get("/status").await?;
        Ok(TrackerStatus {
            paused: dto.paused,
            paused_until: dto.paused_until.map(time_of).transpose()?,
            stretch_factor: dto.scheduler.and_then(|s| sensible(s.stretch_factor)),
        })
    }

    async fn report_views(&self, views: &[ViewReport]) -> Result<u32, TrackerError> {
        self.post_views(views, "view").await
    }

    async fn report_keepalives(&self, views: &[ViewReport]) -> Result<u32, TrackerError> {
        self.post_views(views, "keepalive").await
    }
}

const fn unit_name(unit: PriceUnit) -> &'static str {
    match unit {
        PriceUnit::Base => "base",
        PriceUnit::Divine => "divine",
    }
}

const fn resolution_name(resolution: Resolution) -> &'static str {
    match resolution {
        Resolution::Minutes15 => "15m",
        Resolution::Hour => "1h",
        Resolution::Hours6 => "6h",
        Resolution::Day => "1d",
    }
}

fn resolution_of(name: &str) -> Result<Resolution, TrackerError> {
    [
        Resolution::Minutes15,
        Resolution::Hour,
        Resolution::Hours6,
        Resolution::Day,
    ]
    .into_iter()
    .find(|r| resolution_name(*r) == name)
    .ok_or_else(|| unknown("resolution", name))
}

/// The tracker wants a history range of whole buckets, at most this many.
const MAX_BUCKETS: i64 = 1500;

/// `from` rounded down and `to` rounded up to the bucket, as the tracker
/// requires, or why the range can't be asked for.
fn aligned(
    from: Timestamp,
    to: Timestamp,
    resolution: Resolution,
) -> Result<(i64, i64), TrackerError> {
    let bucket = match resolution {
        Resolution::Minutes15 => 900,
        Resolution::Hour => 3600,
        Resolution::Hours6 => 21_600,
        Resolution::Day => 86_400,
    };
    let from = to_unix_seconds(from).div_euclid(bucket) * bucket;
    let to = (to_unix_seconds(to) + bucket - 1).div_euclid(bucket) * bucket;
    if to <= from {
        return Err(TrackerError::Rejected("the range is empty".into()));
    }
    if (to - from) / bucket > MAX_BUCKETS {
        return Err(TrackerError::Rejected(format!(
            "the range has more than {MAX_BUCKETS} buckets: ask for a coarser resolution"
        )));
    }
    Ok((from, to))
}

/// The body that registers one search, alone or in a batch.
fn search_body(query: &TrackerQuery) -> Result<serde_json::Value, TrackerError> {
    Ok(match query {
        TrackerQuery::Link(link) => json!({ "link": link }),
        TrackerQuery::Query {
            realm,
            league,
            json,
        } => {
            let query: serde_json::Value = serde_json::from_str(json)
                .ok()
                .filter(serde_json::Value::is_object)
                .ok_or_else(|| TrackerError::Rejected("the query isn't a JSON object".into()))?;
            let realm = match realm {
                Realm::Poe1 => "poe1",
                Realm::Poe2 => "poe2",
            };
            json!({ "realm": realm, "league": league, "query": query })
        }
    })
}

#[derive(Deserialize)]
struct BatchDto {
    results: Vec<BatchItemDto>,
}

#[derive(Deserialize)]
struct BatchItemDto {
    index: usize,
    result: String,
    id: Option<String>,
    state: Option<String>,
    problem: Option<Problem>,
}

fn unknown(what: &str, value: &str) -> TrackerError {
    TrackerError::InvalidResponse(format!("unknown {what} {value:?}"))
}

fn id_of(raw: &str) -> Result<TrackerId, TrackerError> {
    TrackerId::parse(raw).ok_or_else(|| unknown("search id", raw))
}

fn time_of(secs: i64) -> Result<Timestamp, TrackerError> {
    from_unix_seconds(secs).map_err(|e| TrackerError::InvalidResponse(e.to_string()))
}

/// A value the tracker may add to later is read as unknown, not refused.
fn state_of(name: &str) -> TrackedState {
    match name {
        "pending" => TrackedState::Pending,
        "active" => TrackedState::Active,
        "dormant" => TrackedState::Dormant,
        "expired" => TrackedState::Expired,
        "ended" => TrackedState::Ended,
        _ => TrackedState::Unknown,
    }
}

fn outcome_of(name: &str) -> TrackedOutcome {
    match name {
        "priced" => TrackedOutcome::Priced,
        "no_listings" => TrackedOutcome::NoListings,
        "expired" => TrackedOutcome::Expired,
        "no_rates" => TrackedOutcome::NoRates,
        _ => TrackedOutcome::Unknown,
    }
}

/// A price the tracker sends is a number we can show, or nothing.
fn sensible(price: Option<f64>) -> Option<f64> {
    price.filter(|p| p.is_finite() && *p >= 0.0)
}

#[derive(Deserialize)]
struct Problem {
    #[serde(rename = "type")]
    kind: Option<String>,
    title: Option<String>,
    detail: Option<String>,
    retry_after_s: Option<u64>,
}

#[derive(Deserialize)]
struct PriceDto {
    taken_at: i64,
    outcome: String,
    median: Option<f64>,
    cheapest: Option<f64>,
    total: u32,
    currency: String,
    /// Absent on an older tracker, null on an older snapshot.
    #[serde(default)]
    cheapest_item: Option<ItemDto>,
}

#[derive(Deserialize)]
struct ItemTypesDto {
    categories: Vec<ItemTypeCategoryDto>,
}

#[derive(Deserialize)]
struct ItemTypeCategoryDto {
    id: String,
    entries: Vec<ItemTypeEntryDto>,
}

#[derive(Deserialize)]
struct ItemTypeEntryDto {
    base_type: String,
    name: Option<String>,
}

#[derive(Deserialize)]
struct ItemDto {
    name: Option<String>,
    #[serde(default)]
    type_line: String,
    base_type: Option<String>,
    rarity: Option<String>,
    icon: Option<String>,
    #[serde(default)]
    properties: Vec<ItemPropertyDto>,
}

#[derive(Deserialize)]
struct ItemPropertyDto {
    name: String,
    #[serde(default)]
    values: Vec<String>,
}

impl ItemDto {
    fn into_domain(self) -> TrackedItem {
        TrackedItem {
            name: self.name,
            type_line: self.type_line,
            base_type: self.base_type,
            rarity: self.rarity,
            // Checked here too: only the game's image server, whatever the tracker says.
            icon: self.icon.as_deref().and_then(ItemIcon::parse),
            properties: self
                .properties
                .into_iter()
                .map(|p| ItemProperty {
                    name: p.name,
                    values: p.values,
                })
                .collect(),
        }
    }
}

impl PriceDto {
    fn into_domain(self) -> Result<TrackedPrice, TrackerError> {
        Ok(TrackedPrice {
            taken_at: time_of(self.taken_at)?,
            outcome: outcome_of(&self.outcome),
            median: sensible(self.median),
            cheapest: sensible(self.cheapest),
            total: self.total,
            currency: self.currency,
            cheapest_item: self.cheapest_item.map(ItemDto::into_domain),
        })
    }
}

#[derive(Deserialize)]
struct SearchDto {
    id: String,
    state: String,
    latest: Option<PriceDto>,
    next_refresh_at: Option<i64>,
}

impl SearchDto {
    fn into_domain(self) -> Result<TrackedSearch, TrackerError> {
        Ok(TrackedSearch {
            id: id_of(&self.id)?,
            state: state_of(&self.state),
            latest: self.latest.map(PriceDto::into_domain).transpose()?,
            next_refresh_at: self.next_refresh_at.map(time_of).transpose()?,
        })
    }
}

#[derive(Deserialize)]
struct LatestItemDto {
    id: String,
    state: String,
    latest: Option<PriceDto>,
}

#[derive(Deserialize)]
struct LatestManyDto {
    items: Vec<LatestItemDto>,
    not_found: Vec<String>,
}

#[derive(Deserialize)]
struct HistoryPointDto {
    t: i64,
    median: Option<f64>,
    low: Option<f64>,
    high: Option<f64>,
    total: u32,
    outcome: String,
}

impl HistoryPointDto {
    fn into_domain(self) -> Result<HistoryPoint, TrackerError> {
        Ok(HistoryPoint {
            at: time_of(self.t)?,
            median: sensible(self.median),
            low: sensible(self.low),
            high: sensible(self.high),
            total: self.total,
            outcome: outcome_of(&self.outcome),
        })
    }
}

#[derive(Deserialize)]
struct HistoryDto {
    currency: String,
    resolution: String,
    points: Vec<HistoryPointDto>,
}

/// `GET /status` (API 1.1.0). Only what poe-queue shows is read; every field is
/// optional, so a missing one reads as "running".
#[derive(Deserialize)]
struct StatusDto {
    #[serde(default)]
    paused: bool,
    paused_until: Option<i64>,
    scheduler: Option<SchedulerDto>,
}

#[derive(Deserialize)]
struct SchedulerDto {
    stretch_factor: Option<f64>,
}

#[derive(Deserialize)]
struct ViewsDto {
    #[serde(default)]
    accepted: u32,
}
