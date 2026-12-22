//! Hostile search ids, trade site responses and rate-limit headers.

use std::io::Write;

use base64::Engine;
use proptest::prelude::*;
use reqwest::header::HeaderMap;
use serde_json::{Value, json};

use poe_queue_domain::item::icon::ItemIcon;

use super::limits::retry_after;
use super::*;

fn gzip_id(bytes: &[u8]) -> String {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    gz.write_all(bytes).unwrap();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(gz.finish().unwrap())
}

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<f64>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        ".{0,12}".prop_map(Value::from),
        prop::sample::select(vec!["accessory.ring", "Unique", "Reservation", ".", ""])
            .prop_map(Value::from),
    ];
    let key = prop_oneof![
        prop::sample::select(vec![
            "filters",
            "type_filters",
            "category",
            "option",
            "type",
            "status",
            "result",
            "listing",
            "item",
            "price",
            "amount",
            "currency",
            "properties",
            "name",
            "icon",
            "rarity",
            "id",
            "total",
        ])
        .prop_map(String::from),
        ".{0,4}",
    ];
    leaf.prop_recursive(5, 40, 6, move |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::hash_map(key.clone(), inner, 0..6)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

/// A fetch response with some fields replaced by arbitrary JSON.
fn fetch_response() -> impl Strategy<Value = Value> {
    prop::collection::vec((0usize..8, json_value()), 0..3).prop_map(|swaps| {
        let mut v = json!({"result": [{
            "listing": {"price": {"amount": 1.5, "currency": "divine"}},
            "item": {"name": "Headhunter", "rarity": "Unique", "icon": "https://web.poecdn.com/x.png",
                     "properties": [{"name": "Reservation"}]}
        }]});
        for (at, x) in swaps {
            let path = [
                "/result", "/result/0", "/result/0/listing", "/result/0/listing/price",
                "/result/0/listing/price/amount", "/result/0/item", "/result/0/item/name",
                "/result/0/item/properties",
            ][at];
            if let Some(slot) = v.pointer_mut(path) {
                *slot = x;
            }
        }
        v
    })
}

proptest! {
    #[test]
    fn search_ids_decode_to_objects_or_nothing(id in "(H4sI)?[A-Za-z0-9_=-]{0,480}") {
        if let Some(q) = decode_search_id(&id) {
            prop_assert!(q.is_object());
        }
    }

    #[test]
    fn corrupted_gzip_is_refused_quietly(q in json_value(), at in any::<prop::sample::Index>(), b in any::<u8>()) {
        let mut raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(gzip_id(q.to_string().as_bytes()))
            .unwrap();
        let i = at.index(raw.len());
        raw[i] = b;
        let id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
        let _ = decode_search_id(&id).map(|q| (query_category(&q), instant_buyout_query(q)));
    }

    #[test]
    fn any_query_becomes_an_instant_buyout_search(q in json_value()) {
        let decoded = decode_search_id(&gzip_id(q.to_string().as_bytes()));
        prop_assert_eq!(decoded.is_some(), q.is_object());
        if let Some(d) = decoded {
            let _ = query_category(&d);
            let search = instant_buyout_query(d);
            prop_assert_eq!(&search["query"]["status"]["option"], "securable");
        }
    }

    #[test]
    fn responses_never_panic(found in json_value(), fetched in fetch_response()) {
        let _ = serde_json::from_value::<SearchResult>(found.clone());
        let _ = serde_json::from_value::<ItemData>(found).map(ItemData::gem_names);
        if let Ok(f) = serde_json::from_value::<FetchResult>(fetched) {
            let l = f.into_listings();
            prop_assert!(l.icon.is_none_or(|i| ItemIcon::parse(i.as_str()).is_some()));
        }
    }

    #[test]
    fn rate_limit_headers_never_panic(rules in "[ -~]{0,20}", limits in "[0-9:, x-]{0,40}", state in "[0-9:, x-]{0,40}") {
        let mut h = HeaderMap::new();
        for (k, v) in [
            ("x-rate-limit-rules", format!("Ip,{rules}")),
            ("x-rate-limit-ip", limits.clone()),
            ("x-rate-limit-ip-state", state),
            ("retry-after", limits),
        ] {
            h.insert(k, v.parse().unwrap());
        }
        let now = Instant::now();
        let mut limiter = RateLimiter::new(10);
        let _ = (limiter.observe(Endpoint::Search, now, now, false, &h), retry_after(&h));
        let _ = limiter.delay(Endpoint::Search, now);
    }

    #[test]
        fn waits_can_be_added_to_now(secs in any::<u64>()) {
        let mut h = HeaderMap::new();
        h.insert("retry-after", secs.to_string().parse().unwrap());
        let wait = retry_after(&h).unwrap();
        prop_assert!(Instant::now().checked_add(wait).is_some(), "{secs}s");
    }
}

#[test]
fn decompression_bombs_are_refused() {
    for size in [64 * 1024 + 1, 1 << 20, 64 << 20] {
        let mut json = b"{\"a\":\"".to_vec();
        json.resize(size, b'x');
        json.extend(b"\"}");
        assert!(decode_search_id(&gzip_id(&json)).is_none());
    }
    let deep = format!("{{\"a\":{}{}}}", "[".repeat(5000), "]".repeat(5000));
    assert!(decode_search_id(&gzip_id(deep.as_bytes())).is_none());
}

#[test]
fn one_malformed_listing_does_not_lose_the_others() {
    let good = json!({"listing": {"price": {"amount": 1, "currency": "divine"}}, "item": {}});
    for bad in [
        json!({"listing": {"price": {"amount": 1, "currency": null}}, "item": {}}),
        json!({"listing": {}, "item": {"properties": null}}),
        json!({"listing": {}, "item": {"name": null}}),
        json!({"listing": {}}),
    ] {
        let body = json!({"result": [good, bad]});
        let r = serde_json::from_value::<FetchResult>(body);
        assert!(r.is_ok(), "{bad}: {}", r.err().unwrap());
    }
}
