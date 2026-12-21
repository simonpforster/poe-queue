use askama::Template;
use axum::extract::{Extension, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};

use poe_queue_application::port::inbound::auth::AuthenticatedUser;
use poe_queue_application::port::inbound::item::{
    ItemServiceError, ItemView, SearchItems, MIN_QUERY_LEN,
};

use super::error::AppError;
use super::pages::render_template;
use crate::state::AppState;

#[derive(serde::Deserialize, Default)]
pub struct SearchParams {
    #[serde(default)]
    pub q: String,
}

pub struct ItemRow {
    pub name: String,
    pub base_type: Option<String>,
    pub category: String,
    pub icon_url: String,
    /// Short display price, e.g. `412 div` or `3.5 ex`.
    pub price: Option<String>,
    /// Exact price in exalted, for the tooltip.
    pub price_exact: Option<String>,
    pub stale: bool,
}

impl From<ItemView> for ItemRow {
    fn from(v: ItemView) -> Self {
        Self {
            price: v.price_exalted.map(|ex| format_price(ex, v.price_divine)),
            price_exact: v.price_exalted.map(|ex| format!("{ex:.2} exalted")),
            name: v.name,
            base_type: v.base_type,
            category: v.category,
            icon_url: v.icon_url,
            stale: v.price_stale,
        }
    }
}

/// Show divines once an item is worth at least one, otherwise exalted.
pub(crate) fn format_price(exalted: f64, divine: Option<f64>) -> String {
    fn short(n: f64) -> String {
        let s = if n >= 100.0 {
            format!("{n:.0}")
        } else if n >= 10.0 {
            format!("{n:.1}")
        } else {
            format!("{n:.2}")
        };
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s
        }
    }
    match divine {
        Some(d) if d >= 1.0 => format!("{} div", short(d)),
        _ => format!("{} ex", short(exalted)),
    }
}

#[derive(Template)]
#[template(path = "partials/item_results.html")]
pub struct ItemResults {
    pub query: String,
    pub results: Vec<ItemRow>,
    pub min_query_len: usize,
}

#[derive(Template)]
#[template(path = "pages/items.html")]
pub struct ItemsPage {
    pub user: Option<AuthenticatedUser>,
    pub query: String,
    pub results: Vec<ItemRow>,
    pub min_query_len: usize,
}

impl From<ItemServiceError> for AppError {
    fn from(err: ItemServiceError) -> Self {
        tracing::error!("item service error: {err}");
        AppError(
            axum::http::StatusCode::INTERNAL_SERVER_ERROR,
            "internal error".to_string(),
        )
    }
}

/// `GET /items?q=` renders the full page, or only the results fragment when
/// requested by fixi (`FX-Request` header).
pub async fn search_items(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    headers: HeaderMap,
    Query(params): Query<SearchParams>,
) -> Result<Response, AppError> {
    let query = params.q.trim().to_string();
    let results: Vec<ItemRow> = state
        .items
        .search(&query)
        .await?
        .into_iter()
        .map(ItemRow::from)
        .collect();

    if headers.contains_key("fx-request") {
        return Ok(render_template(&ItemResults {
            query,
            results,
            min_query_len: MIN_QUERY_LEN,
        }));
    }
    Ok(render_template(&ItemsPage {
        user: user.map(|Extension(u)| u),
        query,
        results,
        min_query_len: MIN_QUERY_LEN,
    })
    .into_response())
}

#[cfg(test)]
mod tests {
    use super::format_price;

    #[test]
    fn formats_prices() {
        assert_eq!(format_price(120_000.0, Some(400.0)), "400 div");
        assert_eq!(format_price(465.0, Some(1.5)), "1.5 div");
        assert_eq!(format_price(42.26, Some(0.14)), "42.3 ex");
        assert_eq!(format_price(10.0, None), "10 ex");
        assert_eq!(format_price(0.25, None), "0.25 ex");
        assert_eq!(format_price(3.0, None), "3 ex");
    }
}
