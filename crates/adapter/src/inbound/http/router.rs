use axum::Router;
use axum::middleware;
use axum::routing::{get, post};
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::compression::CompressionLayer;
use tower_http::trace::TraceLayer;

use super::assets;
use super::auth;
use super::crafting;
use super::error_page::{error_pages, not_found};
use super::groups;
use super::history;
use super::invite;
use super::items;
use super::live;
use super::middleware::{auth_optional, auth_required};
use super::origin::reject_cross_origin;
use super::overlay;
use super::pages;
use super::price_chart;
use super::queue;
use crate::state::AppState;

pub fn build_router(state: AppState) -> Router {
    let public = Router::new()
        // For load balancer and uptime probes: answers once the app is up
        // (migrations have run by then).
        .route("/healthz", get(|| async { "ok" }))
        .route("/login", get(pages::login_page).post(auth::handle_login))
        .route(
            "/register",
            get(pages::register_page).post(auth::handle_register),
        )
        .route(
            "/",
            get(|| async { axum::response::Redirect::to("/dashboard") }),
        );

    // Open to anonymous visitors, with the session user attached when present:
    // public groups are viewable read-only (ADR 0006; the use case decides
    // access) and price check needs no account.
    let optional_auth = Router::new()
        .route("/groups/{id}", get(queue::view_group))
        .route("/groups/{id}/ws", get(live::group_socket))
        .route("/groups/{id}/purchased", get(history::purchased_page))
        .route("/groups/{id}/activity", get(history::activity))
        .route(
            "/groups/{id}/entries/{entry}/chart",
            get(price_chart::entry_chart),
        )
        .route(
            "/groups/{id}/entries/{entry}/history",
            get(price_chart::entry_history_page),
        )
        .route("/items", get(items::search_items))
        .route("/items/gem-craft", get(crafting::gem::gem_craft))
        .route("/invite/{code}", get(invite::view_invite))
        .layer(middleware::from_fn(auth_optional));

    // Opened by the token in the path alone, so no session (ADR 0021).
    let overlay = Router::new()
        .route("/overlay/{token}", get(overlay::overlay_page))
        .route("/overlay/{token}/live", get(overlay::overlay_socket))
        .layer(middleware::from_fn(overlay::overlay_headers));

    let protected = Router::new()
        .route("/dashboard", get(pages::dashboard_page))
        .route("/logout", post(auth::handle_logout))
        .route("/groups", post(groups::create_group))
        .route("/groups/join", post(groups::join_group))
        .route("/invite/{code}", post(invite::accept_invite))
        .route("/groups/{id}/leave", post(groups::leave_group))
        .route("/groups/{id}/delete", post(groups::delete_group))
        .route("/groups/{id}/visibility", post(groups::set_visibility))
        .route("/groups/{id}/league", post(groups::set_league))
        .route(
            "/groups/{id}/invite/regenerate",
            post(groups::regenerate_invite),
        )
        .route("/groups/{id}/overlay", get(queue::overlay_settings))
        .route("/groups/{id}/overlay/enable", post(groups::enable_overlay))
        .route(
            "/groups/{id}/overlay/regenerate",
            post(groups::regenerate_overlay),
        )
        .route(
            "/groups/{id}/overlay/disable",
            post(groups::disable_overlay),
        )
        .route(
            "/groups/{id}/overlay/settings",
            post(groups::set_overlay_settings),
        )
        .route(
            "/groups/{id}/members/{user_id}/kick",
            post(groups::kick_member),
        )
        .route("/groups/{id}/entries", post(queue::add_entry))
        .route("/groups/{id}/entries/{entry}/move", post(queue::move_entry))
        .route(
            "/groups/{id}/entries/{entry}/edit",
            get(history::edit_form).post(queue::edit_entry),
        )
        .route(
            "/groups/{id}/entries/{entry}/{action}",
            post(queue::entry_action),
        )
        .layer(middleware::from_fn(auth_required));

    Router::new()
        .merge(public)
        .merge(optional_auth)
        .merge(overlay)
        .merge(protected)
        .route("/static/{file}", get(assets::serve))
        .fallback(not_found)
        // Inner to outer: a panic becomes a 500, cross-site posts a 403, and
        // either becomes an error page before compression.
        .layer(CatchPanicLayer::new())
        .layer(middleware::from_fn(reject_cross_origin))
        .layer(middleware::from_fn(error_pages))
        .layer(CompressionLayer::new())
        .layer(
            TraceLayer::new_for_http().make_span_with(|req: &axum::extract::Request| {
                tracing::debug_span!(
                    "request",
                    method = %req.method(),
                    uri = %overlay::log_uri(req.uri()),
                    version = ?req.version(),
                )
            }),
        )
        .with_state(state)
}
