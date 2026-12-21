//! Real-time group page updates over a WebSocket (ADR 0008).
//!
//! Each open group page holds one socket. When a domain event arrives for the
//! group, the connection re-renders the changing regions of the page for its
//! own viewer and sends them as one HTML message; the client swaps each
//! top-level element in by id. Rendering per viewer keeps access rules in the
//! use cases: a member and a read-only visitor get different HTML, and a viewer
//! who loses access stops getting updates at the next event.

use std::time::Duration;

use askama::Template;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::broadcast::Receiver;
use uuid::Uuid;

use poe_queue_application::port::inbound::auth::AuthenticatedUser;
use poe_queue_application::port::inbound::group::QueryGroups;
use poe_queue_application::port::inbound::queue::QueryQueue;
use poe_queue_domain::event::DomainEvent;
use poe_queue_domain::group::value::{GroupId, Visibility};
use poe_queue_domain::user::value::UserId;

use super::error::AppError;
use super::pages::GroupLive;
use super::queue::BoardRows;
use crate::state::AppState;

/// Close code telling the client to reload the page: the viewer's access or
/// the page layout changed, or the group is gone.
const CLOSE_RELOAD: u16 = 4001;
/// Keeps idle connections open through proxies that drop silent sockets.
const PING_EVERY: Duration = Duration::from_secs(30);

/// What the rest of the page (outside the pushed regions) was rendered for.
/// When it changes, swapping regions isn't enough and the client reloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Layout {
    can_modify: bool,
    is_owner: bool,
    is_public: bool,
}

struct Rendered {
    layout: Layout,
    html: String,
}

/// `GET /groups/{id}/ws`: upgrade to a socket that streams page updates.
pub async fn group_socket(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    ws: WebSocketUpgrade,
) -> Response {
    // Browsers send cookies with cross-site WebSocket handshakes, so check the
    // origin to stop other sites reading a private group (CSWSH).
    if !same_origin(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let group_id = GroupId::from_uuid(id);
    let viewer = user.map(|Extension(u)| u.user_id);

    // Subscribe before the first render so no change can fall between them.
    let events = state.events.subscribe(&group_id);
    // Render before upgrading, so a group the viewer can't see is a plain 404.
    let first = match render(&state, &group_id, viewer.as_ref()).await {
        Ok(r) => r,
        Err(e) => return e.into_response(),
    };
    ws.on_upgrade(move |socket| run(socket, state, group_id, viewer, events, first))
}

async fn run(
    mut socket: WebSocket,
    state: AppState,
    group_id: GroupId,
    viewer: Option<UserId>,
    mut events: Receiver<DomainEvent>,
    first: Rendered,
) {
    // The first message brings a page that was loaded a while ago, or before a
    // reconnect, up to date.
    let layout = first.layout;
    if socket.send(Message::Text(first.html.into())).await.is_err() {
        return;
    }
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await; // completes immediately

    loop {
        tokio::select! {
            event = events.recv() => {
                // A lagging receiver missed events, but they only mean
                // "re-render", which is what happens next anyway.
                if let Err(RecvError::Closed) = event {
                    break;
                }
                // Coalesce a burst of events into one render.
                while matches!(events.try_recv(), Ok(_) | Err(TryRecvError::Lagged(_))) {}

                match render(&state, &group_id, viewer.as_ref()).await {
                    Ok(r) if r.layout == layout => {
                        if socket.send(Message::Text(r.html.into())).await.is_err() {
                            break;
                        }
                    }
                    Ok(_) => {
                        close_reload(&mut socket, "layout changed").await;
                        break;
                    }
                    Err(AppError(StatusCode::NOT_FOUND, _)) => {
                        close_reload(&mut socket, "no access").await;
                        break;
                    }
                    // Logged where the error was built; try again next event.
                    Err(_) => {}
                }
            }
            msg = socket.recv() => match msg {
                // The client never sends anything we act on; pongs and pings
                // are handled by the library.
                Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                Some(Ok(_)) => {}
            },
            _ = ping.tick() => {
                if socket.send(Message::Ping(Default::default())).await.is_err() {
                    break;
                }
            }
        }
    }
}

async fn close_reload(socket: &mut WebSocket, reason: &'static str) {
    let frame = CloseFrame {
        code: CLOSE_RELOAD,
        reason: reason.into(),
    };
    let _ = socket.send(Message::Close(Some(frame))).await;
}

async fn render(
    state: &AppState,
    group_id: &GroupId,
    viewer: Option<&UserId>,
) -> Result<Rendered, AppError> {
    let view = state.groups.view(group_id, viewer).await?;
    let board = state.queue.board(group_id, viewer).await?;
    let layout = Layout {
        can_modify: view.access.can_modify(),
        is_owner: view.access.is_owner(),
        is_public: view.visibility == Visibility::Public,
    };
    let live = GroupLive::from_view(view, viewer, BoardRows::from_view(board, None));
    let html = live.render().map_err(|e| {
        tracing::error!("template render error: {e}");
        AppError(StatusCode::INTERNAL_SERVER_ERROR, "render error".into())
    })?;
    Ok(Rendered { layout, html })
}

/// True when the request has no `Origin` (not a browser) or its host matches
/// the `Host` the request was sent to.
fn same_origin(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let (Ok(origin), Some(Ok(host))) = (
        origin.to_str(),
        headers.get(header::HOST).map(|h| h.to_str()),
    ) else {
        return false;
    };
    origin
        .split_once("://")
        .is_some_and(|(_, authority)| authority.eq_ignore_ascii_case(host))
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(origin: Option<&str>, host: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, HeaderValue::from_str(host).unwrap());
        if let Some(o) = origin {
            h.insert(header::ORIGIN, HeaderValue::from_str(o).unwrap());
        }
        h
    }

    #[test]
    fn origin_must_match_host() {
        assert!(same_origin(&headers(None, "localhost:8080")));
        assert!(same_origin(&headers(
            Some("http://localhost:8080"),
            "localhost:8080"
        )));
        assert!(same_origin(&headers(
            Some("https://Queue.example"),
            "queue.example"
        )));
        assert!(!same_origin(&headers(
            Some("https://evil.example"),
            "queue.example"
        )));
        assert!(!same_origin(&headers(
            Some("http://localhost:9999"),
            "localhost:8080"
        )));
        assert!(!same_origin(&headers(Some("null"), "localhost:8080")));
    }
}
