//! Properties of the parsers that take untrusted text. Run longer with
//! `PROPTEST_CASES=1000000 cargo test -p poe-queue-domain --release --test fuzz_parsers`.

use poe_queue_domain::audit::value::AuditAction;
use poe_queue_domain::crafting::gem::{
    attempts_for_confidence, typical_buy_price, CorruptionRecipe, CraftInputPrices, GemTarget,
    Verdict,
};
use poe_queue_domain::group::value::{Role, Visibility};
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::item::entity::PoeItem;
use poe_queue_domain::item::icon::ItemIcon;
use poe_queue_domain::item::name::closest_item;
use poe_queue_domain::item::value::PriceCurrency;
use poe_queue_domain::league::League;
use poe_queue_domain::queue::value::{EntryDetails, QueueStatus};
use poe_queue_domain::trade::TradeSearchLink;
use proptest::prelude::*;

/// Text likely to upset a parser: case-folding oddities, combining marks,
/// controls, percent escapes, HTML.
fn nasty() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        any::<char>().prop_map(String::from),
        "[a-zA-Z0-9 ]{1,8}",
        prop::sample::select(vec![
            "İ", "ß", "ﬁ", "\u{301}", "\u{0}", "\u{202e}", "\u{200b}", "\u{a0}", "\n", "%", "%2F",
            "%00", "%+1", "%E2%82", "..", "/", "\\", "?", "#", "@", ":", "\"", "'", "<", ">", "&",
            "21/20", " 21/20", "orb", "Ring", "s", "’",
        ])
        .prop_map(String::from),
    ];
    prop::collection::vec(piece, 0..12).prop_map(|v| v.concat())
}

fn linkish() -> impl Strategy<Value = String> {
    (
        prop::sample::select(vec!["https://", "http://", "HTTPS://", "javascript:", ""]),
        prop_oneof![
            4 => Just("www.pathofexile.com".to_string()),
            1 => Just("pathofexile.com".to_string()),
            1 => nasty(),
        ],
        prop_oneof![5 => Just("/trade2/search/poe2/".to_string()), 1 => nasty()],
        prop_oneof![1 => Just("Standard".to_string()), 3 => nasty()],
        prop_oneof![1 => "[A-Za-z0-9_-]{1,20}", 1 => nasty()],
        prop::sample::select(vec!["", "/", "/live", "/live/", "?q=1", "#x", "/x"]),
    )
        .prop_map(|(s, h, p, l, id, t)| format!("{s}{h}{p}{l}/{id}{t}"))
}

fn iconish() -> impl Strategy<Value = String> {
    (
        prop::sample::select(vec!["https://", "HTTPS://", "http://", "//", "data:"]),
        prop_oneof![3 => Just("web.poecdn.com".to_string()), 1 => nasty()],
        nasty(),
    )
        .prop_map(|(s, h, p)| format!("{s}{h}/{p}"))
}

fn item(name: String, base: Option<String>) -> PoeItem {
    PoeItem::new(name.clone(), name, base, "x".into(), String::new(), false)
}

/// Escape as a URL path segment, the inverse of the parser's decoding.
fn encode(s: &str) -> String {
    s.bytes().map(|b| format!("%{b:02X}")).collect()
}

proptest! {
    #[test]
    fn trade_links_parse_only_trade_site_searches(url in linkish()) {
        if let Ok(link) = TradeSearchLink::parse(&url) {
            prop_assert!(!link.search_id().is_empty());
            prop_assert!(link.search_id().bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'));
            let host = url.trim().split("//").nth(1).unwrap().split('/').next().unwrap().to_lowercase();
            prop_assert!(host == "pathofexile.com" || host.ends_with(".pathofexile.com"));
            let again = format!(
                "https://www.pathofexile.com/trade2/search/poe2/{}/{}",
                encode(link.league().as_str()),
                link.search_id()
            );
            prop_assert_eq!(TradeSearchLink::parse(&again), Ok(link));
        }
    }

    #[test]
    fn icons_are_only_on_the_image_server(url in iconish()) {
        if let Some(icon) = ItemIcon::parse(&url) {
            let s = icon.as_str();
            prop_assert!(s.to_ascii_lowercase().starts_with("https://web.poecdn.com/"));
            prop_assert!(!s.contains(['"', '\'', '<', '>', '\\', ' ']));
            prop_assert!(ItemIcon::parse(s).is_some());
        }
    }

    #[test]
    fn leagues_and_gem_names_are_stable(s in nasty()) {
        if let Ok(l) = League::new(&s) {
            prop_assert_eq!(League::new(l.as_str()), Ok(l));
        }
        if let Ok(g) = GemTarget::new(&s) {
            prop_assert_eq!(GemTarget::new(g.name()), Ok(g.clone()));
            prop_assert_eq!(GemTarget::from_entry_name(&g.to_string()), Some(g));
        }
        let _ = GemTarget::from_entry_name(&s);
    }

    #[test]
    fn categories_and_name_matching_never_panic(
        entry in nasty(),
        items in prop::collection::vec((nasty(), prop::option::of(nasty())), 0..6),
        filter in nasty(),
    ) {
        let _ = ItemCategory::from_name(&entry);
        let _ = ItemCategory::from_trade_filter(&filter);
        for c in ["armour", "accessory", &filter] {
            let _ = ItemCategory::from_catalogue(c, &entry, items.first().and_then(|i| i.1.as_deref()));
        }
        let mut items: Vec<_> = items.into_iter().map(|(n, b)| item(n, b)).collect();
        let found = closest_item(&entry, &items).map(|i| i.name().to_string());
        items.reverse();
        let reversed = closest_item(&entry, &items).map(|i| i.name().to_string());
        prop_assert_eq!(found, reversed, "the match depends on catalogue order");
    }

    #[test]
    fn entry_details_are_bounded_and_idempotent(n in nasty(), l in linkish(), t in nasty()) {
        if let Ok(d) = EntryDetails::new(Some(&n), Some(&l), Some(&t)) {
            if let Some(link) = &d.trade_link {
                let lower = link.to_ascii_lowercase();
                prop_assert!(lower.starts_with("http://") || lower.starts_with("https://"));
            }
            let again = EntryDetails::new(
                d.custom_name.as_deref(), d.trade_link.as_deref(), d.notes.as_deref());
            prop_assert_eq!(again.unwrap(), d);
        }
    }

    #[test]
    fn stored_enums_round_trip(s in nasty()) {
        if let Ok(v) = s.parse::<Role>() { prop_assert_eq!(v.to_string(), s.clone()); }
        if let Ok(v) = s.parse::<Visibility>() { prop_assert_eq!(v.to_string(), s.clone()); }
        if let Ok(v) = s.parse::<QueueStatus>() { prop_assert_eq!(v.to_string(), s.clone()); }
        if let Ok(v) = s.parse::<PriceCurrency>() { prop_assert_eq!(v.to_string(), s.clone()); }
        if let Ok(v) = s.parse::<AuditAction>() { prop_assert_eq!(v.to_string(), s.clone()); }
    }

    #[test]
    fn buy_prices_lie_within_the_asking_prices(asking in prop::collection::vec(0.0001f64..1e12, 0..12)) {
        match typical_buy_price(&asking) {
            None => prop_assert!(asking.is_empty()),
            Some(p) => {
                let min = asking.iter().copied().fold(f64::INFINITY, f64::min);
                let max = asking.iter().copied().fold(0.0, f64::max);
                prop_assert!((min..=max).contains(&p));
            }
        }
    }

    #[test]
    fn craft_estimates_are_finite_and_ordered(p in prop::array::uniform5(0.0f64..1e12), buy in 0.0f64..1e12) {
        let e = CorruptionRecipe::LEVEL_21.estimate(&CraftInputPrices {
            base_gem: p[0], final_gem: p[1], gemcutters_prism: p[2],
            perfect_jewellers_orb: p[3], vaal_orb: p[4],
        });
        prop_assert!(e.expected_cost.is_finite() && e.unlucky_cost >= e.expected_cost);
        let saving = match Verdict::compare(e.expected_cost, buy) {
            Verdict::Craft { saving } | Verdict::Buy { saving } => saving,
        };
        prop_assert!(saving >= 0.0);
    }

    #[test]
    fn confidence_needs_the_fewest_attempts(chance in 0.001f64..1.0, confidence in 0.01f64..0.999) {
        let n = attempts_for_confidence(chance, confidence);
        let reached = |n: u32| 1.0 - (1.0 - chance).powi(n as i32);
        prop_assert!(reached(n) >= confidence - 1e-9);
        prop_assert!(n == 1 || reached(n - 1) < confidence + 1e-9);
    }
}

#[test]
#[ignore = "finding F17: the median of two huge prices overflows"]
fn buy_prices_are_finite() {
    let p = typical_buy_price(&[1.7e308, 1.7e308]).unwrap();
    assert!(p.is_finite(), "{p}");
}

#[test]
#[ignore = "finding F12: signed hex such as %+1 is decoded"]
fn percent_escapes_need_two_hex_digits() {
    let url = "https://www.pathofexile.com/trade2/search/poe2/x%+1/abc";
    assert!(TradeSearchLink::parse(url).is_err());
}

#[test]
#[ignore = "finding F9: dot segments escape the trade API path"]
fn dot_segments_are_not_leagues() {
    for l in ["..", ".", "%2E%2E"] {
        let url = format!("https://www.pathofexile.com/trade2/search/poe2/{l}/abc");
        assert!(TradeSearchLink::parse(&url).is_err(), "{url}");
    }
}
