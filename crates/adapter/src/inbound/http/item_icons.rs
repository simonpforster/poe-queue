//! Category icons for items without an image (ADR 0013): one SVG sprite,
//! fetched once and cached for good, as its URL changes with its content.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::LazyLock;

use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::IntoResponse;
use poe_queue_domain::item::category::ItemCategory;

const SPRITE: &str = include_str!("../../../../../static/item-icons.svg");
pub const SPRITE_PATH: &str = "/static/item-icons.svg";

static SPRITE_URL: LazyLock<String> = LazyLock::new(|| {
    let mut hasher = DefaultHasher::new();
    SPRITE.hash(&mut hasher);
    format!("{SPRITE_PATH}?v={:08x}", hasher.finish() as u32)
});

/// `GET /static/item-icons.svg`
pub async fn sprite() -> impl IntoResponse {
    (
        [
            (CONTENT_TYPE, "image/svg+xml"),
            (CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        SPRITE,
    )
}

/// The `<use>` target for a category's icon; the placeholder for `None`.
pub fn icon_ref(category: Option<ItemCategory>) -> String {
    format!("{}#{}", *SPRITE_URL, symbol(category))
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
