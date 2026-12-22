//! A real server per test: its own SQLite file, a random port, and helpers to
//! drive it the way a browser would.

#![allow(dead_code)] // each test file uses a different subset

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
    _dir: tempfile::TempDir,
}

/// A logged-in browser: just its session cookie.
#[derive(Clone)]
pub struct User {
    pub cookie: String,
}

/// Settings for a test server on `database_url`.
pub fn config(database_url: &str) -> AppConfig {
    AppConfig {
        database_url: database_url.to_string(),
        host: "127.0.0.1".into(),
        port: 0,
        // Nothing listens here; tests never refresh prices, and without a
        // league list the only league on offer is Standard.
        poe2scout_url: "http://127.0.0.1:1".into(),
        poe_league: None,
        price_refresh_minutes: 30,
        cookie_secure: false,
        trusted_proxy_hops: 0,
        public_url: None,
        // Nothing listens here either: tests seed trade prices in SQLite.
        trade_url: "http://127.0.0.1:1".into(),
        trade_contact: None,
        trade_min_interval: Duration::from_secs(1),
        trade_rate_margin: 10,
        trade_queue_size: 200,
        trade_page_wait: Duration::from_secs(120),
        trade_cache_minutes: 15,
        trade_refresh_limit: 100,
    }
}

pub async fn spawn() -> TestApp {
    spawn_with(|_| {}).await
}

/// Like `spawn`, with a chance to change the configuration first.
pub async fn spawn_with(configure: impl FnOnce(&mut AppConfig)) -> TestApp {
    let dir = tempfile::tempdir().unwrap();
    let database_url = format!("sqlite://{}", dir.path().join("test.db").display());
    let mut config = config(&database_url);
    configure(&mut config);
    let pool = connect_database(&database_url).await.unwrap();
    let app = build_app(&config, pool.clone()).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let shutdown = app.shutdown.clone();
    let icons = app.icons.clone();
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
        assert_eq!(res.status(), StatusCode::SEE_OTHER, "register {email}");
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
        let mut req = format!("ws://{}/groups/{group}/ws", self.addr)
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
