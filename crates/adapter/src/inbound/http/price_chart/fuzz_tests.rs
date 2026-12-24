//! Stored numbers of any shape through the chart: it must draw something
//! well-formed, never panic and never emit a non-finite coordinate. Run longer
//! with `PROPTEST_CASES=100000 cargo test -p poe-queue-adapter --release fuzz_tests`.

use askama::Template;
use proptest::prelude::*;

use poe_queue_application::port::inbound::price_history::{EntryHistory, HistorySource};
use poe_queue_application::port::outbound::tracker::{HistoryPoint, PriceUnit, TrackedOutcome};
use poe_queue_domain::time::{Duration, from_unix_seconds, now};

use poe_queue_domain::item::value::MOST_SHOWN_EXALTED;

use super::{ChartFragment, ChartView, Size, amount, change};

/// What the pricing writes from real listings: above zero and finite, from
/// fractions of an exalted to far past anything sold.
fn stored() -> BoxedStrategy<f64> {
    prop_oneof![
        6 => 0.01f64..5000.0,
        1 => 1e-9f64..1e12,
        1 => Just(1e12),
        1 => Just(1e-9),
    ]
    .boxed()
}

/// What a damaged database or a garbage price could hold.
fn corrupt() -> BoxedStrategy<f64> {
    prop_oneof![
        3 => stored(),
        1 => prop::sample::select(vec![f64::MAX, 1e300, 1e-300, f64::MIN_POSITIVE, 5e-324]),
        1 => Just(0.0),
        1 => Just(-0.0),
        1 => Just(f64::NAN),
        1 => Just(f64::INFINITY),
        1 => Just(f64::NEG_INFINITY),
        1 => Just(f64::MIN),
        1 => -1000.0f64..0.0,
        1 => any::<f64>(),
    ]
    .boxed()
}

fn outcome() -> impl Strategy<Value = TrackedOutcome> {
    prop_oneof![
        4 => Just(TrackedOutcome::Priced),
        1 => Just(TrackedOutcome::NoListings),
        1 => Just(TrackedOutcome::Expired),
        1 => Just(TrackedOutcome::NoRates),
    ]
}

/// Seconds before now: mostly recent, sometimes the whole range a timestamp holds.
fn age() -> impl Strategy<Value = i64> {
    prop_oneof![
        6 => 0i64..(200 * 86_400),
        1 => Just(0),
        1 => -86_400i64..0,
        1 => 0i64..2_000_000_000,
        1 => -4_000_000_000i64..4_000_000_000,
    ]
}

fn point(ago: i64, outcome: TrackedOutcome, median: Option<f64>) -> HistoryPoint {
    let at = from_unix_seconds(now().unix_timestamp().saturating_sub(ago))
        .unwrap_or_else(|_| now() - Duration::days(1));
    HistoryPoint {
        at,
        median,
        low: median,
        high: median,
        total: 1,
        outcome,
    }
}

fn points(max: usize, number: BoxedStrategy<f64>) -> impl Strategy<Value = Vec<HistoryPoint>> {
    prop::collection::vec((age(), outcome(), prop::option::of(number)), 0..max).prop_map(|v| {
        let mut points: Vec<_> = v.into_iter().map(|(ago, o, m)| point(ago, o, m)).collect();
        points.sort_by_key(|p| p.at);
        points
    })
}

fn history(points: Vec<HistoryPoint>, c24: Option<f64>, c7: Option<f64>) -> EntryHistory {
    EntryHistory {
        has_history: !points.is_empty(),
        points,
        unit: PriceUnit::Base,
        note: None,
        change_24h: c24,
        change_7d: c7,
        source: HistorySource::Trade,
        chartable: true,
        entry_name: "x".into(),
    }
}

/// No number is printed with more digits than an amount up to 1e12 needs.
fn assert_no_huge_numbers(text: &str) {
    let digits = MOST_SHOWN_EXALTED.to_string().len() + 1;
    let longest = text
        .split(|c: char| !c.is_ascii_digit())
        .map(str::len)
        .max()
        .unwrap_or(0);
    assert!(longest <= digits, "a {longest}-digit number in {text}");
}

/// Every number in the markup's drawing attributes must be a finite decimal.
fn assert_drawn_numbers_finite(html: &str) {
    assert_no_huge_numbers(html);
    for attr in [" d=\"", " x=\"", " y=\"", " width=\"", " x1=\"", " x2=\""] {
        for (i, _) in html.match_indices(attr) {
            let rest = &html[i + attr.len()..];
            let value = &rest[..rest.find('"').unwrap()];
            assert!(
                !value.contains("NaN") && !value.contains("inf"),
                "non-finite coordinate {value:?} in {html}"
            );
        }
    }
}

fn size(detail: bool) -> Size {
    if detail { Size::Detail } else { Size::Card }
}

fn draw(pts: Vec<HistoryPoint>, c24: Option<f64>, c7: Option<f64>, detail: bool) -> ChartView {
    ChartView::build(&history(pts, c24, c7), size(detail), now())
}

fn render(view: ChartView) -> String {
    ChartFragment {
        c: view,
        url: Some("/u".into()),
    }
    .render()
    .unwrap()
}

proptest! {
    #[test]
    fn stored_prices_draw_a_finite_chart(
        pts in points(40, stored()),
        c24 in prop::option::of(-1.0f64..100.0),
        c7 in prop::option::of(-1.0f64..100.0),
        detail in any::<bool>(),
    ) {
        assert_drawn_numbers_finite(&render(draw(pts, c24, c7, detail)));
    }

    #[test]
    fn damaged_numbers_still_draw_a_finite_chart(
        pts in points(40, corrupt()),
        c24 in prop::option::of(corrupt()),
        c7 in prop::option::of(corrupt()),
        detail in any::<bool>(),
    ) {
        assert_drawn_numbers_finite(&render(draw(pts, c24, c7, detail)));
    }

}

/// Fewer cases by default for the slow tests; `PROPTEST_CASES` still wins.
fn few(cases: u32) -> ProptestConfig {
    if std::env::var("PROPTEST_CASES").is_ok() {
        ProptestConfig::default()
    } else {
        ProptestConfig::with_cases(cases)
    }
}

proptest! {
    #![proptest_config(few(16))]

    #[test]
    fn thousands_of_points_stay_within_the_drawing_budget(
        pts in points(3000, stored()),
        detail in any::<bool>(),
    ) {
        let view = draw(pts, None, None, detail);
        let vertices: usize = view.lines.iter().map(|l| l.matches(['M', 'L']).count()).sum();
        // One median per bucket and run: a run can add one bucket beyond the budget.
        let runs = view.lines.len() + view.dots.len();
        prop_assert!(vertices + view.dots.len() <= super::MAX_POINTS + runs, "{vertices} vertices in {runs} runs");
        for (x, y) in &view.dots {
            prop_assert!(x.is_finite() && y.is_finite());
        }
    }

}

proptest! {
    #[test]
    fn everything_drawn_stays_inside_the_picture(pts in points(60, stored()), detail in any::<bool>()) {
        let view = draw(pts, None, None, detail);
        let (w, h) = (f64::from(view.width), f64::from(view.height));
        let (across, down) = (-0.5..=w + 0.5, -0.5..=h + 0.5);
        for (x, y) in &view.dots {
            prop_assert!(across.contains(x), "dot x {x}");
            prop_assert!(down.contains(y), "dot y {y}");
        }
        for line in &view.lines {
            let numbers: Vec<f64> = line
                .split([' ', 'M', 'L'])
                .filter(|t| !t.is_empty())
                .map(|t| t.parse().map_err(|_| TestCaseError::fail(format!("{t:?} in {line}"))))
                .collect::<Result<_, _>>()?;
            prop_assert!(numbers.len() >= 4 && numbers.len().is_multiple_of(2), "{line}");
            for xy in numbers.chunks(2) {
                prop_assert!(across.contains(&xy[0]), "line x {} in {line}", xy[0]);
                prop_assert!(down.contains(&xy[1]), "line y {} in {line}", xy[1]);
            }
        }
        for (x, width) in &view.bands {
            prop_assert!(*width >= -0.5 && across.contains(x) && *x + *width <= w + 0.5, "band {x} + {width}");
        }
        for x in &view.ends {
            prop_assert!(across.contains(x), "end {x}");
        }
    }

    #[test]
    fn amounts_are_short_readable_numbers(v in stored(), c in -1.0f64..1e6) {
        let a = amount(v);
        // At most 13 digits (up to 1e12) and, below 100, two decimals.
        prop_assert!(!a.is_empty() && a.len() <= 13, "{a}");
        prop_assert!(a.bytes().all(|b| b.is_ascii_digit() || b == b'.'), "{a}");
        prop_assert!(a.split_once('.').is_none_or(|(_, d)| d.len() <= 2 && !d.ends_with('0')), "{a}");
        let c = change(Some(c)).unwrap();
        prop_assert!(!c.text.contains("NaN") && !c.text.contains("inf"), "{}", c.text);
    }

    #[test]
    fn captions_never_print_non_numbers(pts in points(20, stored())) {
        let view = draw(pts, None, None, false);
        prop_assert!(!view.caption.contains("NaN") && !view.caption.contains("inf"), "{}", view.caption);
    }

    #[test]
    fn damaged_numbers_never_print_as_text(v in corrupt(), c in corrupt()) {
        prop_assert!(!amount(v).contains("NaN") && !amount(v).contains("inf"), "{}", amount(v));
        let text = change(Some(c)).map_or_default(|c| c.text);
        prop_assert!(text.len() <= 24, "{text}");
        prop_assert!(amount(v).len() <= MOST_SHOWN_EXALTED.to_string().len() + 1, "{}", amount(v));
        prop_assert!(!text.contains("NaN") && !text.contains("inf"), "{text}");
    }
}

#[test]
fn a_single_point_and_equal_points_draw() {
    for n in [1usize, 2, 5] {
        let pts: Vec<_> = (0..n)
            .map(|i| {
                point(
                    i64::try_from(i).unwrap() * 60,
                    TrackedOutcome::Priced,
                    Some(7.0),
                )
            })
            .rev()
            .collect();
        let view = ChartView::build(&history(pts, None, None), Size::Card, now());
        let html = ChartFragment { c: view, url: None }.render().unwrap();
        assert_drawn_numbers_finite(&html);
    }
}
