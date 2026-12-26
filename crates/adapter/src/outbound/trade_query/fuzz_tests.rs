//! Trade search ids come from users' links: arbitrary text that is decoded,
//! inflated and parsed. Run longer with
//! `PROPTEST_CASES=100000 cargo test -p poe-queue-adapter --release trade_query::fuzz_tests`.

use std::io::Write;
use std::time::{Duration, Instant};

use base64::Engine;
use proptest::prelude::*;
use serde_json::{Value, json};

use super::{MAX_QUERY_BYTES, decode_search_id, query_category, search_query};

fn encode(bytes: &[u8]) -> String {
    let mut gz = flate2::write::GzEncoder::new(vec![], flate2::Compression::default());
    gz.write_all(bytes).unwrap();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(gz.finish().unwrap())
}

fn any_json() -> impl Strategy<Value = Value> {
    let scalar = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<String>().prop_map(Value::from),
        prop::sample::select(vec![
            "armour.boots",
            "weapon",
            "Sapphire Ring",
            "",
            "accessory.ring"
        ])
        .prop_map(Value::from),
    ];
    scalar.prop_recursive(4, 40, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::hash_map("[a-z_]{1,12}", inner, 0..5)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

proptest! {
    #[test]
    fn any_text_as_a_search_id_never_panics(id in any::<String>()) {
        let _ = decode_search_id(&id);
    }

    #[test]
    fn base64_of_junk_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..200)) {
        let _ = decode_search_id(&base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&bytes));
        let _ = decode_search_id(&encode(&bytes));
    }

    #[test]
    fn a_query_survives_the_round_trip_and_only_objects_decode(v in any_json()) {
        let decoded = decode_search_id(&encode(v.to_string().as_bytes()));
        prop_assert_eq!(decoded.is_some(), v.is_object());
        if let Some(decoded) = decoded {
            prop_assert_eq!(decoded, v);
        }
    }

    #[test]
    fn a_query_of_any_shape_gets_a_category_or_none(v in any_json()) {
        let _ = query_category(&v);
    }

    /// The gem name goes into the query as text, whatever it holds.
    #[test]
    fn a_gem_query_holds_the_name_as_one_string(name in any::<String>()) {
        let query = search_query(&name);
        prop_assert_eq!(&query["type"], &json!(name));
        let again: Value = serde_json::from_str(&query.to_string()).unwrap();
        prop_assert_eq!(again, query);
    }
}

/// A gzip bomb is refused in the time it takes to read its cap, not inflated.
#[test]
fn a_gzip_bomb_is_refused_quickly() {
    let bomb = encode(&vec![b' '; 200 * 1024 * 1024]);
    let started = Instant::now();
    assert!(decode_search_id(&bomb).is_none());
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    // Valid JSON just over the cap is refused too, just under it is read.
    let pad = |n: u64| {
        format!(
            "{{\"a\":\"{}\"}}",
            "x".repeat(usize::try_from(n).unwrap() - 8)
        )
    };
    assert!(decode_search_id(&encode(pad(MAX_QUERY_BYTES + 1).as_bytes())).is_none());
    assert!(decode_search_id(&encode(pad(MAX_QUERY_BYTES).as_bytes())).is_some());
}

/// The nesting a parser would need a deep stack for is refused, not a crash.
#[test]
fn deeply_nested_json_does_not_overflow_the_stack() {
    let deep = format!("{}{}", "[".repeat(50_000), "]".repeat(50_000));
    let _ = decode_search_id(&encode(deep.as_bytes()));
    let deep_obj = format!("{}1{}", "{\"a\":".repeat(50_000), "}".repeat(50_000));
    let _ = decode_search_id(&encode(deep_obj.as_bytes()));
}
