pub mod assets;
pub mod auth;
pub mod crafting;
pub mod error;
pub mod error_page;
pub mod groups;
pub mod history;
pub mod invite;
pub mod item_icons;
pub mod items;
pub mod live;
pub mod middleware;
pub mod origin;
pub mod overlay;
pub mod pages;
pub mod price_chart;
pub mod queue;
pub mod rate_limit;
pub mod router;

use axum::http::HeaderMap;
use poe_queue_domain::group::value::GroupId;

/// Requests from fixi carry `FX-Request` and expect a fragment or a status code, not a page.
pub(crate) fn is_fixi(headers: &HeaderMap) -> bool {
    headers.contains_key("fx-request")
}

pub(crate) fn group_url(id: &GroupId) -> String {
    format!("/groups/{}", id.as_uuid())
}
