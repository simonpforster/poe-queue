//! Reading and writing the trade site's queries: a search id holds its query,
//! gzipped and base64url-encoded.

use std::io::Read;

use base64::Engine;
use serde_json::json;

use poe_queue_domain::item::category::ItemCategory;

/// A decoded search id larger than this is refused rather than inflated.
pub(super) const MAX_QUERY_BYTES: u64 = 64 * 1024;

/// The query a search id holds: current ids are the query JSON, gzipped and
/// base64url-encoded (`H4sI…`). `None` for any other id, or one that doesn't
/// decode to a JSON object.
pub(super) fn decode_search_id(id: &str) -> Option<serde_json::Value> {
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
pub(super) fn query_category(query: &serde_json::Value) -> Option<ItemCategory> {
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
/// A saved query, limited to instant buyout listings (`securable`; `online`
/// would include in-person trades) whatever status it was saved with, and
/// sorted cheapest first.
pub(super) fn instant_buyout_query(mut query: serde_json::Value) -> serde_json::Value {
    query["status"] = json!({ "option": "securable" });
    json!({ "query": query, "sort": { "price": "asc" } })
}
/// Instant buyout listings of the gem (not in-person trade), corrupted, level 21+, 20%+ quality, five
/// support sockets, cheapest first.
pub(super) fn search_query(name: &str) -> serde_json::Value {
    json!({
        "query": {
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
        },
        "sort": { "price": "asc" }
    })
}

/// The id the site gave in December 2026 for
/// `{"query":{"status":{"option":"online"},"type":"Divine Orb"}}`.
#[cfg(test)]
pub(super) const DIVINE_ORB_SEARCH: &str =
    "H4sIAAAAAAAAA6tWKi5JLCktVrKqVsovKMnMz1OyUsrPy8nMS1Wq1VEqqSxIBQq4ZJYBBRT8i5KUagEn-4_fMgAAAA";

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
    fn linked_searches_are_instant_buyout_cheapest_first() {
        let q = instant_buyout_query(json!({
            "status": { "option": "any" },
            "type": "Sapphire Ring",
            "filters": { "trade_filters": { "filters": { "price": { "max": 5 } } } }
        }));
        assert_eq!(q["query"]["status"]["option"], "securable");
        assert_eq!(q["query"]["type"], "Sapphire Ring");
        assert_eq!(
            q["query"]["filters"]["trade_filters"]["filters"]["price"]["max"], 5,
            "the saved filters are kept"
        );
        assert_eq!(q["sort"]["price"], "asc");
        let no_status = instant_buyout_query(json!({ "type": "Ruby" }));
        assert_eq!(no_status["query"]["status"]["option"], "securable");
    }

    #[test]
    fn search_asks_for_corrupted_five_socket_21_20() {
        let q = search_query("Spark");
        assert_eq!(
            q["query"]["status"]["option"], "securable",
            "instant buyout only"
        );
        assert_eq!(q["query"]["type"], "Spark");
        let misc = &q["query"]["filters"]["misc_filters"]["filters"];
        assert_eq!(misc["gem_level"]["min"], 21);
        assert_eq!(misc["gem_sockets"]["min"], 5);
        assert_eq!(misc["corrupted"]["option"], "true");
        assert_eq!(
            q["query"]["filters"]["type_filters"]["filters"]["quality"]["min"],
            20
        );
    }
}
