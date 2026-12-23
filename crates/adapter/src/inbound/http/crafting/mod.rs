//! View pieces every crafting page shares: price tags, input rows, the
//! verdict and problem text. Each process has a module with its own rows and
//! handler (ADR 0014).

pub mod gem;

use poe_queue_application::port::inbound::crafting::{CraftInput, CraftProblem, TradeProblem};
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
        TradeProblem::NotSearched => {
            "No price yet: the price service is still looking.".to_string()
        }
        TradeProblem::UnknownGem => {
            format!("The trade site has no gem called \u{201c}{target}\u{201d}.")
        }
        TradeProblem::NoListings => {
            "Nobody is selling one for instant buyout right now.".to_string()
        }
        TradeProblem::Dormant => "Price paused: nobody has looked at it lately.".to_string(),
        TradeProblem::Ended => "The league is over: no price.".to_string(),
        TradeProblem::NotTracked => {
            "Not tracked: the price service refused this search.".to_string()
        }
        TradeProblem::Unavailable => {
            "The price service didn't answer; try again later.".to_string()
        }
        TradeProblem::TooOld => "The newest price is too old to show.".to_string(),
        TradeProblem::OtherCurrency => "Priced in a currency this page can't show.".to_string(),
        TradeProblem::Expired => "The trade site no longer accepts this search.".to_string(),
        TradeProblem::NoRates => "No exchange rate for the listings' currencies yet.".to_string(),
        TradeProblem::NoTracker => "No price service set up: gems are not priced.".to_string(),
        TradeProblem::Unrecognised => {
            "The price service answered in a way this version can't read: no price.".to_string()
        }
        TradeProblem::NamesUnavailable => {
            "Gem names unavailable: the trade site's list of gems didn't load; try again later."
                .to_string()
        }
    }
}

fn craft_problem_text(problem: CraftProblem) -> String {
    match problem {
        CraftProblem::KindUnknown => {
            "Craft cost unknown: whether this is a skill or spirit gem isn't known until the price service serves item details.".to_string()
        }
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
