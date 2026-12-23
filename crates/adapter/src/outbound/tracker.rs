//! poe-trade-tracker client (ADR 0018): `GET /api/v1/latest`, `/searches/{id}/history`
//! and `/status`, `POST /api/v1/searches` and `/api/v1/views`.
//!
//! Nothing in the app calls it yet. `/status` and `/views`, and the `client` field of a
//! registration, are the proposed API 1.1.0 and not yet served; they need the service token.

use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{AUTHORIZATION, HeaderValue, RETRY_AFTER};
use reqwest::{Response, StatusCode};
use serde::Deserialize;
use serde_json::json;

use poe_queue_application::port::outbound::tracker::{
    ClientKey, History, HistoryPoint, LatestItem, LatestPrices, PriceTracker, PriceUnit, Realm,
    Resolution, TrackedOutcome, TrackedPrice, TrackedSearch, TrackedState, TrackerError, TrackerId,
    TrackerQuery, TrackerStatus, ViewReport,
};
use poe_queue_domain::time::{Timestamp, from_unix_seconds, to_unix_seconds};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const USER_AGENT: &str = concat!("poe-queue/", env!("CARGO_PKG_VERSION"));
/// The tracker takes up to 100 ids a call.
const LATEST_PER_CALL: usize = 100;
/// The tracker takes about 500 views a call.
const VIEWS_PER_CALL: usize = 500;
/// When a 429 doesn't say how long to wait.
const DEFAULT_RETRY_SECS: u64 = 60;

pub struct HttpPriceTracker {
    http: reqwest::Client,
    base_url: String,
    /// Without it nothing is reported and registrations carry no viewer.
    has_token: bool,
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
        let mut builder = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(timeout);
        if let Some(token) = token {
            let mut value = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
                TrackerError::Unavailable("the service token isn't a header".into())
            })?;
            // Kept out of debug output and HTTP/2 header compression tables.
            value.set_sensitive(true);
            let mut headers = reqwest::header::HeaderMap::new();
            headers.insert(AUTHORIZATION, value);
            builder = builder.default_headers(headers);
        }
        let http = builder
            .build()
            .map_err(|e| TrackerError::Unavailable(e.to_string()))?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            has_token: token.is_some(),
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}/api/v1{path}", self.base_url)
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, TrackerError> {
        let response = send(self.http.get(self.url(path))).await?;
        read(response).await
    }

    async fn post_views(
        &self,
        views: &[ViewReport],
        kind: &'static str,
    ) -> Result<(), TrackerError> {
        if !self.has_token {
            return Ok(());
        }
        for chunk in views.chunks(VIEWS_PER_CALL) {
            let items: Vec<_> = chunk
                .iter()
                .map(|v| json!({ "id": v.id.as_str(), "client": v.client.as_str(), "kind": kind }))
                .collect();
            let request = self
                .http
                .post(self.url("/views"))
                .json(&json!({ "views": items }));
            let response = send(request).await?;
            check(response).await?;
        }
        Ok(())
    }
}

async fn send(request: reqwest::RequestBuilder) -> Result<Response, TrackerError> {
    request.send().await.map_err(|e| {
        // The message names the URL, never a header.
        TrackerError::Unavailable(e.without_url().to_string())
    })
}

/// A successful response, or the error its status stands for.
async fn check(response: Response) -> Result<Response, TrackerError> {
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
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            tracing::error!(%status, "the price service refused TRACKER_TOKEN: check the setting");
            TrackerError::Unauthorized
        }
        StatusCode::NOT_FOUND => TrackerError::NotFound,
        StatusCode::TOO_MANY_REQUESTS => TrackerError::RateLimited {
            retry_after_secs: retry_after
                .or(problem.and_then(|p| p.retry_after_s))
                .unwrap_or(DEFAULT_RETRY_SECS)
                .max(1),
        },
        _ => TrackerError::Unavailable(format!("{status}: {detail}")),
    })
}

async fn read<T: serde::de::DeserializeOwned>(response: Response) -> Result<T, TrackerError> {
    check(response)
        .await?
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
        let mut body = match query {
            TrackerQuery::Link(link) => json!({ "link": link }),
            TrackerQuery::Query {
                realm,
                league,
                json,
            } => {
                let query: serde_json::Value = serde_json::from_str(json)
                    .ok()
                    .filter(serde_json::Value::is_object)
                    .ok_or_else(|| {
                        TrackerError::Rejected("the query isn't a JSON object".into())
                    })?;
                let realm = match realm {
                    Realm::Poe1 => "poe1",
                    Realm::Poe2 => "poe2",
                };
                json!({ "realm": realm, "league": league, "query": query })
            }
        };
        if let (true, Some(viewer)) = (self.has_token, viewer) {
            body["client"] = json!(viewer.as_str());
        }
        let response = send(self.http.post(self.url("/searches")).json(&body)).await?;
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
            for item in page.items {
                all.items.push(LatestItem {
                    id: id_of(&item.id)?,
                    state: state_of(&item.state)?,
                    latest: item.latest.map(PriceDto::into_domain).transpose()?,
                });
            }
            for id in page.not_found {
                all.not_found.push(id_of(&id)?);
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
        let path = format!(
            "/searches/{id}/history?from={}&to={}&resolution={}&unit={}",
            to_unix_seconds(from),
            to_unix_seconds(to),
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

    async fn status(&self) -> Result<TrackerStatus, TrackerError> {
        let dto: StatusDto = self.get("/status").await?;
        Ok(TrackerStatus {
            paused: dto.paused,
            paused_until: dto.paused_until.map(time_of).transpose()?,
            stretch_factor: dto.stretch_factor,
        })
    }

    async fn report_views(&self, views: &[ViewReport]) -> Result<(), TrackerError> {
        self.post_views(views, "view").await
    }

    async fn report_keepalives(&self, views: &[ViewReport]) -> Result<(), TrackerError> {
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

fn unknown(what: &str, value: &str) -> TrackerError {
    TrackerError::InvalidResponse(format!("unknown {what} {value:?}"))
}

fn id_of(raw: &str) -> Result<TrackerId, TrackerError> {
    TrackerId::parse(raw).ok_or_else(|| unknown("search id", raw))
}

fn time_of(secs: i64) -> Result<Timestamp, TrackerError> {
    from_unix_seconds(secs).map_err(|e| TrackerError::InvalidResponse(e.to_string()))
}

fn state_of(name: &str) -> Result<TrackedState, TrackerError> {
    Ok(match name {
        "pending" => TrackedState::Pending,
        "active" => TrackedState::Active,
        "dormant" => TrackedState::Dormant,
        "expired" => TrackedState::Expired,
        "ended" => TrackedState::Ended,
        other => return Err(unknown("state", other)),
    })
}

fn outcome_of(name: &str) -> Result<TrackedOutcome, TrackerError> {
    Ok(match name {
        "priced" => TrackedOutcome::Priced,
        "no_listings" => TrackedOutcome::NoListings,
        "expired" => TrackedOutcome::Expired,
        "no_rates" => TrackedOutcome::NoRates,
        other => return Err(unknown("outcome", other)),
    })
}

/// A price the tracker sends is a number we can show, or nothing.
fn sensible(price: Option<f64>) -> Option<f64> {
    price.filter(|p| p.is_finite() && *p >= 0.0)
}

#[derive(Deserialize)]
struct Problem {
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
}

impl PriceDto {
    fn into_domain(self) -> Result<TrackedPrice, TrackerError> {
        Ok(TrackedPrice {
            taken_at: time_of(self.taken_at)?,
            outcome: outcome_of(&self.outcome)?,
            median: sensible(self.median),
            cheapest: sensible(self.cheapest),
            total: self.total,
            currency: self.currency,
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
            state: state_of(&self.state)?,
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
            outcome: outcome_of(&self.outcome)?,
        })
    }
}

#[derive(Deserialize)]
struct HistoryDto {
    currency: String,
    resolution: String,
    points: Vec<HistoryPointDto>,
}

/// Proposed (API 1.1.0): every field is optional, so an older answer reads as
/// "running".
#[derive(Deserialize)]
struct StatusDto {
    #[serde(default)]
    paused: bool,
    paused_until: Option<i64>,
    stretch_factor: Option<f64>,
}
