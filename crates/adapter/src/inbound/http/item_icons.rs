//! Category icons for items without an image (ADR 0013): one SVG sprite,
//! fetched once and cached for good, as its URL changes with its content.

use super::assets;
use poe_queue_domain::item::category::ItemCategory;

/// The `<use>` target for a category's icon; the placeholder for `None`.
#[must_use]
pub fn icon_ref(category: Option<ItemCategory>) -> String {
    format!("{}#{}", assets::url("item-icons.svg"), symbol(category))
}

fn symbol(category: Option<ItemCategory>) -> &'static str {
    match category {
        None => "unknown",
        Some(ItemCategory::Weapon) => "weapon",
        Some(ItemCategory::BodyArmour) => "body-armour",
        Some(ItemCategory::Helmet) => "helmet",
        Some(ItemCategory::Gloves) => "gloves",
        Some(ItemCategory::Boots) => "boots",
        Some(ItemCategory::OffHand) => "off-hand",
        Some(ItemCategory::Armour) => "armour",
        Some(ItemCategory::Belt) => "belt",
        Some(ItemCategory::Ring) => "ring",
        Some(ItemCategory::Amulet) => "amulet",
        Some(ItemCategory::Jewel) => "jewel",
        Some(ItemCategory::Flask) => "flask",
        Some(ItemCategory::Gem) => "gem",
        Some(ItemCategory::Currency) => "currency",
        Some(ItemCategory::Rune) => "rune",
        Some(ItemCategory::Map) => "map",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ItemCategory::*;

    const SPRITE: &str = include_str!("../../../../../static/item-icons.svg");

    #[test]
    fn every_category_has_a_symbol_in_the_sprite() {
        for category in [
            None,
            Some(Weapon),
            Some(BodyArmour),
            Some(Helmet),
            Some(Gloves),
            Some(Boots),
            Some(OffHand),
            Some(Armour),
            Some(Belt),
            Some(Ring),
            Some(Amulet),
            Some(Jewel),
            Some(Flask),
            Some(Gem),
            Some(Currency),
            Some(Rune),
            Some(Map),
        ] {
            let id = format!(r#"<symbol id="{}""#, symbol(category));
            assert_eq!(SPRITE.matches(&id).count(), 1, "{id}");
        }
    }
}
