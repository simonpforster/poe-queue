use super::is_fixi;
use askama::Template;
use axum::extract::{Extension, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};

use poe_queue_application::port::inbound::auth::AuthenticatedUser;
use poe_queue_application::port::inbound::item::{
    ItemServiceError, ItemView, MIN_QUERY_LEN, RefreshPrices, SearchItems,
};
use poe_queue_application::port::inbound::league::QueryLeagues;
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::item::value::MOST_SHOWN_EXALTED;
use poe_queue_domain::league::League;

use super::crafting::gem::{self as crafting, GemCraftPanel};
use super::error::AppError;
use super::item_icons::icon_ref;
use super::pages::render_template;
use crate::state::AppState;

#[derive(serde::Deserialize, Default)]
pub struct SearchParams {
    #[serde(default)]
    pub q: String,
    /// One of the selectable leagues; anything else means the default.
    #[serde(default)]
    pub league: String,
    /// A gem to compare crafting and buying at 21/20, e.g. `Spark`.
    #[serde(default)]
    pub gem: String,
}

/// The league to price in, and the leagues to offer.
pub(crate) async fn pick_league(state: &AppState, requested: &str) -> (League, Vec<League>) {
    let leagues = state.leagues.selectable().await;
    let league = match leagues.iter().find(|l| l.as_str() == requested.trim()) {
        Some(l) => l.clone(),
        None => state.leagues.default_league().await,
    };
    (league, leagues)
}

pub struct ItemRow {
    pub name: String,
    pub base_type: Option<String>,
    pub category: String,
    pub icon_url: String,
    /// Shown without an image: see `item_icons::icon_ref`.
    pub fallback_icon: String,
    /// Short display price, e.g. 412 divine or 3.5 exalted.
    pub price: Option<PriceTag>,
    /// Exact price in exalted, for the tooltip.
    pub price_exact: Option<String>,
    pub stale: bool,
}

/// The category icon of a catalogue item.
pub(crate) fn catalogue_icon_ref(v: &ItemView) -> String {
    icon_ref(ItemCategory::from_catalogue(
        &v.category,
        &v.name,
        v.base_type.as_deref(),
    ))
}

impl From<ItemView> for ItemRow {
    fn from(v: ItemView) -> Self {
        Self {
            price: v.price_exalted.map(|ex| format_price(ex, v.price_divine)),
            price_exact: v.price_exalted.map(exact_price),
            fallback_icon: catalogue_icon_ref(&v),
            name: v.name,
            base_type: v.base_type,
            category: v.category,
            icon_url: v.icon_url,
            stale: v.price_stale,
        }
    }
}

/// The currency a price is shown in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Currency {
    Divine,
    Exalted,
}

impl Currency {
    /// Icon from the `PoE` CDN, the same host as the item icons.
    #[must_use]
    pub fn icon(&self) -> &'static str {
        match self {
            Currency::Divine => {
                "https://web.poecdn.com/gen/image/WzI1LDE0LHsiZiI6IjJESXRlbXMvQ3VycmVuY3kvQ3VycmVuY3lNb2RWYWx1ZXMiLCJzY2FsZSI6MSwicmVhbG0iOiJwb2UyIn1d/2986e220b3/CurrencyModValues.png"
            }
            Currency::Exalted => {
                "https://web.poecdn.com/gen/image/WzI1LDE0LHsiZiI6IjJESXRlbXMvQ3VycmVuY3kvQ3VycmVuY3lBZGRNb2RUb1JhcmUiLCJzY2FsZSI6MSwicmVhbG0iOiJwb2UyIn1d/ad7c366789/CurrencyAddModToRare.png"
            }
        }
    }

    /// Spoken by screen readers and shown if the icon fails to load.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Currency::Divine => "divine",
            Currency::Exalted => "exalted",
        }
    }
}

/// A short display price: an amount and the currency icon next to it.
#[derive(Debug, Clone, PartialEq)]
pub struct PriceTag {
    pub amount: String,
    pub currency: Currency,
}

impl PriceTag {
    #[must_use]
    pub fn icon(&self) -> &'static str {
        self.currency.icon()
    }

    #[must_use]
    pub fn name(&self) -> &'static str {
        self.currency.name()
    }
}

/// Prices below this would round to nothing.
const SMALLEST_SHOWN: f64 = 0.01;

fn is_tiny(n: f64) -> bool {
    n > 0.0 && n < SMALLEST_SHOWN
}

/// The price in exalted for a tooltip, e.g. `3.50 exalted`.
pub(crate) fn exact_price(exalted: f64) -> String {
    if exalted.is_nan() || exalted < -MOST_SHOWN_EXALTED {
        "n/a".to_string()
    } else if exalted > MOST_SHOWN_EXALTED {
        format!(">{MOST_SHOWN_EXALTED} exalted")
    } else if is_tiny(exalted) {
        format!("<{SMALLEST_SHOWN} exalted")
    } else {
        format!("{exalted:.2} exalted")
    }
}

/// An amount as the board shows it: up to two decimals, no trailing zeros.
pub(crate) fn short_amount(n: f64) -> String {
    if n.is_nan() || n < -MOST_SHOWN_EXALTED {
        return "n/a".to_string();
    }
    if n > MOST_SHOWN_EXALTED {
        return format!(">{MOST_SHOWN_EXALTED}");
    }
    if is_tiny(n) {
        return format!("<{SMALLEST_SHOWN}");
    }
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

/// Show divines once an item is worth at least one, otherwise exalted.
pub(crate) fn format_price(exalted: f64, divine: Option<f64>) -> PriceTag {
    match divine {
        // Infinite when the divine rate is close to zero.
        Some(d) if d >= 1.0 && d.is_finite() => PriceTag {
            amount: short_amount(d),
            currency: Currency::Divine,
        },
        _ => PriceTag {
            amount: short_amount(exalted),
            currency: Currency::Exalted,
        },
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
    pub league: League,
    pub leagues: Vec<League>,
    pub query: String,
    pub results: Vec<ItemRow>,
    pub min_query_len: usize,
    pub panel: GemCraftPanel,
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
///
/// # Errors
///
/// Returns an [`AppError`] when the search or rendering fails.
pub async fn search_items(
    State(state): State<AppState>,
    user: Option<Extension<AuthenticatedUser>>,
    headers: HeaderMap,
    Query(params): Query<SearchParams>,
) -> Result<Response, AppError> {
    let query = params.q.trim().to_string();
    let (league, leagues) = pick_league(&state, &params.league).await;
    // The scheduled refresh prices only the default league and the groups'.
    if league != state.leagues.default_league().await
        && let Err(e) = state.items.ensure_prices(&league).await
    {
        tracing::warn!(%league, error = %e, "could not fetch prices for league");
    }
    let results: Vec<ItemRow> = state
        .items
        .search(&league, &query)
        .await?
        .into_iter()
        .map(ItemRow::from)
        .collect();

    if is_fixi(&headers) {
        return Ok(render_template(&ItemResults {
            query,
            results,
            min_query_len: MIN_QUERY_LEN,
        }));
    }
    let panel = crafting::panel(&state, &league, &params.gem).await?;
    Ok(render_template(&ItemsPage {
        panel,
        user: user.map(|Extension(u)| u),
        league,
        leagues,
        query,
        results,
        min_query_len: MIN_QUERY_LEN,
    })
    .into_response())
}

#[cfg(test)]
mod tests {
    use super::{Currency, exact_price, format_price};

    fn tag(exalted: f64, divine: Option<f64>) -> (String, Currency) {
        let t = format_price(exalted, divine);
        (t.amount, t.currency)
    }

    #[test]
    fn formats_prices() {
        assert_eq!(
            tag(120_000.0, Some(400.0)),
            ("400".to_string(), Currency::Divine)
        );
        assert_eq!(tag(465.0, Some(1.5)), ("1.5".to_string(), Currency::Divine));
        assert_eq!(
            tag(42.26, Some(0.14)),
            ("42.3".to_string(), Currency::Exalted)
        );
        assert_eq!(tag(10.0, None), ("10".to_string(), Currency::Exalted));
        assert_eq!(tag(0.25, None), ("0.25".to_string(), Currency::Exalted));
        assert_eq!(tag(3.0, None), ("3".to_string(), Currency::Exalted));
    }

    #[test]
    fn extreme_prices_are_shown_sensibly() {
        assert_eq!(tag(0.004, None), ("<0.01".to_string(), Currency::Exalted));
        assert_eq!(tag(0.01, None), ("0.01".to_string(), Currency::Exalted));
        assert_eq!(tag(0.0, None), ("0".to_string(), Currency::Exalted));
        assert_eq!(
            tag(5.0, Some(f64::INFINITY)),
            ("5".to_string(), Currency::Exalted)
        );
        assert_eq!(exact_price(0.004), "<0.01 exalted");
        assert_eq!(exact_price(3.5), "3.50 exalted");
        assert_eq!(exact_price(1e300), ">1000000000000 exalted");
        assert_eq!(format_price(f64::MAX, None).amount, ">1000000000000");
    }
}
