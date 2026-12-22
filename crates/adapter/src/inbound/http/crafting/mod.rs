//! View pieces every crafting page shares: price tags, input rows, the
//! verdict and problem text. Each process has a module with its own rows and
//! handler (ADR 0014).

pub mod gem;

use poe_queue_application::port::inbound::crafting::{CraftInput, TradeProblem};
use poe_queue_domain::crafting::verdict::Verdict;

use super::items::{PriceTag, format_price};

pub struct InputRow {
    pub name: String,
    pub quantity: String,
    pub total: Option<PriceTag>,
}

pub struct VerdictRow {
    pub craft: bool,
    pub saving: PriceTag,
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

fn problem_text(problem: TradeProblem, target: &str) -> String {
    match problem {
        TradeProblem::NotSearched => "No trade price yet.".to_string(),
        TradeProblem::UnknownGem => {
            format!("The trade site has no gem called \u{201c}{target}\u{201d}.")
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

fn verdict_row(verdict: Option<Verdict>, rate: Option<f64>) -> Option<VerdictRow> {
    verdict.map(|verdict| match verdict {
        Verdict::Craft { saving } => VerdictRow {
            craft: true,
            saving: tag(saving, rate),
        },
        Verdict::Buy { saving } => VerdictRow {
            craft: false,
            saving: tag(saving, rate),
        },
    })
}

fn input_row(input: &CraftInput, rate: Option<f64>) -> InputRow {
    InputRow {
        name: input.name.clone(),
        quantity: count(input.quantity),
        total: input.unit_exalted.map(|u| tag(u * input.quantity, rate)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_drop_needless_decimals() {
        assert_eq!(count(8.0), "8");
        assert_eq!(count(32.0), "32");
        assert_eq!(count(2.5), "2.5");
    }
}
