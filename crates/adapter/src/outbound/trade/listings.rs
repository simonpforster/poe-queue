//! The trade site's responses, as far as listings need them.

use std::collections::HashMap;

use serde::Deserialize;

use poe_queue_application::port::outbound::trade::TradeListing;
use poe_queue_domain::crafting::gem::GemKind;
use poe_queue_domain::item::icon::ItemIcon;

#[derive(Deserialize)]
pub(super) struct ItemData {
    pub(super) result: Vec<ItemDataCategory>,
}

#[derive(Deserialize)]
pub(super) struct ItemDataCategory {
    pub(super) id: String,
    pub(super) entries: Vec<ItemEntry>,
}

#[derive(Deserialize)]
pub(super) struct ItemEntry {
    #[serde(rename = "type")]
    pub(super) item_type: String,
}

impl ItemData {
    pub(super) fn gem_names(self) -> HashMap<String, String> {
        self.result
            .into_iter()
            .filter(|c| c.id == "gem")
            .flat_map(|c| c.entries)
            .map(|e| (e.item_type.to_lowercase(), e.item_type))
            .collect()
    }
}

#[derive(Deserialize)]
pub(super) struct SearchResult {
    pub(super) id: String,
    #[serde(default)]
    pub(super) total: u32,
    #[serde(default)]
    pub(super) result: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct FetchResult {
    /// `null` for listings removed since the search. Each is parsed on its
    /// own, so a malformed one doesn't lose the rest.
    pub(super) result: Vec<Option<serde_json::Value>>,
}

#[derive(Deserialize)]
pub(super) struct Fetched {
    pub(super) listing: Listing,
    pub(super) item: Item,
}

#[derive(Deserialize)]
pub(super) struct Listing {
    pub(super) price: Option<ListingPrice>,
}

#[derive(Deserialize)]
pub(super) struct ListingPrice {
    pub(super) amount: f64,
    pub(super) currency: String,
}

#[derive(Deserialize)]
pub(super) struct Item {
    #[serde(default)]
    pub(super) properties: Vec<Property>,
    /// The item's image on the game's image server.
    pub(super) icon: Option<String>,
    /// Uniques' and rares' own name; empty for other items.
    #[serde(default)]
    pub(super) name: String,
    /// `Normal`, `Magic`, `Rare`, `Unique` and so on.
    pub(super) rarity: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Property {
    pub(super) name: String,
}

/// What the fetched listings tell us, out of the site's API shape.
#[derive(Default)]
pub(super) struct FetchedListings {
    pub(super) kind: Option<GemKind>,
    pub(super) listings: Vec<TradeListing>,
    /// From the cheapest listing with an image on the game's image server.
    pub(super) icon: Option<ItemIcon>,
    /// The cheapest listing's name, when it is a unique.
    pub(super) unique_name: Option<String>,
}

impl FetchResult {
    /// Listings come cheapest first. Spirit gems show a `Reservation`
    /// property (`30 [Spirit]`); skill gems don't.
    pub(super) fn into_listings(self) -> FetchedListings {
        let mut out = FetchedListings::default();
        let returned: Vec<_> = self.result.into_iter().flatten().collect();
        let count = returned.len();
        let parsed: Vec<Fetched> = returned
            .into_iter()
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect();
        if parsed.len() < count {
            tracing::warn!(
                skipped = count - parsed.len(),
                of = count,
                "skipped malformed trade listings"
            );
        }
        for (i, f) in parsed.into_iter().enumerate() {
            let spirit = f.item.properties.iter().any(|p| p.name == "Reservation");
            out.kind = Some(if spirit {
                GemKind::Spirit
            } else {
                GemKind::Skill
            });
            if out.icon.is_none() {
                out.icon = f.item.icon.as_deref().and_then(ItemIcon::parse);
            }
            let unique = f.item.rarity.as_deref() == Some("Unique");
            if i == 0 && unique && !f.item.name.trim().is_empty() {
                out.unique_name = Some(f.item.name.trim().to_string());
            }
            if let Some(p) = f.listing.price {
                out.listings.push(TradeListing {
                    amount: p.amount,
                    currency: p.currency,
                });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn gem_names_come_from_the_gem_category() {
        let data: ItemData = serde_json::from_str(
            r#"{"result":[{"id":"gem","label":"Gems","entries":[{"type":"Spark"},{"type":"Herald of Ice"}]},
                {"id":"currency","label":"Currency","entries":[{"type":"Divine Orb"}]}]}"#,
        )
        .unwrap();
        let names = data.gem_names();
        assert_eq!(
            names.get("herald of ice").map(String::as_str),
            Some("Herald of Ice")
        );
        assert!(!names.contains_key("divine orb"));
    }

    #[test]
    fn fetched_listings_give_prices_and_gem_kind() {
        let fetched: FetchResult = serde_json::from_str(
            r#"{"result":[
              {"id":"a","listing":{"price":{"type":"~b/o","amount":220,"currency":"chaos"}},
               "item":{"typeLine":"Herald of Ice","properties":[{"name":"Level","values":[["21",1]]},
                 {"name":"Reservation","values":[["30 [Spirit]",0]]}]}},
              null,
              {"id":"b","listing":{"price":{"type":"~b/o","amount":10,"currency":"divine"}},
               "item":{"properties":[]}},
              {"id":"c","listing":{},"item":{}}
            ]}"#,
        )
        .unwrap();
        let FetchedListings {
            kind,
            listings,
            icon,
            unique_name,
        } = fetched.into_listings();
        assert_eq!(icon, None, "no listing has an image");
        assert_eq!(unique_name, None);
        assert_eq!(
            kind,
            Some(GemKind::Skill),
            "the last listing decides; all match one gem"
        );
        assert_eq!(
            listings,
            [
                TradeListing {
                    amount: 220.0,
                    currency: "chaos".into()
                },
                TradeListing {
                    amount: 10.0,
                    currency: "divine".into()
                },
            ]
        );
    }

    #[test]
    fn malformed_listings_are_skipped() {
        let good = json!({"listing": {"price": {"amount": 1, "currency": "divine"}}, "item": {}});
        for bad in [
            json!({"listing": {"price": {"amount": 1, "currency": null}}, "item": {}}),
            json!({"listing": {}, "item": {"properties": null}}),
            json!({"listing": {}, "item": {"name": null}}),
            json!({"listing": {}}),
            json!("gone"),
        ] {
            let body = json!({ "result": [bad, good] });
            let fetched: FetchResult = serde_json::from_value(body).unwrap();
            assert_eq!(fetched.into_listings().listings.len(), 1, "{bad}");
        }
    }

    #[test]
    fn the_cheapest_listing_with_an_image_gives_the_icon() {
        let fetched: FetchResult = serde_json::from_str(
            r#"{"result":[
              null,
              {"id":"a","listing":{"price":{"amount":1,"currency":"divine"}},
               "item":{"rarity":"Unique","name":"Headhunter","typeLine":"Heavy Belt",
                 "icon":"https://evil.test/hh.png"}},
              {"id":"b","listing":{"price":{"amount":2,"currency":"divine"}},
               "item":{"rarity":"Unique","name":"Headhunter","typeLine":"Heavy Belt",
                 "icon":"https://web.poecdn.com/gen/image/hh.png"}},
              {"id":"c","listing":{"price":{"amount":3,"currency":"divine"}},
               "item":{"icon":"https://web.poecdn.com/gen/image/other.png"}}
            ]}"#,
        )
        .unwrap();
        let out = fetched.into_listings();
        assert_eq!(
            out.icon.as_ref().map(ItemIcon::as_str),
            Some("https://web.poecdn.com/gen/image/hh.png"),
            "images off the game's image server are skipped"
        );
        assert_eq!(out.unique_name.as_deref(), Some("Headhunter"));
        assert_eq!(out.listings.len(), 3);
    }

    #[test]
    fn only_uniques_give_a_name() {
        let fetched: FetchResult = serde_json::from_str(
            r#"{"result":[
              {"id":"a","listing":{"price":{"amount":1,"currency":"divine"}},
               "item":{"rarity":"Rare","name":"Doom Loop","typeLine":"Sapphire Ring",
                 "icon":"https://web.poecdn.com/gen/image/ring.png"}},
              {"id":"b","listing":{"price":{"amount":2,"currency":"divine"}},
               "item":{"rarity":"Unique","name":"Ventor's Gamble","typeLine":"Gold Ring"}}
            ]}"#,
        )
        .unwrap();
        let out = fetched.into_listings();
        assert_eq!(out.unique_name, None, "rare names are random");
        assert!(out.icon.is_some());
    }
}
