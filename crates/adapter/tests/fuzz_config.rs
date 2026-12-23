//! Hostile environments through the config reader. Run longer with
//! `PROPTEST_CASES=100000 cargo test -p poe-queue-adapter --release --test fuzz_config`.

use std::collections::HashMap;
use std::time::Duration;

use poe_queue_adapter::config::{AppConfig, SETTINGS};
use proptest::prelude::*;

const LEGACY: &[&str] = &[
    "PRICE_REFRESH_MINUTES",
    "TRADE_MIN_INTERVAL_MS",
    "TRADE_PAGE_WAIT_SECS",
    "TRADE_CACHE_MINUTES",
    "DATABASE_URL",
    "K_SERVICE",
];
const YEAR: Duration = Duration::from_hours(24 * 365);

fn nasty() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        any::<char>().prop_map(String::from),
        "[a-zA-Z0-9 ]{1,6}",
        prop::sample::select(vec![
            "",
            " ",
            "\t",
            "\0",
            "+",
            "-",
            "0",
            "1",
            "00",
            "010",
            "ms",
            "s",
            "m",
            "h",
            "S",
            "M",
            "%",
            "99999999999999999999",
            "18446744073709551615",
            "4294967296",
            "1e3",
            "NaN",
            "http://",
            "https://",
            "://",
            "user:pw@",
            "@",
            "?q=1",
            "#f",
            "/",
            "//",
            "[::1]",
            "localhost",
            "example.test",
            ":80",
            ":99999",
            "sqlite:",
            "sqlite://",
            "?mode=rwc",
            "true",
            "no",
            "OFF",
        ])
        .prop_map(String::from),
    ];
    prop::collection::vec(piece, 0..6).prop_map(|v| v.concat())
}

fn duration_text() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => (any::<u64>(), prop::sample::select(vec!["ms", "s", "m", "h"]))
            .prop_map(|(n, u)| format!("{n}{u}")),
        3 => (0u64..100_000, prop::sample::select(vec!["ms", "s", "m", "h", "d", "", " s", "MS"]))
            .prop_map(|(n, u)| format!("{n}{u}")),
        2 => nasty(),
    ]
}

fn url_text() -> impl Strategy<Value = String> {
    prop_oneof![
        3 => (
            prop::sample::select(vec!["http", "https", "ftp", "javascript", "HTTPS"]),
            prop::sample::select(vec!["", "user@", "user:pw@", ":@"]),
            prop::sample::select(vec!["example.test", "127.0.0.1:8080", "[::1]:3", "", "ex ample", "e\txample.test"]),
            prop::sample::select(vec!["", "/", "//", "/a/", "?q=1", "#x", "/a?b#c", "/%2e%2e/"]),
        ).prop_map(|(s, u, h, p)| format!("{s}://{u}{h}{p}")),
        2 => nasty(),
    ]
}

fn environment() -> impl Strategy<Value = HashMap<String, String>> {
    let keys: Vec<String> = SETTINGS
        .iter()
        .map(|s| s.name.to_string())
        .chain(LEGACY.iter().map(|k| (*k).to_string()))
        .collect();
    prop::collection::hash_map(
        prop::sample::select(keys.clone()),
        prop_oneof![nasty(), duration_text(), url_text()],
        0..10,
    )
}

fn read(
    vars: &HashMap<String, String>,
) -> Result<AppConfig, poe_queue_adapter::config::ConfigError> {
    AppConfig::from_lookup(|k| vars.get(k).cloned())
}

proptest! {
    #[test]
    fn any_environment_is_accepted_whole_or_refused_by_name(vars in environment()) {
        match read(&vars) {
            Ok(c) => {
                prop_assert!(c.trade.queue_size >= 1 && c.trade.refresh_limit >= 1);
                prop_assert!((1..=100_000).contains(&c.limits.register_per_hour));
                prop_assert!(c.trade.rate_margin_percent <= 50);
                for d in [c.pricing.refresh_interval, c.trade.min_interval, c.trade.page_wait, c.trade.cache_ttl] {
                    prop_assert!(d <= YEAR);
                }
                for d in [c.pricing.refresh_interval, c.trade.page_wait, c.trade.cache_ttl] {
                    prop_assert!(!d.is_zero());
                }
                let urls = [Some(&c.pricing.poe2scout_url), Some(&c.trade.url), c.server.public_url.as_ref()];
                for u in urls.into_iter().flatten() {
                    let parsed = reqwest::Url::parse(u).unwrap();
                    prop_assert!(matches!(parsed.scheme(), "http" | "https"), "{u}");
                    prop_assert!(parsed.username().is_empty() && parsed.password().is_none());
                    prop_assert!(parsed.query().is_none() && parsed.fragment().is_none(), "{u}");
                    prop_assert!(!u.ends_with('/'), "{u}");
                }
            }
            Err(e) => {
                prop_assert!(!e.problems().is_empty());
                for p in e.problems() {
                    let named = SETTINGS.iter().map(|s| s.name).chain(LEGACY.iter().copied()).any(|n| p.contains(n));
                    prop_assert!(named, "problem names no setting: {p}");
                }
                // Credentials in an address are never echoed back.
                for key in ["PUBLIC_URL", "POE2SCOUT_URL", "TRADE_URL"] {
                    if let Some(v) = vars.get(key).filter(|v| v.contains("pw@")) {
                        for p in e.problems().iter().filter(|p| p.starts_with(key)) {
                            prop_assert!(!p.contains(v.trim()), "{key} echoed");
                        }
                    }
                }
            }
        }
    }

    /// What the start-up log prints can be fed back and gives the same settings.
    #[test]
    fn the_summary_reads_back_as_the_same_config(vars in environment()) {
        let Ok(c) = read(&vars) else { return Ok(()) };
        // The summary is space separated: values holding a space can't be split back.
        let league = c.pricing.league.as_ref().map_or_default(ToString::to_string);
        prop_assume!(![&c.server.host, &c.database.path, &league].iter().any(|v| v.contains(char::is_whitespace)));
        let summary = c.summary();
        let back: HashMap<String, String> = summary
            .split(' ')
            .filter_map(|pair| pair.split_once('='))
            .filter(|(_, v)| *v != "unset")
            // The log only says whether a contact is set, never what it is.
            .map(|(k, v)| (k.to_string(), if k == "TRADE_CONTACT" { "x".into() } else { v.to_string() }))
            .collect();
        let again = read(&back).map_err(|e| TestCaseError::fail(format!("{summary}: {e}")))?;
        prop_assert_eq!(again.summary(), summary);
    }

    #[test]
    fn the_trade_contact_is_never_logged(contact in "zq-[a-z0-9.@+_-]{3,30}") {
        let vars = HashMap::from([("TRADE_CONTACT".to_string(), contact.clone())]);
        let summary = read(&vars).unwrap().summary();
        prop_assert!(!summary.contains(&contact));
    }

    #[test]
    fn a_duration_is_the_number_times_its_unit(n in 0u64..10_000_000, unit in 0usize..4) {
        let (text, want) = match unit {
            0 => (format!("{n}ms"), Duration::from_millis(n)),
            1 => (format!("{n}s"), Duration::from_secs(n)),
            2 => (format!("{n}m"), Duration::from_mins(n)),
            _ => (format!("{n}h"), Duration::from_hours(n)),
        };
        let vars = HashMap::from([("TRADE_MIN_INTERVAL".to_string(), text)]);
        match read(&vars) {
            Ok(c) => prop_assert_eq!(c.trade.min_interval, want),
            Err(_) => prop_assert!(want > YEAR),
        }
    }

    #[test]
    fn a_deprecated_alias_agrees_with_its_new_name_or_conflicts(a in 0u64..100_000, b in 0u64..100_000) {
        let vars = HashMap::from([
            ("TRADE_MIN_INTERVAL".to_string(), format!("{a}ms")),
            ("TRADE_MIN_INTERVAL_MS".to_string(), b.to_string()),
        ]);
        match read(&vars) {
            Ok(c) => {
                prop_assert_eq!(a, b);
                prop_assert_eq!(c.trade.min_interval, Duration::from_millis(a));
            }
            Err(e) => {
                prop_assert_ne!(a, b);
                prop_assert!(e.to_string().contains("TRADE_MIN_INTERVAL_MS"), "{e}");
            }
        }
    }

    #[test]
    fn database_url_and_path_agree_or_conflict(
        a in "[a-z]{1,6}/[a-z]{1,6}\\.db",
        b in "[a-z]{1,6}/[a-z]{1,6}\\.db",
        query in prop::sample::select(vec!["", "?mode=rwc", "?x=1&y=2"]),
    ) {
        let vars = HashMap::from([
            ("DATABASE_PATH".to_string(), a.clone()),
            ("DATABASE_URL".to_string(), format!("sqlite://{b}{query}")),
        ]);
        match read(&vars) {
            Ok(c) => {
                prop_assert_eq!(&a, &b);
                prop_assert_eq!(c.database.path, a);
            }
            Err(e) => {
                prop_assert_ne!(&a, &b);
                prop_assert!(e.to_string().contains("DATABASE_PATH"), "{e}");
            }
        }
    }

    #[test]
    fn the_register_limit_is_a_number_from_one_to_the_cap(n in any::<u64>()) {
        let vars = HashMap::from([("REGISTER_LIMIT".to_string(), n.to_string())]);
        let ok = (1..=100_000).contains(&n);
        prop_assert_eq!(read(&vars).is_ok(), ok);
    }
}
