//! Whether crafting or buying is cheaper.

/// Whether crafting or buying is cheaper on average, and by how much (exalted).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Verdict {
    Craft {
        saving: f64,
    },
    /// Also when they cost the same: buying is less work.
    Buy {
        saving: f64,
    },
}

impl Verdict {
    #[must_use]
    pub fn compare(expected_craft_cost: f64, buy_price: f64) -> Self {
        if expected_craft_cost < buy_price {
            Verdict::Craft {
                saving: buy_price - expected_craft_cost,
            }
        } else {
            Verdict::Buy {
                saving: expected_craft_cost - buy_price,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_names_the_cheaper_side() {
        assert_eq!(
            Verdict::compare(2354.0, 3000.0),
            Verdict::Craft { saving: 646.0 }
        );
        assert_eq!(
            Verdict::compare(2000.0, 1500.0),
            Verdict::Buy { saving: 500.0 }
        );
        assert_eq!(Verdict::compare(10.0, 10.0), Verdict::Buy { saving: 0.0 });
    }
}
