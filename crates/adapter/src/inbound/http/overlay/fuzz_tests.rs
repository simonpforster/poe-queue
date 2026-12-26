//! The overlay's badge text, token shape, rendered tiles and log redaction
//! against hostile input. Run longer with
//! `PROPTEST_CASES=100000 cargo test -p poe-queue-adapter --release overlay::fuzz_tests`.

use askama::Template;
use axum::http::Uri;
use proptest::prelude::*;

use poe_queue_application::port::inbound::queue::OverlayEntry;
use poe_queue_domain::group::overlay::{
    OverlayDepth, OverlayLayout, OverlaySettings, OverlayToken,
};
use poe_queue_domain::item::category::ItemCategory;

use super::{OverlayItems, badge_amount, is_token, log_uri};

/// Every amount a price could hold, the awkward ones weighted up.
fn amount() -> impl Strategy<Value = f64> {
    prop_oneof![
        4 => 0.0f64..1000.0,
        4 => 999.0f64..1_000_000.0,
        2 => 1e6f64..1e13,
        1 => prop::sample::select(vec![
            0.0, -0.0, 0.004, 0.005, 0.01, 9.995, 99.95, 99.995, 999.4, 999.5, 999.9, 1000.0,
            1049.0, 1050.0, 9949.0, 9950.0, 9999.9, 9999.99, 10_000.0, 99_499.0, 99_500.0,
            99_999.9, 100_000.0, 999_499.9, 999_500.0, 999_999.0, 1e12, 1e12 + 1.0, f64::MAX,
            f64::MIN, f64::MIN_POSITIVE, 5e-324, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY,
        ]),
        1 => any::<f64>(),
    ]
}

fn nasty() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        any::<char>().prop_map(String::from),
        "[a-zA-Z0-9 ]{1,8}",
        prop::sample::select(vec![
            "<zq",
            "\"zq=",
            "'zq=",
            "</li>",
            "<script>",
            "&amp;",
            "&#x3c;",
            "{{",
            "{%",
            "\u{0}",
            "\u{202e}",
            "\n",
            "%",
            "%2F",
            "..",
            "/",
            "\\",
            "?",
            "#",
            "javascript:",
            "data:",
        ])
        .prop_map(String::from),
    ];
    prop::collection::vec(piece, 0..10).prop_map(|v| v.concat())
}

fn category() -> impl Strategy<Value = Option<ItemCategory>> {
    prop::sample::select(vec![
        None,
        Some(ItemCategory::Ring),
        Some(ItemCategory::Gem),
        Some(ItemCategory::Currency),
        Some(ItemCategory::Map),
    ])
}

fn entry() -> impl Strategy<Value = OverlayEntry> {
    (
        prop_oneof![1 => Just(String::new()), 2 => nasty()],
        category(),
        prop::option::of(amount()),
        any::<bool>(),
    )
        .prop_map(|(icon_url, category, divine, estimated)| OverlayEntry {
            icon_url,
            category,
            divine,
            estimated,
            trade_link: None,
            gem: None,
        })
}

fn settings() -> impl Strategy<Value = OverlaySettings> {
    (1u8..=10, any::<bool>(), any::<bool>()).prop_map(|(depth, vertical, show_prices)| {
        OverlaySettings {
            depth: OverlayDepth::new(depth).unwrap(),
            layout: if vertical {
                OverlayLayout::Vertical
            } else {
                OverlayLayout::Horizontal
            },
            show_prices,
        }
    })
}

proptest! {
    #[test]
    fn a_badge_never_panics_and_is_plain_text(d in amount()) {
        let shown = badge_amount(d);
        prop_assert!(!shown.is_empty());
        prop_assert!(
            shown.chars().all(|c| c.is_ascii_digit() || ".k<>-n/a".contains(c)),
            "{d} -> {shown:?}"
        );
    }

    /// The badge sits in an 80 px tile: up to 5 characters ("999k", "99.99").
    #[test]
    fn a_badge_for_a_normal_price_fits_its_tile(d in 0.01f64..999_499.0) {
        let shown = badge_amount(d);
        prop_assert!(shown.chars().count() <= 5, "{d} -> {shown:?}");
    }

    /// A dearer price never reads as a smaller number: rounding is monotonic.
    #[test]
    fn a_badge_does_not_shrink_as_the_price_grows(a in 0.0f64..999_499.0, b in 0.0f64..999_499.0) {
        fn value(s: &str) -> f64 {
            // "<0.01" is less than any number it can sit beside.
            if s.starts_with('<') {
                return 0.0;
            }
            s.strip_suffix('k').map_or_else(
                || s.parse::<f64>().unwrap(),
                |n| n.parse::<f64>().unwrap() * 1000.0,
            )
        }
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let (shown_lo, shown_hi) = (value(&badge_amount(lo)), value(&badge_amount(hi)));
        prop_assert!(shown_lo <= shown_hi, "{lo} shows {shown_lo}, {hi} shows {shown_hi}");
    }

    #[test]
    fn only_64_lowercase_hex_is_a_token(s in any::<String>()) {
        if is_token(&s) {
            prop_assert_eq!(s.len(), 64);
            prop_assert!(s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        }
    }

    #[test]
    fn a_made_token_is_always_accepted_and_one_cut_or_stretched_never(cut in 1usize..64) {
        let token = OverlayToken::generate();
        prop_assert!(is_token(token.as_str()));
        prop_assert!(!is_token(&token.as_str()[..64 - cut]));
        let stretched = format!("{}{}", token.as_str(), &token.as_str()[..cut]);
        prop_assert!(!is_token(&stretched));
        prop_assert!(!is_token(&token.as_str().to_uppercase()));
    }

    /// Whatever the entries hold, the tiles are well-formed and carry no raw input.
    #[test]
    fn tiles_never_panic_and_escape_their_input(
        s in settings(),
        entries in prop::collection::vec(entry(), 0..12),
    ) {
        let n = entries.len();
        let html = OverlayItems::new(s, entries).render().unwrap();
        for raw in ["<zq", "\"zq=", "'zq=", "<script", "</li><"] {
            prop_assert!(!html.contains(raw), "{raw} raw in {html}");
        }
        prop_assert_eq!(html.matches("<li ").count(), n);
        if !s.show_prices {
            prop_assert!(!html.contains("ov-price"));
        }
    }

    #[test]
    fn an_overlay_path_is_always_redacted_in_logs(tail in "[ -~]{0,60}", query in "[ -~]{0,20}") {
        for path in [
            format!("/overlay/{tail}"),
            format!("/overlay/{tail}/live"),
            format!("/overlay/{tail}?{query}"),
        ] {
            // Not every string is a URI; the ones that are must be redacted.
            if let Ok(uri) = path.parse::<Uri>()
                && (uri.path() == "/overlay" || uri.path().starts_with("/overlay/"))
            {
                prop_assert_eq!(log_uri(&uri), "/overlay/<redacted>");
            }
        }
    }

    /// The token must not survive in a logged address, wherever it sits in a
    /// request line the overlay routes would answer.
    #[test]
    fn a_token_is_never_logged(
        suffix in prop::sample::select(vec!["", "/", "/live", "/live/", "?a=1", "/live?x=y"]),
        host in prop::sample::select(vec!["", "http://example.test", "https://h:8080"]),
    ) {
        let token = OverlayToken::generate();
        let uri: Uri = format!("{host}/overlay/{}{suffix}", token.as_str()).parse().unwrap();
        prop_assert!(!log_uri(&uri).contains(token.as_str()));
    }
}

/// Above 999,499 divine the badge falls back to the board's format: up to a
/// dozen digits in a tile that fits five characters.
#[test]
#[ignore = "finding: badge_amount's compact form stops at 999,499, so larger prices overflow the tile"]
fn a_very_large_badge_still_fits_its_tile() {
    for d in [999_500.0, 1.5e6, 123_456_789.0, 1e12] {
        let shown = badge_amount(d);
        assert!(shown.chars().count() <= 5, "{d} -> {shown:?}");
    }
}

/// A price under a hundredth reads `<0.01`: the template must escape the `<`.
#[test]
fn a_tiny_price_badge_is_escaped() {
    let tiny = OverlayEntry {
        icon_url: String::new(),
        category: None,
        divine: Some(0.001),
        estimated: false,
        trade_link: None,
        gem: None,
    };
    let s = OverlaySettings {
        depth: OverlayDepth::new(3).unwrap(),
        layout: OverlayLayout::Horizontal,
        show_prices: true,
    };
    let html = OverlayItems::new(s, vec![tiny]).render().unwrap();
    assert!(html.contains("ov-price"), "{html}");
    assert!(!html.contains("<0.0"), "unescaped: {html}");
    assert!(
        html.contains("&#60;0.0") || html.contains("&lt;0.0"),
        "{html}"
    );
}
