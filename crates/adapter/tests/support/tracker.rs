//! A stand-in poe-trade-tracker for tests (ADR 0018): registers links under
//! ids it makes up, serves the history it is given and writes down the views
//! it is sent. Never the real tracker.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use poe_queue_domain::time::{now, to_unix_seconds};

#[derive(Default)]
struct State_ {
    /// Points in exalted, by search id.
    histories: HashMap<String, Vec<Value>>,
    /// Ids that answer `search-not-found`.
    unknown: Vec<String>,
    divine_rate: f64,
    down: bool,
    /// Answer 503 to `unit=divine` reads only.
    divine_down: bool,
    /// Answer 503 to `unit=base` reads only.
    base_down: bool,
    views: Vec<Value>,
    history_queries: Vec<HashMap<String, String>>,
    view_tokens: Vec<Option<String>>,
}

type Shared = Arc<Mutex<State_>>;

pub struct StubTracker {
    pub url: String,
    state: Shared,
}

fn problem(status: StatusCode, kind: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/problem+json")],
        json!({"type": format!("/api/v1/docs#problem-{kind}"), "title": kind,
               "status": status.as_u16(), "detail": kind})
        .to_string(),
    )
        .into_response()
}

fn json_body(value: &Value) -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        value.to_string(),
    )
        .into_response()
}

/// One bucket of history, `hours_ago` hours back; `median` in exalted.
pub fn bucket(hours_ago: i64, median: Option<f64>, outcome: &str) -> Value {
    json!({"t": to_unix_seconds(now()) - hours_ago * 3600, "median": median,
           "low": median, "high": median,
           "total": if median.is_some() { 12 } else { 0 }, "outcome": outcome})
}

impl StubTracker {
    pub async fn start() -> Self {
        let state: Shared = Arc::new(Mutex::new(State_ {
            divine_rate: 300.0,
            ..State_::default()
        }));
        let app = Router::new()
            .route(
                "/api/v1/searches",
                post(|axum::Json(body): axum::Json<Value>| async move {
                    let link = body["link"].as_str().unwrap_or_default();
                    json_body(&json!({
                        "id": StubTracker::id_of(link), "realm": "poe2", "league": "Standard",
                        "label": "x", "state": "pending", "refresh_interval_s": 900,
                        "latest": null, "next_refresh_at": null
                    }))
                }),
            )
            .route(
                "/api/v1/latest",
                get(|Query(q): Query<HashMap<String, String>>| async move {
                    let _ = q;
                    json_body(&json!({"items": [], "not_found": []}))
                }),
            )
            .route("/api/v1/searches/{id}/history", get(history))
            .route("/api/v1/views", post(views))
            .with_state(state.clone());
        Self {
            url: super::serve(app).await,
            state,
        }
    }

    /// The id the stand-in gives a link.
    pub fn id_of(link: &str) -> String {
        let digest = Sha256::digest(link.as_bytes());
        let mut id = String::new();
        for b in &digest[..16] {
            write!(id, "{b:02x}").unwrap();
        }
        id
    }

    pub fn set_history(&self, link: &str, points: Vec<Value>) {
        let mut s = self.state.lock().unwrap();
        s.histories.insert(Self::id_of(link), points);
    }

    /// Answer `search-not-found` for this link's history.
    pub fn forget(&self, link: &str) {
        self.state.lock().unwrap().unknown.push(Self::id_of(link));
    }

    /// Answer 503 to every history read.
    pub fn go_down(&self) {
        self.state.lock().unwrap().down = true;
    }

    /// Answer 503 to the divine reads only.
    pub fn divine_goes_down(&self) {
        self.state.lock().unwrap().divine_down = true;
    }

    /// Answer 503 to the exalted reads only.
    pub fn base_goes_down(&self) {
        self.state.lock().unwrap().base_down = true;
    }

    /// Everything sent to `POST /views`, item by item.
    pub fn views(&self) -> Vec<Value> {
        self.state.lock().unwrap().views.clone()
    }

    /// The bearer tokens `POST /views` came with.
    pub fn view_tokens(&self) -> Vec<Option<String>> {
        self.state.lock().unwrap().view_tokens.clone()
    }

    /// The query of every history read.
    pub fn history_queries(&self) -> Vec<HashMap<String, String>> {
        self.state.lock().unwrap().history_queries.clone()
    }
}

async fn history(
    State(s): State<Shared>,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let mut s = s.lock().unwrap();
    s.history_queries.push(q.clone());
    if s.down {
        return problem(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
    }
    if s.divine_down && q.get("unit").is_some_and(|u| u == "divine") {
        return problem(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
    }
    if s.base_down && q.get("unit").is_none_or(|u| u == "base") {
        return problem(StatusCode::SERVICE_UNAVAILABLE, "unavailable");
    }
    if s.unknown.contains(&id) {
        return problem(StatusCode::NOT_FOUND, "search-not-found");
    }
    let divine = q.get("unit").is_some_and(|u| u == "divine");
    let rate = if divine { s.divine_rate } else { 1.0 };
    let (from, to) = (
        q["from"].parse::<i64>().unwrap_or(0),
        q["to"].parse::<i64>().unwrap_or(i64::MAX),
    );
    let scale = |v: &Value| v.as_f64().map_or(Value::Null, |m| json!(m / rate));
    let points: Vec<Value> = s.histories.get(&id).map_or_default(|all| {
        all.iter()
            .filter(|p| (from..to).contains(&p["t"].as_i64().unwrap_or(0)))
            .map(|p| {
                let mut p = p.clone();
                for field in ["median", "low", "high"] {
                    p[field] = scale(&p[field]);
                }
                p
            })
            .collect()
    });
    json_body(&json!({
        "id": id, "currency": if divine { "divine" } else { "exalted" },
        "unit": if divine { "divine" } else { "base" },
        "resolution": q.get("resolution").cloned().unwrap_or_else(|| "1h".into()),
        "from": from, "to": to, "points": points
    }))
}

async fn views(
    State(s): State<Shared>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    let mut s = s.lock().unwrap();
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    s.view_tokens.push(token);
    let items = body["views"].as_array().cloned().unwrap_or_default();
    let accepted = items.len();
    s.views.extend(items);
    (
        StatusCode::ACCEPTED,
        [(header::CONTENT_TYPE, "application/json")],
        json!({"accepted": accepted, "unknown": 0}).to_string(),
    )
        .into_response()
}
