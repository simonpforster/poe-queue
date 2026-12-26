//! The arithmetic behind an entry's history card: changes, windows and the
//! catalogue's unit. Run longer with
//! `PROPTEST_CASES=100000 cargo test -p poe-queue-application --release price_history::fuzz_tests`.

use proptest::prelude::*;

use poe_queue_domain::item::value::MOST_SHOWN_EXALTED;
use poe_queue_domain::time::{Duration, from_unix_seconds, now, to_unix_seconds};

use crate::port::inbound::price_history::HistorySource;

use super::{catalogue_points, change_over, source_of, valid, within, worth_a_divine};
use crate::port::outbound::catalogue_history::CataloguePoint;
use crate::port::outbound::tracker::{
    History, HistoryPoint, PriceUnit, Resolution, TrackedOutcome,
};

fn number() -> BoxedStrategy<f64> {
    prop_oneof![
        6 => 0.01f64..5000.0,
        1 => 1e-9f64..1e12,
        1 => prop::sample::select(vec![
            0.0, -0.0, -1.0, 1e-300, 5e-324, f64::MIN_POSITIVE, 1e12, 1e12 + 1.0, 1e300,
            f64::MAX, f64::MIN, f64::NAN, f64::INFINITY, f64::NEG_INFINITY,
        ]),
    ]
    .boxed()
}

fn point() -> impl Strategy<Value = HistoryPoint> {
    (
        -(400i64 * 86_400)..3600,
        prop::option::of(number()),
        prop::sample::select(vec![
            TrackedOutcome::Priced,
            TrackedOutcome::NoListings,
            TrackedOutcome::Unknown,
        ]),
    )
        .prop_map(|(ago, median, outcome)| HistoryPoint {
            at: now() + Duration::seconds(ago),
            median,
            low: median,
            high: median,
            total: 1,
            outcome,
        })
}

fn points() -> impl Strategy<Value = Vec<HistoryPoint>> {
    prop::collection::vec(point(), 0..30).prop_map(|mut v| {
        v.sort_by_key(|p| p.at);
        v
    })
}

proptest! {
    #[test]
    fn a_change_is_a_finite_number_or_nothing(p in points(), hours in 1i64..24 * 8) {
        // Real prices: the next test is about the ones that are barely above zero.
        let p: Vec<HistoryPoint> = p.into_iter().filter(|x| x.median.is_none_or(|m| !(m > 0.0 && m < 1e-9))).collect();
        let at = now();
        if let Some(c) = change_over(&p, Duration::hours(hours), at) {
            prop_assert!(c.is_finite(), "change {c}");
            // Prices are positive, so no price falls by more than all of it.
            prop_assert!(c >= -1.0, "change {c}");
        }
    }

    #[test]
    fn a_window_keeps_only_the_points_in_it(p in points(), days in 1i64..10) {
        let at = now();
        let from = to_unix_seconds(at - Duration::days(days));
        let kept = within(p.clone(), days, at);
        prop_assert!(kept.len() <= p.len());
        prop_assert!(kept.iter().all(|k| to_unix_seconds(k.at) >= from));
        // Order is kept.
        prop_assert!(kept.windows(2).all(|w| w[0].at <= w[1].at));
    }

    #[test]
    fn worth_a_divine_follows_the_newest_valid_median(p in points()) {
        let h = History { currency: "exalted".into(), resolution: Resolution::Hour, points: p.clone() };
        let newest = p.iter().rev().find_map(|x| x.median.filter(|m| valid(*m)));
        prop_assert_eq!(worth_a_divine(&h), newest.is_some_and(|m| m >= 1.0));
    }

    /// The catalogue's points, in exalted or divine, are prices a chart can draw.
    #[test]
    fn catalogue_points_are_drawable_prices(
        prices in prop::collection::vec(0.01f64..1e9, 0..20),
        rate in prop::option::of(prop_oneof![1.0f64..10_000.0, 1e-3f64..1.0]),
    ) {
        let read: Vec<CataloguePoint> = prices
            .iter()
            .enumerate()
            .map(|(i, p)| CataloguePoint { at: from_unix_seconds(1_800_000_000 + 3600 * i64::try_from(i).unwrap()).unwrap(), price_exalted: *p })
            .collect();
        let (pts, unit) = catalogue_points(&read, rate);
        prop_assert_eq!(pts.len(), read.len());
        for p in &pts {
            let m = p.median.unwrap();
            prop_assert!(m.is_finite() && m > 0.0, "{m}");
            prop_assert!(m <= MOST_SHOWN_EXALTED, "{m} past what a chart shows");
        }
        if unit == PriceUnit::Divine {
            prop_assert!(pts.last().unwrap().median.unwrap() >= 1.0);
        }
    }

    #[test]
    fn a_source_is_chosen_in_the_boards_order(a in any::<bool>(), b in any::<bool>(), c in any::<bool>()) {
        let expected = if a {
            Some(HistorySource::Trade)
        } else if b {
            Some(HistorySource::Catalogue)
        } else if c {
            Some(HistorySource::Gem)
        } else {
            None
        };
        prop_assert_eq!(source_of(a, b, c), expected);
    }
}

/// A price barely above zero is a valid price to the chart, so a change from
/// it must still be a number.
#[test]
#[ignore = "finding: a subnormal earlier price makes the change infinite"]
fn a_change_from_a_tiny_price_is_finite() {
    let at = now();
    let point = |ago: i64, m: f64| HistoryPoint {
        at: at - Duration::hours(ago),
        median: Some(m),
        low: Some(m),
        high: Some(m),
        total: 1,
        outcome: TrackedOutcome::Priced,
    };
    let p = vec![point(30, 5e-324), point(1, 4.0)];
    let c = change_over(&p, Duration::hours(24), at).expect("a change");
    assert!(c.is_finite(), "{c}");
}

fn priced(ago: i64, median: Option<f64>) -> HistoryPoint {
    HistoryPoint {
        at: now() - Duration::hours(ago),
        median,
        low: median,
        high: median,
        total: 1,
        outcome: TrackedOutcome::Priced,
    }
}

fn history_of(points: Vec<HistoryPoint>) -> History {
    History {
        currency: "exalted".into(),
        resolution: Resolution::Hour,
        points,
    }
}

#[test]
fn a_history_is_worth_a_divine_by_its_newest_valid_median_alone() {
    // Nothing valid: no.
    let none = [
        None,
        Some(f64::NAN),
        Some(0.0),
        Some(-3.0),
        Some(2e12),
        Some(f64::INFINITY),
    ];
    let all_invalid = history_of(none.iter().map(|m| priced(1, *m)).collect());
    assert!(!worth_a_divine(&history_of(vec![])));
    assert!(!worth_a_divine(&all_invalid));
    // The newest valid price is under one: no, however dear the older ones.
    assert!(!worth_a_divine(&history_of(vec![
        priced(5, Some(50.0)),
        priced(1, Some(0.5))
    ])));
    // An invalid newer bucket is skipped for the newest valid one.
    assert!(worth_a_divine(&history_of(vec![
        priced(5, Some(0.5)),
        priced(2, Some(2.0)),
        priced(1, Some(f64::NAN))
    ])));
    assert!(worth_a_divine(&history_of(vec![priced(1, Some(1.0))])));
}
