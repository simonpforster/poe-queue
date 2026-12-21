//! Craft versus buy for 21/20 gems (ADR 0011): the panel on the price check
//! page, and the note on queue entries named like `Spark 21/20`.

use askama::Template;
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Redirect, Response};

use poe_queue_application::port::inbound::crafting::{
    CompareGemCraft, GemCraftView, RefreshGemPrices, TradeLookup, TradeProblem,
};
use poe_queue_application::port::inbound::group::QueryGroups;
use poe_queue_domain::crafting::gem::{GemTarget, Verdict};
use poe_queue_domain::group::value::GroupId;
use poe_queue_domain::league::League;
use poe_queue_domain::user::value::UserId;

use super::error::AppError;
use super::items::{format_price, pick_league, PriceTag};
use super::pages::render_template;
use super::queue::is_fixi;
use crate::state::AppState;

pub struct InputRow {
    pub name: String,
    pub quantity: String,
    pub total: Option<PriceTag>,
}

pub struct VerdictRow {
    pub craft: bool,
    pub saving: PriceTag,
}

/// A comparison as the panel shows it.
pub struct GemCraftRow {
    pub target: String,
    /// The gem's image from its cached trade search; empty without one.
    pub icon_url: String,
    pub kind: &'static str,
    /// e.g. `1 in 8`.
    pub chance: String,
    pub inputs: Vec<InputRow>,
    pub attempt: Option<PriceTag>,
    pub expected_attempts: String,
    pub expected: Option<PriceTag>,
    pub unlucky_attempts: u32,
    pub unlucky: Option<PriceTag>,
    pub buy: Option<PriceTag>,
    pub buy_listings: u32,
    pub search_url: Option<String>,
    pub problem: Option<String>,
    pub verdict: Option<VerdictRow>,
}

/// The short version on a queue entry.
pub struct GemCraftNote {
    pub expected: Option<PriceTag>,
    pub buy: Option<PriceTag>,
    pub verdict: Option<VerdictRow>,
    pub problem: Option<String>,
    /// The full comparison on the price check page.
    pub details_url: String,
}

fn tag(exalted: f64, rate: Option<f64>) -> PriceTag {
    format_price(exalted, rate.map(|r| exalted / r))
}

fn count(n: f64) -> String {
    if n.fract().abs() < 1e-9 {
        format!("{n:.0}")
    } else {
        format!("{n:.1}")
    }
}

fn problem_text(problem: TradeProblem, gem: &str) -> String {
    match problem {
        TradeProblem::NotSearched => "No trade price yet.".to_string(),
        TradeProblem::UnknownGem => {
            format!("The trade site has no gem called \u{201c}{gem}\u{201d}.")
        }
        TradeProblem::NoListings => {
            "Nobody is selling one for instant buyout right now.".to_string()
        }
        TradeProblem::RateLimited { retry_after_secs } => {
            format!("Trade search is busy; try again in {retry_after_secs}s.")
        }
        TradeProblem::Unavailable => "The trade site didn't answer; try again later.".to_string(),
    }
}

fn verdict_row(v: &GemCraftView) -> Option<VerdictRow> {
    v.verdict.map(|verdict| match verdict {
        Verdict::Craft { saving } => VerdictRow {
            craft: true,
            saving: tag(saving, v.divine_rate),
        },
        Verdict::Buy { saving } => VerdictRow {
            craft: false,
            saving: tag(saving, v.divine_rate),
        },
    })
}

pub(crate) fn details_url(league: &League, target: &GemTarget) -> String {
    format!(
        "/items?gem={}&league={}",
        encode_query(target.name()),
        encode_query(league.as_str())
    )
}

fn encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl From<GemCraftView> for GemCraftRow {
    fn from(v: GemCraftView) -> Self {
        let rate = v.divine_rate;
        let e = v.estimate;
        Self {
            target: v.target.to_string(),
            icon_url: v
                .icon
                .as_ref()
                .map(|i| i.as_str().to_string())
                .unwrap_or_default(),
            kind: v.kind.as_str(),
            chance: format!("1 in {}", count(1.0 / v.recipe.success_chance)),
            inputs: v
                .inputs
                .iter()
                .map(|i| InputRow {
                    name: i.name.clone(),
                    quantity: count(i.quantity),
                    total: i.unit_exalted.map(|u| tag(u * i.quantity, rate)),
                })
                .collect(),
            attempt: e.map(|e| tag(e.attempt_cost, rate)),
            expected_attempts: count(1.0 / v.recipe.success_chance),
            expected: e.map(|e| tag(e.expected_cost, rate)),
            unlucky_attempts: e.map_or(0, |e| e.unlucky_attempts),
            unlucky: e.map(|e| tag(e.unlucky_cost, rate)),
            buy: v.buy.as_ref().map(|b| tag(b.exalted, rate)),
            buy_listings: v.buy.as_ref().map_or(0, |b| b.listings),
            verdict: verdict_row(&v),
            problem: v.problem.map(|p| problem_text(p, v.target.name())),
            search_url: v.search_url,
        }
    }
}

impl From<GemCraftView> for GemCraftNote {
    fn from(v: GemCraftView) -> Self {
        Self {
            expected: v.estimate.map(|e| tag(e.expected_cost, v.divine_rate)),
            buy: v.buy.as_ref().map(|b| tag(b.exalted, v.divine_rate)),
            verdict: verdict_row(&v),
            problem: v
                .problem
                .filter(|_| v.buy.is_none())
                .map(|p| problem_text(p, v.target.name())),
            details_url: details_url(&v.league, &v.target),
        }
    }
}

/// The panel's content: a prompt, an invalid name, or a comparison.
pub struct GemCraftPanel {
    pub gem: String,
    pub error: Option<String>,
    pub result: Option<GemCraftRow>,
}

#[derive(Template)]
#[template(path = "partials/gem_craft.html")]
pub struct GemCraftFragment {
    pub panel: GemCraftPanel,
}

/// Compare for the gem named in a request; empty input shows the prompt.
pub(crate) async fn panel(
    state: &AppState,
    league: &League,
    gem: &str,
) -> Result<GemCraftPanel, AppError> {
    let gem = gem.trim().to_string();
    if gem.is_empty() {
        return Ok(GemCraftPanel {
            gem,
            error: None,
            result: None,
        });
    }
    // Accept "Spark 21/20" as well as "Spark".
    let target = GemTarget::from_entry_name(&gem)
        .map(Ok)
        .unwrap_or_else(|| GemTarget::new(&gem));
    let Ok(target) = target else {
        return Ok(GemCraftPanel {
            gem,
            error: Some("Gem names use letters, spaces, apostrophes and hyphens.".into()),
            result: None,
        });
    };
    let view = state
        .crafting
        .compare(league, &target, TradeLookup::IfStale)
        .await
        .map_err(|e| {
            tracing::error!("gem craft comparison failed: {e}");
            AppError(
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "internal error".to_string(),
            )
        })?;
    Ok(GemCraftPanel {
        gem: view.target.name().to_string(),
        error: None,
        result: Some(view.into()),
    })
}

#[derive(serde::Deserialize, Default)]
pub struct GemCraftParams {
    #[serde(default)]
    pub gem: String,
    #[serde(default)]
    pub league: String,
}

/// `GET /items/gem-craft?gem=&league=`: the panel fragment for fixi; plain
/// requests go to the price check page, which renders the panel open.
pub async fn gem_craft(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(params): Query<GemCraftParams>,
) -> Result<Response, AppError> {
    if !is_fixi(&headers) {
        let url = format!(
            "/items?gem={}&league={}",
            encode_query(params.gem.trim()),
            encode_query(params.league.trim())
        );
        return Ok(Redirect::to(&url).into_response());
    }
    let (league, _) = pick_league(&state, &params.league).await;
    let panel = panel(&state, &league, &params.gem).await?;
    Ok(render_template(&GemCraftFragment { panel }))
}

/// After an entry is added or renamed to a 21/20 gem, look up its trade price
/// in the background; the live queue updates when it lands.
pub(crate) fn spawn_lookup(
    state: &AppState,
    actor: &UserId,
    group_id: &GroupId,
    name: Option<&str>,
) {
    let Some(target) = name.and_then(GemTarget::from_entry_name) else {
        return;
    };
    let (state, actor, group_id) = (state.clone(), actor.clone(), group_id.clone());
    tokio::spawn(async move {
        let league = match state.groups.view(&group_id, Some(&actor)).await {
            Ok(g) => g.league,
            Err(e) => return tracing::warn!(error = %e, "could not load group for gem lookup"),
        };
        if let Err(e) = state.crafting.refresh_one(&league, &target).await {
            tracing::warn!(gem = %target, error = %e, "gem trade lookup failed");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn details_links_encode_names_and_leagues() {
        let url = details_url(
            &League::new("HC Conquerors").unwrap(),
            &GemTarget::new("Alchemist's Boon").unwrap(),
        );
        assert_eq!(
            url,
            "/items?gem=Alchemist%27s%20Boon&league=HC%20Conquerors"
        );
    }

    #[test]
    fn counts_drop_needless_decimals() {
        assert_eq!(count(8.0), "8");
        assert_eq!(count(32.0), "32");
        assert_eq!(count(2.5), "2.5");
    }
}
