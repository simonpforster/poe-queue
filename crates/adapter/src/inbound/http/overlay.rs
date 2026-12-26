//! The stream overlay: a read-only page for OBS or Streamlabs, opened by a
//! secret token in its path, and its live socket (ADR 0021).
//!
//! The token is the only credential. Whatever it fails on (wrong shape,
//! unknown, revoked, group gone) is the same plain 404.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use askama::Template;
use axum::extract::rejection::PathRejection;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Request, State};
use axum::http::{StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};

use poe_queue_application::port::inbound::group::{OverlayView, QueryGroups};
use poe_queue_application::port::inbound::queue::{OverlayEntry, QueryQueue};
use poe_queue_domain::crafting::gem::GemTarget;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::group::overlay::OverlaySettings;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::league::League;
use poe_queue_domain::user::value::UserId;

use super::items::{Currency, short_amount};
use super::live::{MAX_INCOMING_BYTES, PING_EVERY, stopping};
use super::pages::{OverlayPreview, render_template};
use crate::state::AppState;

/// Close code for a socket whose link no longer works. The page empties and
/// stops reconnecting.
const CLOSE_REVOKED: u16 = 4004;
/// Close code for a lookup that failed: the client reconnects with backoff
/// and gets the real answer, rather than keep content that may be revoked.
const CLOSE_ERROR: u16 = 1011;
const TOKEN_LEN: usize = 64;
/// Open sockets per overlay. A browser source needs one; the rest is slack
/// for reconnects and a second scene.
const MAX_SOCKETS: usize = 8;
/// Events that follow one another within this are rendered once.
const DEBOUNCE: Duration = Duration::from_millis(200);

static OPEN_SOCKETS: LazyLock<Mutex<HashMap<GroupId, usize>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Counts an open socket for its group until dropped.
struct SocketSlot(GroupId);

impl SocketSlot {
    fn take(group_id: &GroupId) -> Option<Self> {
        let mut open = OPEN_SOCKETS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let n = open.entry(group_id.clone()).or_default();
        if *n >= MAX_SOCKETS {
            return None;
        }
        *n += 1;
        Some(Self(group_id.clone()))
    }
}

impl Drop for SocketSlot {
    fn drop(&mut self) {
        let mut open = OPEN_SOCKETS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(n) = open.get_mut(&self.0) {
            *n -= 1;
            if *n == 0 {
                open.remove(&self.0);
            }
        }
    }
}

/// One entry as the overlay shows it.
pub struct OverlayRow {
    pub icon_url: String,
    /// Shown without an image: see `item_icons::icon_ref`.
    pub fallback_icon: String,
    /// In divine, `~` first for an estimate; `None` hides the badge.
    pub price: Option<String>,
}

/// The overlay's content: an empty queue renders nothing.
#[derive(Template)]
#[template(path = "partials/overlay_items.html")]
pub struct OverlayItems {
    pub layout: String,
    pub rows: Vec<OverlayRow>,
    pub divine_icon: &'static str,
}

impl OverlayItems {
    #[must_use]
    pub fn new(settings: OverlaySettings, entries: Vec<OverlayEntry>) -> Self {
        let rows = entries
            .into_iter()
            .map(|e| OverlayRow {
                price: e.divine.filter(|_| settings.show_prices).map(|d| {
                    let tilde = if e.estimated { "~" } else { "" };
                    format!("{tilde}{}", badge_amount(d))
                }),
                fallback_icon: super::item_icons::icon_ref(e.category),
                icon_url: e.icon_url,
            })
            .collect();
        Self {
            layout: settings.layout.to_string(),
            rows,
            divine_icon: Currency::Divine.icon(),
        }
    }
}

/// Thousands, millions and billions as `1.2k`, `12M`, `1.2B`, so the badge
/// stays inside its tile. `k` and `M` end where they would round up to 1000 of
/// themselves; `B` ends at 1e13, the last five-character form.
fn badge_amount(d: f64) -> String {
    // (divisor, lower bound, upper bound, suffix)
    const UNITS: [(f64, f64, f64, &str); 3] = [
        (1e3, 1e3, 999_500.0, "k"),
        (1e6, 999_500.0, 999_500_000.0, "M"),
        (1e9, 999_500_000.0, 1e13, "B"),
    ];
    let Some(&(divisor, _, _, suffix)) = UNITS
        .iter()
        .find(|(_, from, to, _)| (*from..*to).contains(&d))
    else {
        return short_amount(d);
    };
    let scaled = d / divisor;
    if scaled >= 10.0 {
        format!("{scaled:.0}{suffix}")
    } else {
        format!("{}{suffix}", format!("{scaled:.1}").trim_end_matches(".0"))
    }
}

/// The overlay for the owner's settings card, from the session rather than
/// the token. `None` when it can't be made: the card then shows no preview.
pub async fn preview(
    state: &AppState,
    group_id: &GroupId,
    league: &League,
    settings: OverlaySettings,
) -> Option<OverlayPreview> {
    let depth = usize::from(settings.depth.get());
    let entries = state
        .queue
        .overlay_entries(group_id, league, depth)
        .await
        .inspect_err(|e| tracing::error!("overlay preview: {e}"))
        .ok()?;
    let empty = entries.is_empty();
    let html = OverlayItems::new(settings, entries)
        .render()
        .inspect_err(|e| tracing::error!("overlay preview: {e}"))
        .ok()?;
    Some(OverlayPreview { html, empty })
}

#[derive(Template)]
#[template(path = "pages/overlay.html")]
struct OverlayPage {
    items: String,
}

/// Tokens are 64 lowercase hex characters; anything else can't be one, so it
/// never reaches the database.
fn is_token(token: &str) -> bool {
    token.len() == TOKEN_LEN
        && token
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn internal(e: &dyn std::fmt::Display) -> StatusCode {
    tracing::error!("overlay: {e}");
    StatusCode::INTERNAL_SERVER_ERROR
}

/// The group a token opens now, or `None` when the link doesn't work.
async fn lookup(state: &AppState, token: &str) -> Result<Option<OverlayView>, StatusCode> {
    if !is_token(token) {
        return Ok(None);
    }
    state
        .groups
        .overlay_for_token(token)
        .await
        .map_err(|e| internal(&e))
}

async fn render(state: &AppState, view: &OverlayView) -> Result<String, StatusCode> {
    let entries = state
        .queue
        .overlay_entries(
            &view.group_id,
            &view.league,
            usize::from(view.settings.depth.get()),
        )
        .await
        .map_err(|e| internal(&e))?;
    keep_searches_alive(state, &view.owner, &view.league, &entries);
    OverlayItems::new(view.settings, entries)
        .render()
        .map_err(|e| internal(&e))
}

/// An open overlay is a board view by the group's owner as far as the
/// tracker is concerned (ADR 0021), so prices stay fresh on stream. The
/// reporter keeps one report a day per search, however often this runs.
fn keep_searches_alive(
    state: &AppState,
    owner: &UserId,
    league: &League,
    entries: &[OverlayEntry],
) {
    let Some(views) = &state.views else {
        return;
    };
    let urls: Vec<String> = entries
        .iter()
        .filter_map(|e| e.trade_link.clone())
        .collect();
    let gems: Vec<GemTarget> = entries.iter().filter_map(|e| e.gem.clone()).collect();
    if urls.is_empty() && gems.is_empty() {
        return;
    }
    let (views, owner, league) = (views.clone(), owner.clone(), league.clone());
    tokio::spawn(async move { views.board_loaded(&owner, &league, &urls, &gems).await });
}

/// The token in the path. A path that isn't valid text can't hold one.
fn token_of(path: Result<Path<String>, PathRejection>) -> String {
    path.map_or_default(|Path(t)| t)
}

/// Every overlay route, with the headers a token's path needs. Anything
/// under `/overlay` that isn't one of them is the same 404.
pub fn router() -> axum::Router<AppState> {
    use axum::routing::get;
    axum::Router::new()
        .route("/overlay/", get(overlay_not_found))
        .nest(
            "/overlay",
            axum::Router::new()
                .route("/", get(overlay_not_found))
                .route("/{token}", get(overlay_page))
                .route("/{token}/", get(overlay_page))
                .route("/{token}/live", get(overlay_socket))
                .fallback(overlay_not_found),
        )
        .layer(axum::middleware::from_fn(overlay_headers))
}

/// `GET /overlay/{token}`
pub async fn overlay_page(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
) -> Response {
    let token = token_of(path);
    let view = match lookup(&state, &token).await {
        Ok(Some(view)) => view,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(status) => return status.into_response(),
    };
    match render(&state, &view).await {
        Ok(items) => render_template(&OverlayPage { items }),
        Err(status) => status.into_response(),
    }
}

/// Anything else under `/overlay/`: the same 404, with the same headers.
pub async fn overlay_not_found() -> StatusCode {
    StatusCode::NOT_FOUND
}

/// `GET /overlay/{token}/live`: pushes the overlay's HTML whenever it changes.
pub async fn overlay_socket(
    State(state): State<AppState>,
    path: Result<Path<String>, PathRejection>,
    ws: WebSocketUpgrade,
) -> Response {
    let token = token_of(path);
    let not_found = || StatusCode::NOT_FOUND.into_response();
    let first = match lookup(&state, &token).await {
        Ok(Some(view)) => view,
        Ok(None) => return not_found(),
        Err(status) => return status.into_response(),
    };
    let Some(slot) = SocketSlot::take(&first.group_id) else {
        return not_found();
    };
    // Subscribe, then read again, so no change falls between the two.
    let events = state.events.subscribe(&first.group_id);
    let (view, html) = match lookup(&state, &token).await {
        Ok(Some(view)) => match render(&state, &view).await {
            Ok(html) => (view, html),
            Err(status) => return status.into_response(),
        },
        Ok(None) => return not_found(),
        Err(status) => return status.into_response(),
    };
    ws.max_message_size(MAX_INCOMING_BYTES)
        .max_frame_size(MAX_INCOMING_BYTES)
        .on_upgrade(move |socket| run(socket, state, token, view.group_id, events, html, slot))
}

async fn close_with(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let frame = CloseFrame {
        code,
        reason: reason.into(),
    };
    let _ = socket.send(Message::Close(Some(frame))).await;
}

async fn run(
    mut socket: WebSocket,
    state: AppState,
    token: String,
    group_id: GroupId,
    mut events: Receiver<DomainEvent>,
    first: String,
    _slot: SocketSlot,
) {
    // The first message also brings a page that was loaded a while ago, or
    // before a reconnect, up to date.
    if socket
        .send(Message::Text(first.clone().into()))
        .await
        .is_err()
    {
        return;
    }
    let mut last = first;
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await; // completes immediately
    let mut shutdown = state.shutdown.clone();

    loop {
        tokio::select! {
            event = events.recv() => {
                if let Err(RecvError::Closed) = event {
                    break;
                }
                // Let a burst of events settle, then render once.
                tokio::time::sleep(DEBOUNCE).await;
                while matches!(events.try_recv(), Ok(_) | Err(TryRecvError::Lagged(_))) {}

                let fresh = match lookup(&state, &token).await {
                    Ok(Some(view)) if view.group_id == group_id => view,
                    // Regenerated, turned off or deleted: stop showing data at once.
                    Ok(_) => {
                        close_with(&mut socket, CLOSE_REVOKED, "link revoked").await;
                        break;
                    }
                    // Can't tell whether the link still works, so don't keep
                    // showing data: the client reconnects and gets an answer.
                    Err(_) => {
                        close_with(&mut socket, CLOSE_ERROR, "try again").await;
                        break;
                    }
                };
                let Ok(html) = render(&state, &fresh).await else {
                    close_with(&mut socket, CLOSE_ERROR, "try again").await;
                    break;
                };
                // Member changes and price refreshes often change nothing shown.
                if html != last {
                    if socket.send(Message::Text(html.clone().into())).await.is_err() {
                        break;
                    }
                    last = html;
                }
            }
            msg = socket.recv() => match msg {
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
            () = stopping(&mut shutdown) => {
                close_with(&mut socket, axum::extract::ws::close_code::AWAY, "server restarting").await;
                break;
            }
            _ = ping.tick() => {
                if socket.send(Message::Ping(axum::body::Bytes::default())).await.is_err() {
                    break;
                }
            }
        }
    }
}

/// On every overlay response, the 404s too: the token must not be kept in a
/// cache or history, or leave in a `Referer` header.
pub async fn overlay_headers(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    let headers = res.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        header::HeaderValue::from_static("no-referrer"),
    );
    res
}

/// The request address to log: overlay paths hold a secret token, so they
/// are logged as `/overlay/<redacted>`.
#[must_use]
pub fn log_uri(uri: &Uri) -> Cow<'_, str> {
    let path = uri.path();
    if path == "/overlay" || path.starts_with("/overlay/") {
        Cow::Borrowed("/overlay/<redacted>")
    } else {
        Cow::Owned(uri.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use poe_queue_domain::group::overlay::{OverlayDepth, OverlayLayout};
    use poe_queue_domain::item::category::ItemCategory;

    fn entry(name: &str, divine: Option<f64>) -> OverlayEntry {
        OverlayEntry {
            icon_url: format!("https://web.poecdn.com/{name}.png"),
            category: None,
            divine,
            estimated: false,
            trade_link: None,
            gem: None,
        }
    }

    fn settings(layout: OverlayLayout, show_prices: bool) -> OverlaySettings {
        OverlaySettings {
            depth: OverlayDepth::new(3).unwrap(),
            layout,
            show_prices,
        }
    }

    fn html(settings: OverlaySettings, entries: Vec<OverlayEntry>) -> String {
        OverlayItems::new(settings, entries).render().unwrap()
    }

    #[test]
    fn an_empty_queue_renders_nothing() {
        let out = html(settings(OverlayLayout::Horizontal, true), vec![]);
        assert!(out.trim().is_empty(), "{out:?}");
    }

    #[test]
    fn each_entry_is_a_tile_with_its_icon_and_no_name() {
        let out = html(
            settings(OverlayLayout::Horizontal, true),
            vec![entry("Headhunter", None), entry("Doom", None)],
        );
        assert_eq!(out.matches("<li").count(), 2);
        assert!(out.contains("https://web.poecdn.com/Headhunter.png"));
        assert!(!out.contains("ov-name") && !out.contains("ov-text"));
        assert!(!out.contains(">Headhunter<") && !out.contains(">Doom<"));
    }

    #[test]
    fn an_entry_without_an_image_gets_its_category_icon() {
        let mut e = entry("Ring", None);
        e.icon_url.clear();
        e.category = Some(ItemCategory::Ring);
        let out = html(settings(OverlayLayout::Horizontal, true), vec![e]);
        assert!(out.contains("item-icons.svg"));
        assert!(out.contains("#ring"));
    }

    #[test]
    fn the_layout_is_a_class_on_the_list() {
        let h = html(
            settings(OverlayLayout::Horizontal, true),
            vec![entry("A", None)],
        );
        let v = html(
            settings(OverlayLayout::Vertical, true),
            vec![entry("A", None)],
        );
        assert!(h.contains("ov-horizontal") && !h.contains("ov-vertical"));
        assert!(v.contains("ov-vertical") && !v.contains("ov-horizontal"));
    }

    #[test]
    fn prices_are_in_divine_and_only_when_asked_for() {
        let entries = || vec![entry("Priced", Some(2.5)), entry("Unpriced", None)];
        let on = html(settings(OverlayLayout::Horizontal, true), entries());
        assert_eq!(
            on.matches("ov-price").count(),
            1,
            "none for an unpriced entry"
        );
        assert!(on.contains(r#"class="ov-price">2.5<img"#), "{on}");
        assert!(on.contains(r#"alt="divine""#));
        let off = html(settings(OverlayLayout::Horizontal, false), entries());
        assert!(!off.contains("ov-price") && !off.contains("2.5"));
    }

    #[test]
    fn an_estimated_price_starts_with_a_tilde() {
        let mut e = entry("Gem", Some(7.8));
        e.estimated = true;
        let out = html(settings(OverlayLayout::Horizontal, true), vec![e]);
        assert!(out.contains("~7.8"), "{out}");
    }

    #[test]
    fn long_prices_are_compact_so_the_badge_fits_its_tile() {
        let cases = [
            (999.0, "999"),
            (1234.0, "1.2k"),
            (2000.0, "2k"),
            (12_345.0, "12k"),
        ];
        for (divine, shown) in cases {
            assert_eq!(badge_amount(divine), shown);
        }
        assert_eq!(badge_amount(2.5), "2.5");
    }

    #[test]
    fn only_a_64_character_lowercase_hex_string_is_a_token() {
        assert!(is_token(&"a0".repeat(32)));
        assert!(!is_token(""));
        assert!(!is_token(&"a".repeat(63)));
        assert!(!is_token(&"a".repeat(65)));
        assert!(!is_token(&"A".repeat(64)));
        assert!(!is_token(&"g".repeat(64)));
        assert!(!is_token(&format!("{}é", "a".repeat(62))));
    }

    #[test]
    fn overlay_paths_are_redacted_for_logs() {
        let uri = |s: &str| s.parse::<Uri>().unwrap();
        for path in [
            "/overlay/abc123",
            "/overlay/abc123/live",
            "/overlay/x?y=1",
            "/overlay/",
        ] {
            assert_eq!(log_uri(&uri(path)), "/overlay/<redacted>", "{path}");
        }
        assert_eq!(log_uri(&uri("/groups/1?q=a")), "/groups/1?q=a");
        assert_eq!(log_uri(&uri("/overlays")), "/overlays");
    }
}

#[cfg(test)]
mod fuzz_tests;
