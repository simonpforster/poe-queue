//! `RePoE`'s gem file is third-party JSON. Run longer with
//! `PROPTEST_CASES=100000 cargo test -p poe-queue-adapter --release repoe::fuzz_tests`.

use proptest::prelude::*;
use serde_json::{Value, json};

use super::{GemList, parse_gems};

fn scalar() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<String>().prop_map(Value::from),
        prop::sample::select(vec!["released", "unreleased", "Released", " released", ""])
            .prop_map(Value::from),
    ]
}

/// A value of any shape, so the fields have the wrong type now and then.
fn any_json() -> impl Strategy<Value = Value> {
    scalar().prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::hash_map("[a-z_]{1,10}", inner, 0..4)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

fn gem() -> impl Strategy<Value = Value> {
    let name = prop_oneof![
        3 => "[A-Za-z' -]{1,20}".prop_map(Value::from),
        1 => any_json(),
        1 => Just(json!("   ")),
        1 => Just(json!("")),
    ];
    let state = prop_oneof![
        3 => Just(json!("released")),
        1 => Just(json!("unreleased")),
        1 => any_json(),
    ];
    prop_oneof![
        8 => (name, state).prop_map(|(n, s)| json!({"base_item": {"display_name": n, "release_state": s}})),
        1 => Just(json!({"base_item": null})),
        1 => Just(json!({})),
    ]
}

proptest! {
    #[test]
    fn junk_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..300)) {
        let _ = parse_gems(&bytes);
    }

    #[test]
    fn any_json_never_panics(v in any_json()) {
        let _ = parse_gems(v.to_string().as_bytes());
    }

    #[test]
    fn names_come_only_from_released_gems_and_are_not_blank(
        gems in prop::collection::hash_map("[A-Za-z]{1,12}", gem(), 0..12),
    ) {
        let body = Value::Object(gems.clone().into_iter().collect()).to_string();
        // A gem of the wrong shape fails the whole file, which the client then refuses.
        let Ok(names) = parse_gems(body.as_bytes()) else { return Ok(()) };
        for name in &names {
            prop_assert!(!name.trim().is_empty());
            let released = gems.values().any(|g| {
                g["base_item"]["display_name"] == name.as_str()
                    && g["base_item"]["release_state"] == "released"
            });
            prop_assert!(released, "{name:?} is not a released gem");
        }
    }

    #[test]
    fn the_list_finds_every_name_whatever_its_case(
        names in prop::collection::btree_set("[A-Za-z' -]{1,16}", 1..20),
    ) {
        let list = GemList::new("v".into(), names.clone());
        for name in &names {
            prop_assert!(list.by_lowercase.contains_key(&name.to_lowercase()));
        }
        prop_assert!(list.names().count() <= names.len());
    }
}

/// A gem in the wrong shape is skipped, not the whole list refused.
#[test]
fn one_gem_of_the_wrong_shape_does_not_take_the_others_with_it() {
    let body = json!({
        "a": {"base_item": {"display_name": "Spark", "release_state": "released"}},
        "b": {"base_item": {"display_name": 5, "release_state": "released"}},
    })
    .to_string();
    let names = parse_gems(body.as_bytes()).expect("the rest of the file is still good");
    assert!(names.contains("Spark"));
}

#[test]
fn a_file_of_only_wrong_shaped_gems_is_refused() {
    let body = json!({"a": {"base_item": {"display_name": 5}}}).to_string();
    assert!(parse_gems(body.as_bytes()).is_err());
}
