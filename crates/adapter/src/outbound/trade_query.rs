//! The trade site's queries, read and written locally; nothing is sent
//! anywhere. A queue entry's trade link (ADR 0012) holds its query in the
//! search id, gzipped and base64url-encoded: it is decoded to tell what kind
//! of item the link looks for. The gem search the tracker is given is built
//! here too.

use std::collections::HashMap;
use std::io::Read;

use base64::Engine;
use serde_json::json;

use poe_queue_application::port::outbound::trade::LinkCategories;
use poe_queue_domain::item::category::ItemCategory;
use poe_queue_domain::trade::TradeSearchLink;

/// A decoded search id larger than this is refused rather than inflated.
const MAX_QUERY_BYTES: u64 = 64 * 1024;

/// The query a search id holds: current ids are the query JSON, gzipped and
/// base64url-encoded (`H4sI…`). `None` for any other id, or one that doesn't
/// decode to a JSON object.
fn decode_search_id(id: &str) -> Option<serde_json::Value> {
    let gzipped = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(id.trim_end_matches('='))
        .ok()?;
    let mut json = Vec::new();
    flate2::read::GzDecoder::new(gzipped.as_slice())
        .take(MAX_QUERY_BYTES + 1)
        .read_to_end(&mut json)
        .ok()?;
    if json.len() as u64 > MAX_QUERY_BYTES {
        return None;
    }
    serde_json::from_slice::<serde_json::Value>(&json)
        .ok()
        .filter(serde_json::Value::is_object)
}

/// The kind of item a query looks for: its category filter, else its base
/// type. The site writes a type as text, or as an object for variants.
fn query_category(query: &serde_json::Value) -> Option<ItemCategory> {
    query
        .pointer("/filters/type_filters/filters/category/option")
        .and_then(|o| o.as_str())
        .and_then(ItemCategory::from_trade_filter)
        .or_else(|| {
            let base = &query["type"];
            let base = base.as_str().or_else(|| base["option"].as_str())?;
            ItemCategory::from_name(base)
        })
}
/// The query for instant buyout listings of the gem (not in-person trade),
/// corrupted, level 21+, 20%+ quality, five support sockets. The price
/// tracker adds the sorting.
#[must_use]
pub fn search_query(name: &str) -> serde_json::Value {
    json!({
        "status": { "option": "securable" },
        "type": name,
        "filters": {
            "misc_filters": { "filters": {
                "gem_level": { "min": 21 },
                "gem_sockets": { "min": 5 },
                "corrupted": { "option": "true" }
            }},
            "type_filters": { "filters": { "quality": { "min": 20 } } }
        }
    })
}

/// The id the site gave in December 2026 for
/// `{"query":{"status":{"option":"online"},"type":"Divine Orb"}}`.
#[cfg(test)]
const DIVINE_ORB_SEARCH: &str =
    "H4sIAAAAAAAAA6tWKi5JLCktVrKqVsovKMnMz1OyUsrPy8nMS1Wq1VEqqSxIBQq4ZJYBBRT8i5KUagEn-4_fMgAAAA";

/// Decoded search ids kept for `category`. Ids come from users, so the cache
/// is emptied when full rather than grown.
const MAX_CATEGORIES: usize = 2048;

/// What each search id looks for: boards ask on every render, and decoding an
/// id unzips it.
#[derive(Default)]
pub struct LocalLinkCategories {
    categories: std::sync::Mutex<HashMap<String, Option<ItemCategory>>>,
}

impl LocalLinkCategories {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

impl LinkCategories for LocalLinkCategories {
    fn category(&self, link: &TradeSearchLink) -> Option<ItemCategory> {
        let id = link.search_id();
        let mut cache = self.categories.lock().expect("category cache poisoned");
        if let Some(found) = cache.get(id) {
            return *found;
        }
        let category = decode_search_id(id).and_then(|q| query_category(&q));
        if cache.len() >= MAX_CATEGORIES {
            cache.clear();
        }
        cache.insert(id.to_string(), category);
        category
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_say_what_kind_of_item_they_look_for() {
        let by_filter = json!({ "filters": { "type_filters": { "filters": {
            "category": { "option": "armour.boots" }
        }}}});
        assert_eq!(query_category(&by_filter), Some(ItemCategory::Boots));
        let by_type = json!({ "type": "Sapphire Ring" });
        assert_eq!(query_category(&by_type), Some(ItemCategory::Ring));
        let variant = json!({ "type": { "option": "Heavy Belt", "discriminator": "x" } });
        assert_eq!(query_category(&variant), Some(ItemCategory::Belt));
        assert_eq!(query_category(&json!({ "stats": [] })), None);
        assert_eq!(query_category(&json!({ "type": 3, "filters": [] })), None);
    }

    #[test]
    fn search_ids_decode_to_their_query() {
        assert_eq!(
            decode_search_id(DIVINE_ORB_SEARCH),
            Some(json!({ "status": { "option": "online" }, "type": "Divine Orb" }))
        );
        for unreadable in ["Ab3LSL5Fq", "", "H4sI", "!!"] {
            assert_eq!(decode_search_id(unreadable), None, "{unreadable}");
        }
    }

    #[test]
    fn oversized_queries_are_refused() {
        use std::io::Write;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        let big = format!(
            "{{\"type\":\"{}\"}}",
            "a".repeat(usize::try_from(MAX_QUERY_BYTES).unwrap())
        );
        gz.write_all(big.as_bytes()).unwrap();
        let id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(gz.finish().unwrap());
        assert_eq!(decode_search_id(&id), None);
    }

    #[test]
    fn search_asks_for_corrupted_five_socket_21_20() {
        let q = search_query("Spark");
        assert_eq!(q["status"]["option"], "securable", "instant buyout only");
        assert_eq!(q["type"], "Spark");
        let misc = &q["filters"]["misc_filters"]["filters"];
        assert_eq!(misc["gem_level"]["min"], 21);
        assert_eq!(misc["gem_sockets"]["min"], 5);
        assert_eq!(misc["corrupted"]["option"], "true");
        assert_eq!(
            q["filters"]["type_filters"]["filters"]["quality"]["min"],
            20
        );
    }

    #[test]
    fn link_categories_are_decoded_once_and_the_cache_stays_small() {
        let client = LocalLinkCategories::new();
        let url =
            format!("https://www.pathofexile.com/trade2/search/poe2/Standard/{DIVINE_ORB_SEARCH}");
        let link = TradeSearchLink::parse(&url).unwrap();
        let first = client.category(&link);
        assert_eq!(client.category(&link), first);
        assert_eq!(client.categories.lock().unwrap().len(), 1);
        for n in 0..MAX_CATEGORIES + 10 {
            let url = format!("https://www.pathofexile.com/trade2/search/poe2/Standard/id{n}");
            client.category(&TradeSearchLink::parse(&url).unwrap());
        }
        assert!(client.categories.lock().unwrap().len() <= MAX_CATEGORIES);
    }
}

#[cfg(test)]
mod fuzz_tests;
