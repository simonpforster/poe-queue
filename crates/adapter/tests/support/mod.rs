//! A real server per test: its own SQLite file, a random port, and helpers to
//! drive it the way a browser would.

#![allow(dead_code)] // each test file uses a different subset

pub mod fuzz;
pub mod tracker;

use std::net::SocketAddr;
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue, LOCATION, SET_COOKIE};
use reqwest::{Response, StatusCode, redirect};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use poe_queue_adapter::config::AppConfig;
use poe_queue_adapter::{build_app, connect_database};
use poe_queue_application::usecase::entry_icon::EntryIconUseCase;
use poe_queue_application::usecase::view_reporter::ViewReporter;

pub const PASSWORD: &str = "password123";

pub type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub struct TestApp {
    pub base: String,
    addr: SocketAddr,
    http: reqwest::Client,
    /// The app's database, for tests that need to break or inspect it.
    pub db: sqlx::SqlitePool,
    /// Send `true` to start shutting down, as SIGTERM does.
    pub shutdown: tokio::sync::watch::Sender<bool>,
    /// Keeps entry images, as the background jobs do.
    pub icons: std::sync::Arc<EntryIconUseCase>,
    /// Sends the views queued for the tracker; tests flush it themselves.
    pub views: Option<std::sync::Arc<ViewReporter>>,
    _dir: tempfile::TempDir,
}

/// A logged-in browser: just its session cookie.
#[derive(Clone)]
pub struct User {
    pub cookie: String,
}

/// Settings for a test server.
pub fn config() -> AppConfig {
    AppConfig::test()
}

pub async fn spawn() -> TestApp {
    spawn_with(|_| {}).await
}

/// Like `spawn`, with a chance to change the configuration first.
pub async fn spawn_with(configure: impl FnOnce(&mut AppConfig)) -> TestApp {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config();
    configure(&mut config);
    let pool = connect_database(dir.path().join("test.db")).await.unwrap();
    let app = build_app(&config, pool.clone()).await.unwrap();
    if let Some(links) = &app.trade_links {
        poe_queue_adapter::inbound::jobs::spawn_tracker_sync(
            links.clone(),
            app.crafting.clone(),
            app.icons.clone(),
            config.tracker.sync_interval,
        );
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let shutdown = app.shutdown.clone();
    let icons = app.icons.clone();
    let views = app.views.clone();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.router
                .into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    TestApp {
        base: format!("http://{addr}"),
        addr,
        http: reqwest::Client::builder()
            .redirect(redirect::Policy::none())
            .build()
            .unwrap(),
        db: pool,
        shutdown,
        icons,
        views,
        _dir: dir,
    }
}

/// How a request is sent.
#[derive(Clone, Copy, PartialEq)]
pub enum Via {
    /// A plain form submission or link.
    Page,
    /// A fixi request, which expects an HTML fragment back.
    Fixi,
}

impl TestApp {
    fn headers(user: Option<&User>, via: Via) -> HeaderMap {
        let mut h = HeaderMap::new();
        if let Some(u) = user {
            h.insert("cookie", HeaderValue::from_str(&u.cookie).unwrap());
        }
        if via == Via::Fixi {
            h.insert("fx-request", HeaderValue::from_static("true"));
        }
        h
    }

    pub async fn get(&self, path: &str, user: Option<&User>) -> Response {
        self.http
            .get(format!("{}{path}", self.base))
            .headers(Self::headers(user, Via::Page))
            .send()
            .await
            .unwrap()
    }

    pub async fn get_with(&self, path: &str, user: Option<&User>, extra: HeaderMap) -> Response {
        let mut h = Self::headers(user, Via::Page);
        h.extend(extra);
        self.http
            .get(format!("{}{path}", self.base))
            .headers(h)
            .send()
            .await
            .unwrap()
    }

    pub async fn post(
        &self,
        path: &str,
        user: Option<&User>,
        via: Via,
        form: &[(&str, &str)],
    ) -> Response {
        self.post_with(path, user, via, form, HeaderMap::new())
            .await
    }

    pub async fn post_with(
        &self,
        path: &str,
        user: Option<&User>,
        via: Via,
        form: &[(&str, &str)],
        extra: HeaderMap,
    ) -> Response {
        let mut h = Self::headers(user, via);
        h.extend(extra);
        self.http
            .post(format!("{}{path}", self.base))
            .headers(h)
            .form(form)
            .send()
            .await
            .unwrap()
    }

    /// Registers from an address of its own, past the per-address limit. Needs
    /// `trusted_proxy_hops = 1`.
    pub async fn register_from(&self, i: usize) -> User {
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", format!("10.0.0.{i}").parse().unwrap());
        let email = format!("user{i}@example.test");
        let form = [
            ("display_name", "User"),
            ("email", &email),
            ("password", PASSWORD),
        ];
        let res = self.post_with("/register", None, Via::Page, &form, h).await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        User {
            cookie: session_cookie(&res),
        }
    }

    /// A catalogue item with a price per league, in exalted. Returns its id.
    pub async fn seed_item(&self, api_id: &str, name: &str, prices: &[(&str, f64)]) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let now = poe_queue_domain::time::to_db_string(poe_queue_domain::time::now());
        sqlx::query(
            "INSERT INTO poe_items (id, api_id, name, category, icon_url, is_currency, cached_at)
             VALUES (?, ?, ?, 'currency', '', 1, ?)",
        )
        .bind(&id)
        .bind(api_id)
        .bind(name)
        .bind(&now)
        .execute(&self.db)
        .await
        .unwrap();
        for (league, price) in prices {
            sqlx::query(
                "INSERT INTO item_prices (poe_item_id, league, price_exalted, updated_at)
                 VALUES (?, ?, ?, ?)",
            )
            .bind(&id)
            .bind(league)
            .bind(price)
            .bind(&now)
            .execute(&self.db)
            .await
            .unwrap();
        }
        id
    }

    pub async fn register(&self, name: &str, email: &str) -> User {
        let res = self
            .post(
                "/register",
                None,
                Via::Page,
                &[
                    ("display_name", name),
                    ("email", email),
                    ("password", PASSWORD),
                ],
            )
            .await;
        let status = res.status();
        if status != StatusCode::SEE_OTHER {
            let body = res.text().await.unwrap_or_default();
            assert_eq!(status, StatusCode::SEE_OTHER, "register {email}: {body}");
            unreachable!();
        }
        User {
            cookie: session_cookie(&res),
        }
    }

    /// Create a group and return its id.
    pub async fn create_group(&self, owner: &User, name: &str) -> String {
        let res = self
            .post("/groups", Some(owner), Via::Page, &[("name", name)])
            .await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        location(&res).rsplit('/').next().unwrap().to_string()
    }

    pub async fn invite_code(&self, member: &User, group: &str) -> String {
        let page = self.page(&format!("/groups/{group}"), Some(member)).await;
        between(&page, r#"<code class="code">"#, "<").to_string()
    }

    pub async fn join(&self, user: &User, code: &str) {
        let res = self
            .post(
                "/groups/join",
                Some(user),
                Via::Page,
                &[("invite_code", code)],
            )
            .await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
    }

    /// Add a custom entry to the queue (or staging) through fixi, returning
    /// the board fragment.
    pub async fn add_entry(&self, user: &User, group: &str, name: &str, staging: bool) -> String {
        let res = self
            .post(
                &format!("/groups/{group}/entries"),
                Some(user),
                Via::Fixi,
                &[
                    ("custom_name", name),
                    ("destination", if staging { "staging" } else { "queue" }),
                ],
            )
            .await;
        assert_eq!(res.status(), StatusCode::OK, "add {name}");
        res.text().await.unwrap()
    }

    /// GET a page and return its HTML, asserting 200.
    /// Marks the first queued entry on `board` purchased; returns the new board.
    pub async fn purchase_first(&self, user: &User, board: &str) -> String {
        let entry = between(board, r#"<form method="post" action=""#, r#"/purchase""#);
        let entry = &entry[entry.rfind("/groups/").unwrap()..];
        let res = self
            .post(&format!("{entry}/purchase"), Some(user), Via::Fixi, &[])
            .await;
        assert_eq!(res.status(), StatusCode::OK, "purchase");
        res.text().await.unwrap()
    }

    pub async fn page(&self, path: &str, user: Option<&User>) -> String {
        let res = self.get(path, user).await;
        assert_eq!(res.status(), StatusCode::OK, "GET {path}");
        res.text().await.unwrap()
    }

    pub async fn connect_ws(
        &self,
        group: &str,
        user: Option<&User>,
        origin: Option<&str>,
    ) -> Result<Socket, tokio_tungstenite::tungstenite::Error> {
        self.connect_ws_at(&format!("/groups/{group}/ws"), user, origin)
            .await
    }

    pub async fn connect_ws_at(
        &self,
        path: &str,
        user: Option<&User>,
        origin: Option<&str>,
    ) -> Result<Socket, tokio_tungstenite::tungstenite::Error> {
        let mut req = format!("ws://{}{path}", self.addr)
            .into_client_request()
            .unwrap();
        if let Some(u) = user {
            req.headers_mut()
                .insert("cookie", u.cookie.parse().unwrap());
        }
        if let Some(o) = origin {
            req.headers_mut().insert("origin", o.parse().unwrap());
        }
        tokio_tungstenite::connect_async(req)
            .await
            .map(|(ws, _)| ws)
    }
}

pub fn session_cookie(res: &Response) -> String {
    res.headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|v| v.starts_with("id="))
        .and_then(|v| v.split(';').next())
        .expect("session cookie")
        .to_string()
}

pub fn location(res: &Response) -> String {
    res.headers()
        .get(LOCATION)
        .expect("Location header")
        .to_str()
        .unwrap()
        .to_string()
}

pub fn content_type(res: &Response) -> String {
    res.headers()
        .get(CONTENT_TYPE)
        .map_or_default(|v| v.to_str().unwrap().to_string())
}

/// The text between the first `start` and the next `end` after it.
pub fn between<'a>(haystack: &'a str, start: &str, end: &str) -> &'a str {
    let from = haystack
        .find(start)
        .unwrap_or_else(|| panic!("{start:?} not found"))
        + start.len();
    let len = haystack[from..].find(end).unwrap();
    &haystack[from..from + len]
}

/// What the server sent next on a socket.
#[derive(Debug)]
pub enum Pushed {
    Html(String),
    Closed(u16),
}

pub async fn next_push(ws: &mut Socket) -> Pushed {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .expect("no message within 5s");
        match msg {
            Some(Ok(Message::Text(t))) => return Pushed::Html(t.to_string()),
            Some(Ok(Message::Close(frame))) => {
                return Pushed::Closed(frame.map_or(1005, |f| u16::from(f.code)));
            }
            Some(Ok(_)) => {} // pings
            other => panic!("socket ended: {other:?}"),
        }
    }
}

pub async fn next_html(ws: &mut Socket) -> String {
    match next_push(ws).await {
        Pushed::Html(h) => h,
        other @ Pushed::Closed(_) => panic!("expected HTML, got {other:?}"),
    }
}

/// A trade link whose search id holds `query`, as the site's do.
pub fn trade_link(query: &serde_json::Value) -> String {
    use base64::Engine;
    use std::io::Write;
    let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
    gz.write_all(query.to_string().as_bytes()).unwrap();
    let id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(gz.finish().unwrap());
    format!("https://www.pathofexile.com/trade2/search/poe2/Standard/{id}")
}

/// Serves `router` on a port of its own and returns its base URL.
pub async fn serve(router: axum::Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

/// A gem the stand-ins know: its median price in exalted (`None` when nobody
/// sells one), how many listings the search found, and what the cheapest
/// listing shows of it.
#[derive(Clone)]
pub struct StubGem {
    pub name: &'static str,
    pub median: Option<f64>,
    pub total: u32,
    /// Whether poe2db lists it among the spirit gems.
    pub spirit: bool,
    /// The cheapest listing's image.
    pub icon: Option<&'static str>,
}

impl StubGem {
    pub fn skill(name: &'static str, median: Option<f64>, total: u32) -> Self {
        Self {
            name,
            median,
            total,
            spirit: false,
            icon: None,
        }
    }
}

/// Stand-ins for poe-trade-tracker, as gems use it, for their searches and
/// prices, and for `RePoE`, which names them. Never the real ones.
pub struct GemStack {
    /// Where the trade site would be: only for the links people browse.
    pub trade_url: String,
    pub tracker_url: String,
    /// The gem names registered with the tracker, in order.
    pub registered: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    pub repoe_url: String,
    /// How many times the stand-in for `RePoE` was asked for its gem list.
    pub repoe_requests: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// A stand-in for poe2db, serving its list of spirit gems.
    pub poe2db_url: String,
    /// How many times its list was asked for.
    pub poe2db_requests: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

fn stub_id(index: usize) -> String {
    format!("{:032x}", index + 1)
}

fn stub_item(gem: &StubGem) -> serde_json::Value {
    serde_json::json!({"name": null, "type_line": gem.name, "base_type": null,
        "rarity": "gem", "icon": gem.icon})
}

fn stub_price(gem: &StubGem) -> serde_json::Value {
    let taken_at = poe_queue_domain::time::now().unix_timestamp();
    match gem.median {
        Some(median) => serde_json::json!({"taken_at": taken_at, "outcome": "priced",
            "median": median, "cheapest": median, "total": gem.total, "currency": "exalted",
            "cheapest_item": stub_item(gem)}),
        None => serde_json::json!({"taken_at": taken_at, "outcome": "no_listings",
            "median": null, "cheapest": null, "total": 0, "currency": "exalted",
            "cheapest_item": null}),
    }
}

fn stub_search(index: usize, gem: &StubGem) -> serde_json::Value {
    serde_json::json!({"id": stub_id(index), "realm": "poe2", "league": "Standard",
        "label": "x", "state": "active", "tier": null, "refresh_interval_s": 900,
        "next_refresh_at": null, "latest": stub_price(gem)})
}

/// `RePoE`'s version and gem list as far as they matter: `gems`, padded to
/// the length of a real list, which a shorter one is not taken for.
pub async fn repoe(gems: &[&str]) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let list: serde_json::Map<String, serde_json::Value> = gems
        .iter()
        .map(ToString::to_string)
        .chain((0..600).map(|n| format!("Filler Gem {n}")))
        .map(|name| {
            let item = serde_json::json!({"base_item": {
                "display_name": name, "release_state": "released"}});
            (name, item)
        })
        .collect();
    let list = serde_json::Value::Object(list).to_string();
    let requests = std::sync::Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let router = axum::Router::new()
        .route("/version.txt", axum::routing::get(|| async { "1.0.0" }))
        .route(
            "/skill_gems.min.json",
            axum::routing::get(move || {
                count.fetch_add(1, Ordering::SeqCst);
                let list = list.clone();
                async move { ([("content-type", "application/json")], list) }
            }),
        );
    (serve(router).await, requests)
}

/// A tracker that lists these gems, registers them by query and prices them
/// as given.
pub async fn gem_stack(gems: Vec<StubGem>) -> GemStack {
    use axum::extract::Query;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use serde_json::{Value, json};
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    let (poe2db_url, poe2db_requests) = poe2db(&gems).await;
    let table = Arc::new(gems);
    let registered: Arc<Mutex<Vec<String>>> = Arc::default();
    let (repoe_url, repoe_requests) =
        repoe(&table.iter().map(|g| g.name).collect::<Vec<_>>()).await;
    let register = post({
        let (table, registered) = (table.clone(), registered.clone());
        move |axum::Json(body): axum::Json<Value>| {
            let name = body["query"]["type"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let found = table.iter().position(|g| g.name == name);
            registered.lock().unwrap().push(name);
            let answer = found.map(|i| stub_search(i, &table[i]));
            async move {
                match answer {
                    Some(found) => axum::Json(found).into_response(),
                    None => (StatusCode::BAD_REQUEST, "unknown").into_response(),
                }
            }
        }
    });
    let latest = get({
        let table = table.clone();
        move |Query(q): Query<HashMap<String, String>>| {
            let wanted = q.get("ids").cloned().unwrap_or_default();
            let items: Vec<Value> = table
                .iter()
                .enumerate()
                .filter(|(i, _)| wanted.contains(&stub_id(*i)))
                .map(|(i, g)| {
                    json!({"id": stub_id(i), "state": "active", "currency": "exalted",
                        "latest": stub_price(g)})
                })
                .collect();
            async move { axum::Json(json!({"items": items, "not_found": []})) }
        }
    });
    // Two buckets: half the price two days ago, the price an hour ago, in
    // exalted only: the divine read fails, so the chart falls back to it.
    let history = get({
        let table = table.clone();
        move |axum::extract::Path(id): axum::extract::Path<String>,
              Query(q): Query<HashMap<String, String>>| {
            let divine = q.get("unit").is_some_and(|u| u == "divine");
            let now = poe_queue_domain::time::to_unix_seconds(poe_queue_domain::time::now());
            let points: Vec<Value> = table
                .iter()
                .enumerate()
                .filter(|(i, _)| stub_id(*i) == id)
                .filter_map(|(_, g)| g.median)
                .flat_map(|m| [(48, m / 2.0), (1, m)])
                .map(|(hours, m)| {
                    json!({"t": now - hours * 3600, "median": m, "low": m, "high": m,
                        "total": 12, "outcome": "priced"})
                })
                .collect();
            async move {
                if divine {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                axum::Json(json!({"id": id, "currency": "exalted", "unit": "base",
                    "resolution": "1h", "from": 0, "to": now, "points": points}))
                .into_response()
            }
        }
    });
    let tracker = axum::Router::new()
        .route("/api/v1/searches", register)
        .route("/api/v1/searches/{id}/history", history)
        .route("/api/v1/latest", latest);
    GemStack {
        trade_url: "https://trade.test".into(),
        tracker_url: serve(tracker).await,
        registered,
        repoe_url,
        repoe_requests,
        poe2db_url,
        poe2db_requests,
    }
}

/// poe2db's Spirit Gems page as far as it matters: the spirit gems among
/// `gems`, padded to the length of a real list.
async fn poe2db(gems: &[StubGem]) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let names = gems
        .iter()
        .filter(|g| g.spirit)
        .map(|g| g.name.to_string())
        .chain((0..30).map(|n| format!("Filler Spirit Gem {n}")));
    let page = names.fold(String::new(), |mut page, n| {
        use std::fmt::Write;
        let _ = write!(page, r#"<a class="gemitem" href="/us/x">{n}</a>"#);
        page
    });
    let requests = std::sync::Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let router = axum::Router::new().route(
        "/us/Spirit_Gems",
        axum::routing::get(move || {
            count.fetch_add(1, Ordering::SeqCst);
            let page = page.clone();
            async move { axum::response::Html(page) }
        }),
    );
    (serve(router).await, requests)
}

/// A test server using `stack` for gems.
pub async fn spawn_gems(stack: &GemStack) -> TestApp {
    spawn_gems_at(stack, &stack.poe2db_url).await
}

/// The same, with poe2db out of reach.
pub async fn spawn_gems_without_poe2db(stack: &GemStack) -> TestApp {
    spawn_gems_at(stack, "http://127.0.0.1:1").await
}

async fn spawn_gems_at(stack: &GemStack, poe2db: &str) -> TestApp {
    let (trade, tracker) = (stack.trade_url.clone(), stack.tracker_url.clone());
    let (poe2db, repoe) = (poe2db.to_string(), stack.repoe_url.clone());
    let app = spawn_with(|c| {
        c.trade.url = trade;
        c.pricing.poe2db_url = poe2db;
        c.pricing.repoe_url = Some(repoe);
        c.tracker.url = Some(tracker);
        c.tracker.sync_interval = Duration::from_millis(100);
    })
    .await;
    // The names load in the background after the first lookup.
    for _ in 0..100 {
        if !app
            .page("/items?gem=warm-up", None)
            .await
            .contains("Gem names unavailable")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    app
}
