//! Malformed and adversarial PoE2 Scout responses.

use proptest::prelude::*;
use serde_json::{json, Value};

use super::*;

fn scalar() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<String>().prop_map(Value::from),
        prop::sample::select(vec![
            "",
            " ",
            "NaN",
            "inf",
            "-1",
            "1e400",
            "310.5",
            "sep",
            "N/A",
            "https://web.poecdn.com//x.png",
            "javascript:alert(1)",
        ])
        .prop_map(Value::from),
        Just(json!([])),
        Just(json!({})),
    ]
}

fn item() -> impl Strategy<Value = Value> {
    prop::collection::hash_map(
        prop::sample::select(vec![
            "CategoryApiId",
            "Text",
            "Name",
            "Type",
            "ApiId",
            "CurrentPrice",
            "IconUrl",
        ]),
        scalar(),
        0..8,
    )
    .prop_map(|m| {
        let mut v = json!({"CategoryApiId": "currency", "Text": "Orb"});
        for (k, x) in m {
            v[k] = x;
        }
        v
    })
}

proptest! {
    #[test]
    fn items_never_panic_and_come_out_clean(v in item()) {
        let Ok(dto) = serde_json::from_str::<ItemDto>(&v.to_string()) else { return Ok(()) };
        if let Some(i) = dto.into_external() {
            prop_assert!(i.price_exalted.is_none_or(|p| p.is_finite() && p > 0.0));
            prop_assert!(i.icon_url.is_empty() || ItemIcon::parse(&i.icon_url).is_some());
        }
    }

    #[test]
    fn junk_bytes_never_panic(b in prop::collection::vec(any::<u8>(), 0..200)) {
        let _ = serde_json::from_slice::<Vec<ItemDto>>(&b);
        let _ = serde_json::from_slice::<Vec<LeagueDto>>(&b);
    }

    #[test]
    fn path_segments_never_gain_a_separator(s in any::<String>()) {
        let e = encode_path_segment(&s);
        prop_assert!(!e.contains(['/', '?', '#', ' ']) && e.is_ascii());
    }
}

#[test]
#[ignore = "finding F16: one malformed item discards the whole catalogue"]
fn one_malformed_item_does_not_lose_the_others() {
    for bad in [
        json!({"CategoryApiId": "currency", "Text": "Bad", "ApiId": "bad", "CurrentPrice": ""}),
        json!({"CategoryApiId": "currency", "Text": "Bad", "ApiId": "bad", "CurrentPrice": "N/A"}),
        json!({"CategoryApiId": null, "Text": "Bad", "ApiId": "bad"}),
        json!({"CategoryApiId": "currency", "Text": null, "ApiId": "bad"}),
    ] {
        let good = json!({"CategoryApiId": "currency", "Text": "Divine Orb", "ApiId": "divine", "CurrentPrice": 310.5});
        let body = json!([good, bad]).to_string();
        let items: Result<Vec<ItemDto>, _> = serde_json::from_str(&body);
        assert!(items.is_ok(), "{bad}: {}", items.err().unwrap());
    }
}
