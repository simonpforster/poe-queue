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

/// A value of the right shape for `key`, to exercise the accepted branch.
fn valid(key: &str) -> BoxedStrategy<String> {
    let unit = prop::sample::select(vec!["ms", "s", "m", "h"]);
    let duration = (1u64..1000, unit)
        .prop_map(|(n, u)| format!("{n}{u}"))
        .boxed();
    let url = (
        prop::sample::select(vec!["http", "https"]),
        prop::sample::select(vec![
            "example.test",
            "127.0.0.1:8080",
            "[::1]:3",
            "a.b.test/x/y",
        ]),
    )
        .prop_map(|(s, h)| format!("{s}://{h}"))
        .boxed();
    match key {
        "DATABASE_PATH" => "[a-z]{1,6}(/[a-z]{1,6}){0,2}\\.db".boxed(),
        "HOST" => prop::sample::select(vec!["127.0.0.1", "0.0.0.0", "::", "localhost"])
            .prop_map(String::from)
            .boxed(),
        "PORT" => (0u16..=65535).prop_map(|n| n.to_string()).boxed(),
        "COOKIE_SECURE" => prop::sample::select(vec!["true", "false", "yes", "No", "1", "OFF"])
            .prop_map(String::from)
            .boxed(),
        "TRUSTED_PROXY_HOPS" => (0u8..6).prop_map(|n| n.to_string()).boxed(),
        "REGISTER_LIMIT" => (1usize..=100_000).prop_map(|n| n.to_string()).boxed(),
        "PUBLIC_URL" | "POE2SCOUT_URL" | "TRADE_URL" | "TRACKER_URL" => url,
        "TRACKER_TOKEN" => "[A-Za-z0-9_-]{8,40}".boxed(),
        "TRACKER_CLIENT_KEY_SECRET" => "[A-Za-z0-9]{16,40}".boxed(),
        "POE_LEAGUE" => "[A-Za-z][A-Za-z0-9]{0,20}".boxed(),
        "TRADE_CONTACT" => "[a-z]{1,8}@[a-z]{1,8}\\.test".boxed(),
        "TRADE_RATE_MARGIN" => (0u8..=50, prop::sample::select(vec!["", "%"]))
            .prop_map(|(n, p)| format!("{n}{p}"))
            .boxed(),
        "TRADE_QUEUE_SIZE" | "TRADE_REFRESH_LIMIT" => {
            (1usize..5000).prop_map(|n| n.to_string()).boxed()
        }
        "K_SERVICE" => Just("svc".to_string()).boxed(),
        _ => duration,
    }
}

/// Every value well formed: the whole environment must be accepted.
fn valid_environment() -> impl Strategy<Value = HashMap<String, String>> {
    // Every current setting, so a new one can't silently drop out; the old
    // spellings are left out as they would conflict with the new ones.
    let entries: Vec<_> = SETTINGS
        .iter()
        .map(|s| s.name)
        .chain(["K_SERVICE"])
        .map(|k| prop::option::of(valid(k)).prop_map(move |v| v.map(|v| (k.to_string(), v))))
        .collect();
    entries.prop_map(|v| v.into_iter().flatten().collect())
}

/// Mostly well formed values with a few hostile ones among them, so that
/// both the accepted and the refused branches get exercised.
fn environment() -> impl Strategy<Value = HashMap<String, String>> {
    let keys: Vec<String> = SETTINGS
        .iter()
        .map(|s| s.name.to_string())
        .chain(LEGACY.iter().map(|k| (*k).to_string()))
        .collect();
    let value = |key: String| {
        prop_oneof![
            6 => valid(&key),
            1 => nasty(),
            1 => duration_text(),
            1 => url_text(),
        ]
    };
    prop::collection::vec(prop::sample::select(keys), 0..10)
        .prop_flat_map(move |keys| {
            keys.into_iter()
                .map(|k| value(k.clone()).prop_map(move |v| (k.clone(), v)))
                .collect::<Vec<_>>()
        })
        .prop_map(|pairs| pairs.into_iter().collect())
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
                for d in [c.pricing.refresh_interval, c.trade.min_interval, c.trade.page_wait, c.trade.cache_ttl, c.tracker.sync_interval] {
                    prop_assert!(d <= YEAR);
                }
                for d in [c.pricing.refresh_interval, c.trade.page_wait, c.trade.cache_ttl, c.tracker.sync_interval] {
                    prop_assert!(!d.is_zero());
                }
                let urls = [
                    Some(&c.pricing.poe2scout_url),
                    Some(&c.trade.url),
                    c.server.public_url.as_ref(),
                    c.tracker.url.as_ref(),
                ];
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
                // A rejected secret is never echoed back.
                for key in ["TRACKER_TOKEN", "TRACKER_CLIENT_KEY_SECRET"] {
                    if let Some(v) = vars.get(key) {
                        // A rejection that echoes the value ends in `got "<value>"`;
                        // the fixed text can hold a short value by chance.
                        let echo = format!("got {:?}", v.trim());
                        for p in e.problems().iter().filter(|p| p.starts_with(key)) {
                            prop_assert!(!p.contains(&echo), "{key} echoed");
                        }
                    }
                }
                // Credentials in an address are never echoed back.
                for key in ["PUBLIC_URL", "POE2SCOUT_URL", "TRADE_URL", "TRACKER_URL"] {
                    if let Some(v) = vars.get(key).filter(|v| v.contains("pw@")) {
                        for p in e.problems().iter().filter(|p| p.starts_with(key)) {
                            prop_assert!(!p.contains(v.trim()), "{key} echoed");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_well_formed_environment_is_always_accepted(vars in valid_environment()) {
        let c = read(&vars).map_err(|e| TestCaseError::fail(e.to_string()))?;
        if let Some(port) = vars.get("PORT") {
            prop_assert_eq!(c.server.port.to_string(), port.clone());
        }
        if let Some(n) = vars.get("REGISTER_LIMIT") {
            prop_assert_eq!(c.limits.register_per_hour.to_string(), n.clone());
        }
        if let Some(n) = vars.get("TRADE_QUEUE_SIZE") {
            prop_assert_eq!(c.trade.queue_size.to_string(), n.clone());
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
            // The log only says whether a contact or a secret is set, never what it is.
            .map(|(k, v)| {
                let v = match k {
                    "TRADE_CONTACT" | "TRACKER_TOKEN" => "x",
                    "TRACKER_CLIENT_KEY_SECRET" => "0123456789abcdef",
                    _ => v,
                };
                (k.to_string(), v.to_string())
            })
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
    fn the_tracker_secrets_are_never_logged(
        token in "zq[A-Za-z0-9_-]{8,30}",
        secret in "zq[A-Za-z0-9]{16,30}",
    ) {
        let vars = HashMap::from([
            ("TRACKER_TOKEN".to_string(), token.clone()),
            ("TRACKER_CLIENT_KEY_SECRET".to_string(), secret.clone()),
        ]);
        let c = read(&vars).unwrap();
        let shown = format!("{} {c:?}", c.summary());
        prop_assert!(!shown.contains(&token) && !shown.contains(&secret));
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
    fn a_deprecated_alias_agrees_with_its_new_name_or_conflicts(
        a in 0u64..100_000,
        change in prop_oneof![Just(0u64), 1u64..100_000],
    ) {
        // The alias often says the same thing, sometimes something else.
        let b = (a + change) % 100_000;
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
        other in "[a-z]{1,6}/[a-z]{1,6}\\.db",
        same in any::<bool>(),
        query in prop::sample::select(vec!["", "?mode=rwc", "?x=1&y=2"]),
    ) {
        let b = if same { a.clone() } else { format!("{a}{other}") };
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
    fn the_register_limit_is_a_number_from_one_to_the_cap(
        n in prop_oneof![
            prop::sample::select(vec![0u64, 1, 2, 99_999, 100_000, 100_001, u64::MAX]),
            any::<u64>(),
            0u64..100_100,
        ],
    ) {
        let vars = HashMap::from([("REGISTER_LIMIT".to_string(), n.to_string())]);
        let ok = (1..=100_000).contains(&n);
        prop_assert_eq!(read(&vars).is_ok(), ok);
    }
}
