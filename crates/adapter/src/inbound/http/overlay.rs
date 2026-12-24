//! The stream overlay: a read-only page for OBS or Streamlabs, opened by a
//! secret token in its path, and its live socket (ADR 0021).
//!
//! The token is the only credential. Whatever it fails on (wrong shape,
//! unknown, revoked, group gone) is the same plain 404.

use std::borrow::Cow;

use askama::Template;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Request, State};
use axum::http::{StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use tokio::sync::broadcast::Receiver;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};

use poe_queue_application::port::inbound::group::{OverlayView, QueryGroups};
use poe_queue_application::port::inbound::queue::{OverlayEntry, QueryQueue};
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::group::overlay::OverlaySettings;
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::league::League;

use super::items::{Currency, short_amount};
use super::live::{MAX_INCOMING_BYTES, PING_EVERY, stopping};
use super::pages::{OverlayPreview, render_template};
use crate::state::AppState;

/// Close code for a socket whose link no longer works. The page empties and
/// stops reconnecting.
const CLOSE_REVOKED: u16 = 4004;
const TOKEN_LEN: usize = 64;

/// One entry as the overlay shows it.
pub struct OverlayRow {
    pub name: String,
    pub icon_url: String,
    /// Shown without an image: see `item_icons::icon_ref`.
    pub fallback_icon: String,
    /// In divine; `None` hides the price line.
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
                price: e.divine.filter(|_| settings.show_prices).map(short_amount),
                fallback_icon: super::item_icons::icon_ref(e.category),
                name: e.name,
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

/// The overlay for `token` as of now, or `None` when the link doesn't work.
async fn current(
    state: &AppState,
    token: &str,
) -> Result<Option<(OverlayView, String)>, StatusCode> {
    if !is_token(token) {
        return Ok(None);
    }
    let internal = |e: &dyn std::fmt::Display| {
        tracing::error!("overlay: {e}");
        StatusCode::INTERNAL_SERVER_ERROR
    };
    let Some(view) = state
        .groups
        .overlay_for_token(token)
        .await
        .map_err(|e| internal(&e))?
    else {
        return Ok(None);
    };
    let entries = state
        .queue
        .overlay_entries(
            &view.group_id,
            &view.league,
            usize::from(view.settings.depth.get()),
        )
        .await
        .map_err(|e| internal(&e))?;
    let html = OverlayItems::new(view.settings, entries)
        .render()
        .map_err(|e| internal(&e))?;
    Ok(Some((view, html)))
}

/// `GET /overlay/{token}`
pub async fn overlay_page(State(state): State<AppState>, Path(token): Path<String>) -> Response {
    match current(&state, &token).await {
        Ok(Some((_, items))) => render_template(&OverlayPage { items }),
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(status) => status.into_response(),
    }
}

/// `GET /overlay/{token}/live`: pushes the overlay's HTML whenever it changes.
pub async fn overlay_socket(
    State(state): State<AppState>,
    Path(token): Path<String>,
    ws: WebSocketUpgrade,
) -> Response {
    let first = match current(&state, &token).await {
        Ok(Some(first)) => first,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(status) => return status.into_response(),
    };
    // Subscribe, then render again, so no change falls between the two.
    let events = state.events.subscribe(&first.0.group_id);
    let (view, html) = match current(&state, &token).await {
        Ok(Some(now)) => now,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(status) => return status.into_response(),
    };
    ws.max_message_size(MAX_INCOMING_BYTES)
        .max_frame_size(MAX_INCOMING_BYTES)
        .on_upgrade(move |socket| run(socket, state, token, view.group_id, events, html))
}

async fn run(
    mut socket: WebSocket,
    state: AppState,
    token: String,
    group_id: GroupId,
    mut events: Receiver<DomainEvent>,
    first: String,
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
                // Coalesce a burst of events into one render.
                while matches!(events.try_recv(), Ok(_) | Err(TryRecvError::Lagged(_))) {}

                match current(&state, &token).await {
                    Ok(Some((view, html))) if view.group_id == group_id => {
                        // Member changes and price refreshes often change nothing shown.
                        if html != last {
                            if socket.send(Message::Text(html.clone().into())).await.is_err() {
                                break;
                            }
                            last = html;
                        }
                    }
                    // Regenerated, turned off or deleted: stop showing data at once.
                    Ok(_) => {
                        let frame = CloseFrame { code: CLOSE_REVOKED, reason: "link revoked".into() };
                        let _ = socket.send(Message::Close(Some(frame))).await;
                        break;
                    }
                    // Logged where it happened; try again at the next event.
                    Err(_) => {}
                }
            }
            msg = socket.recv() => match msg {
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
            () = stopping(&mut shutdown) => {
                let frame = CloseFrame {
                    code: axum::extract::ws::close_code::AWAY,
                    reason: "server restarting".into(),
                };
                let _ = socket.send(Message::Close(Some(frame))).await;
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
            name: name.into(),
            icon_url: format!("https://web.poecdn.com/{name}.png"),
            category: None,
            divine,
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
    fn each_entry_shows_its_icon_and_name() {
        let out = html(
            settings(OverlayLayout::Horizontal, true),
            vec![entry("Headhunter", None), entry("Doom <Visor>", None)],
        );
        assert_eq!(out.matches("<li").count(), 2);
        assert!(out.contains("Headhunter"));
        assert!(out.contains("https://web.poecdn.com/Headhunter.png"));
        assert!(out.contains("Doom &#60;Visor&#62;") || out.contains("Doom &lt;Visor&gt;"));
        assert!(!out.contains("Doom <Visor>"), "names are escaped");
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
        assert!(on.contains("2.5"));
        assert!(on.contains(r#"alt="divine""#));
        let off = html(settings(OverlayLayout::Horizontal, false), entries());
        assert!(!off.contains("ov-price") && !off.contains("2.5"));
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
