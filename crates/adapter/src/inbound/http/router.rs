use axum::middleware;
use axum::routing::{get, post};
use axum::Router;
use tower_http::compression::CompressionLayer;
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;

use super::auth;
use super::middleware::auth_required;
use super::pages;
use crate::state::AppState;

pub fn build_router(state: AppState) -> Router {
    let public = Router::new()
        .route("/login", get(pages::login_page))
        .route("/login", post(auth::handle_login))
        .route("/register", get(pages::register_page))
        .route("/register", post(auth::handle_register))
        .route("/", get(|| async { axum::response::Redirect::to("/dashboard") }));

    let protected = Router::new()
        .route("/dashboard", get(pages::dashboard_page))
        .route("/logout", post(auth::handle_logout))
        .layer(middleware::from_fn(auth_required));

    Router::new()
        .merge(public)
        .merge(protected)
        .nest_service("/static", ServeDir::new("static"))
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
