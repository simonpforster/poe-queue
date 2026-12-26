//! What kind of thing an item is, for the icon shown when there is no image
//! of the item itself (ADR 0013). Worked out from whatever is known: this
//! only picks a picture, so a rough guess is fine.

use super::name::words;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemCategory {
    Weapon,
    BodyArmour,
    Helmet,
    Gloves,
    Boots,
    /// Shields, bucklers, foci and quivers.
    OffHand,
    /// Armour of an unknown slot.
    Armour,
    Belt,
    Ring,
    Amulet,
    Jewel,
    /// Flasks and charms.
    Flask,
    Gem,
    /// Everything stackable that is used on items: orbs, essences, omens.
    Currency,
    /// Socketables: runes, soul cores, idols.
    Rune,
    /// Endgame access: waystones, tablets, fragments, keys, relics.
    Map,
}

use ItemCategory::{
    Amulet, Armour, Belt, BodyArmour, Boots, Currency, Flask, Gem, Gloves, Helmet, Jewel, Map,
    OffHand, Ring, Rune, Weapon,
};

/// Singular words that name a kind of item.
const KEYWORDS: &[(ItemCategory, &[&str])] = &[
    (
        Weapon,
        &[
            "weapon",
            "sword",
            "longsword",
            "shortsword",
            "axe",
            "mace",
            "hammer",
            "greathammer",
            "maul",
            "club",
            "greatclub",
            "bow",
            "shortbow",
            "greatbow",
            "longbow",
            "crossbow",
            "wand",
            "staff",
            "stave",
            "quarterstaff",
            "sceptre",
            "scepter",
            "spear",
            "dagger",
            "claw",
            "flail",
            "blade",
            "talisman",
        ],
    ),
    (
        BodyArmour,
        &[
            "chest", "body", "vest", "robe", "jacket", "garb", "raiment", "regalia", "cuirass",
            "vestment", "coat", "mantle", "garment",
        ],
    ),
    (
        Helmet,
        &[
            "helmet",
            "helm",
            "greathelm",
            "mask",
            "crown",
            "circlet",
            "tiara",
            "hood",
            "cap",
            "visage",
            "visor",
        ],
    ),
    (
        Gloves,
        &[
            "glove",
            "gauntlet",
            "mitt",
            "bracer",
            "cuff",
            "wrap",
            "manchette",
        ],
    ),
    (
        Boots,
        &[
            "boot", "greave", "sabaton", "shoe", "sandal", "slipper", "legging", "cuisse",
        ],
    ),
    (
        OffHand,
        &[
            "shield", "buckler", "targe", "focus", "foci", "quiver", "offhand",
        ],
    ),
    (Belt, &["belt", "sash"]),
    (Ring, &["ring"]),
    (Amulet, &["amulet", "pendant"]),
    (Jewel, &["jewel"]),
    (Flask, &["flask", "charm"]),
    (Gem, &["gem"]),
    (
        Currency,
        &[
            "currency",
            "orb",
            "shard",
            "essence",
            "omen",
            "catalyst",
            "scroll",
            "whetstone",
            "etcher",
            "bauble",
            "prism",
            "artifact",
            "infuser",
        ],
    ),
    (Rune, &["rune", "core", "idol"]),
    (
        Map,
        &[
            "map",
            "waystone",
            "tablet",
            "fragment",
            "key",
            "relic",
            "splinter",
            "breachstone",
        ],
    ),
];

/// Words that only decide when nothing in `KEYWORDS` does: `Plate Belt` is a
/// belt and `Sapphire Ring` a ring, but `Full Plate` is a body armour and a
/// plain `Sapphire` a jewel.
const WEAK_KEYWORDS: &[(ItemCategory, &[&str])] = &[
    (BodyArmour, &["plate", "mail", "ringmail"]),
    (Jewel, &["sapphire", "ruby", "emerald", "diamond"]),
    (Armour, &["armour", "armor"]),
];

fn keyword(word: &str, table: &[(ItemCategory, &[&str])]) -> Option<ItemCategory> {
    let singular = word.strip_suffix('s').unwrap_or(word);
    table
        .iter()
        .find(|(_, keys)| keys.contains(&word) || keys.contains(&singular))
        .map(|(category, _)| *category)
}

/// The first word of `text` naming an accepted kind of item.
fn named_in(text: &str, accept: impl Fn(ItemCategory) -> bool) -> Option<ItemCategory> {
    let words = words(text);
    [KEYWORDS, WEAK_KEYWORDS].iter().find_map(|table| {
        words
            .iter()
            .find_map(|w| keyword(w, table).filter(|c| accept(*c)))
    })
}

impl ItemCategory {
    /// From the words of a name people wrote, e.g. `Boots 35% ms`.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        named_in(name, |_| true)
    }

    /// From a `PoE2` Scout category. `armour` and `accessory` are narrowed to
    /// a slot by the item's base type.
    #[must_use]
    pub fn from_catalogue(category: &str, name: &str, base_type: Option<&str>) -> Option<Self> {
        let worn = |fallback: Option<Self>| {
            named_in(base_type.unwrap_or(name), Self::is_worn).or(fallback)
        };
        match category {
            "weapon" => Some(Weapon),
            "armour" => worn(Some(Armour)),
            "accessory" => worn(None),
            "jewel" => Some(Jewel),
            "flask" => Some(Flask),
            "uncutgems" | "lineagesupportgems" => Some(Gem),
            "runes" | "talismans" | "ultimatum" | "idol" => Some(Rune),
            "map" | "waystones" | "fragments" | "vaultkeys" | "sanctum" => Some(Map),
            "currency" | "essences" | "breach" | "expedition" | "ritual" | "delirium" | "abyss"
            | "incursion" | "verisium" | "vaal" | "forgemarks" => Some(Currency),
            _ => Self::from_name(base_type.unwrap_or(name)),
        }
    }

    /// From a trade site category filter, e.g. `accessory.ring`.
    #[must_use]
    pub fn from_trade_filter(option: &str) -> Option<Self> {
        let (group, kind) = option.split_once('.').unwrap_or((option, ""));
        match (group, kind) {
            ("weapon", _) => Some(Weapon),
            ("armour", "chest") => Some(BodyArmour),
            ("armour", "helmet") => Some(Helmet),
            ("armour", "gloves") => Some(Gloves),
            ("armour", "boots") => Some(Boots),
            ("armour", "shield" | "buckler" | "focus" | "quiver") => Some(OffHand),
            ("armour", _) => Some(Armour),
            ("accessory", "belt") => Some(Belt),
            ("accessory", "ring") => Some(Ring),
            ("accessory", "amulet") => Some(Amulet),
            ("jewel", _) => Some(Jewel),
            ("flask" | "charm", _) => Some(Flask),
            ("gem", _) => Some(Gem),
            ("currency", "rune" | "soulcore" | "idol" | "socketable") => Some(Rune),
            ("currency", _) => Some(Currency),
            ("map" | "sanctum", _) => Some(Map),
            _ => None,
        }
    }

    fn is_worn(self) -> bool {
        matches!(
            self,
            BodyArmour | Helmet | Gloves | Boots | OffHand | Belt | Ring | Amulet
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read_by_keyword() {
        for (name, want) in [
            ("Boots 35% ms", Some(Boots)),
            ("Sapphire Ring (ES)", Some(Ring)),
            ("ring for my bow build", Some(Ring)),
            ("Plate Belt", Some(Belt)),
            ("Full Plate", Some(BodyArmour)),
            ("Time-Lost Sapphire", Some(Jewel)),
            ("ES body armour", Some(BodyArmour)),
            ("some armour", Some(Armour)),
            ("Doom Visor", Some(Helmet)),
            ("+5 QUARTERSTAFF", Some(Weapon)),
            ("Omen of Whittling", Some(Currency)),
            ("Perfect Jeweller's Orb", Some(Currency)),
            ("Soul Core of Tacati", Some(Rune)),
            ("Waystones t15", Some(Map)),
            ("Headhunter", None),
            ("Stringing", None),
            ("", None),
        ] {
            assert_eq!(ItemCategory::from_name(name), want, "{name}");
        }
    }

    #[test]
    fn catalogue_categories_are_narrowed_by_base_type() {
        let of = |category, base| ItemCategory::from_catalogue(category, "Unique", Some(base));
        assert_eq!(of("accessory", "Heavy Belt"), Some(Belt));
        assert_eq!(of("armour", "Omen Crest Shield"), Some(OffHand));
        assert_eq!(of("armour", "Leather Vest"), Some(BodyArmour));
        assert_eq!(of("armour", "Primal Markings"), Some(Armour));
        assert_eq!(of("weapon", "Omen Sceptre"), Some(Weapon));
        assert_eq!(
            ItemCategory::from_catalogue("vaultkeys", "Xesht's Reliquary Key", None),
            Some(Map)
        );
        assert_eq!(
            ItemCategory::from_catalogue("new-league", "Odd Thing", None),
            None
        );
    }

    #[test]
    fn trade_filters_map_to_categories() {
        for (option, want) in [
            ("accessory.ring", Some(Ring)),
            ("weapon.bow", Some(Weapon)),
            ("armour", Some(Armour)),
            ("armour.quiver", Some(OffHand)),
            ("currency.soulcore", Some(Rune)),
            ("map.waystone", Some(Map)),
            ("accessory", None),
            ("mystery", None),
        ] {
            assert_eq!(ItemCategory::from_trade_filter(option), want, "{option}");
        }
    }

    #[test]
    fn every_catalogue_category_maps_to_its_kind() {
        for (category, want) in [
            ("weapon", Weapon),
            ("jewel", Jewel),
            ("flask", Flask),
            ("uncutgems", Gem),
            ("lineagesupportgems", Gem),
            ("runes", Rune),
            ("talismans", Rune),
            ("ultimatum", Rune),
            ("idol", Rune),
            ("map", Map),
            ("waystones", Map),
            ("fragments", Map),
            ("vaultkeys", Map),
            ("sanctum", Map),
            ("currency", Currency),
            ("essences", Currency),
            ("breach", Currency),
            ("expedition", Currency),
            ("ritual", Currency),
            ("delirium", Currency),
            ("abyss", Currency),
            ("incursion", Currency),
            ("verisium", Currency),
            ("vaal", Currency),
            ("forgemarks", Currency),
        ] {
            // A name that says otherwise must not matter.
            let got = ItemCategory::from_catalogue(category, "Heavy Belt", Some("Ring"));
            assert_eq!(got, Some(want), "{category}");
        }
    }

    #[test]
    fn worn_catalogue_categories_use_base_type_or_name() {
        let from = ItemCategory::from_catalogue;
        assert_eq!(from("armour", "Heavy Belt", None), Some(Belt));
        assert_eq!(
            from("armour", "Heavy Belt", Some("Leather Vest")),
            Some(BodyArmour)
        );
        assert_eq!(from("armour", "Thing", None), Some(Armour));
        assert_eq!(from("armour", "Thing", Some("Sapphire")), Some(Armour));
        assert_eq!(from("armour", "Thing", Some("Gold Ring")), Some(Ring));
        assert_eq!(from("accessory", "Gold Ring", None), Some(Ring));
        assert_eq!(
            from("accessory", "Gold Ring", Some("Jade Amulet")),
            Some(Amulet)
        );
        assert_eq!(from("accessory", "Thing", None), None);
        assert_eq!(from("accessory", "Thing", Some("Sapphire")), None);
    }

    #[test]
    fn unknown_catalogue_categories_fall_back_to_the_name() {
        let from = ItemCategory::from_catalogue;
        assert_eq!(from("new-league", "Odd Boots", None), Some(Boots));
        assert_eq!(
            from("new-league", "Odd Boots", Some("Gold Ring")),
            Some(Ring)
        );
        assert_eq!(from("", "Headhunter", None), None);
    }

    #[test]
    fn every_trade_filter_maps_to_its_kind() {
        for (option, want) in [
            ("weapon", Weapon),
            ("weapon.one", Weapon),
            ("armour.chest", BodyArmour),
            ("armour.helmet", Helmet),
            ("armour.gloves", Gloves),
            ("armour.boots", Boots),
            ("armour.shield", OffHand),
            ("armour.buckler", OffHand),
            ("armour.focus", OffHand),
            ("armour.quiver", OffHand),
            ("armour.other", Armour),
            ("accessory.belt", Belt),
            ("accessory.ring", Ring),
            ("accessory.amulet", Amulet),
            ("jewel", Jewel),
            ("jewel.base", Jewel),
            ("flask", Flask),
            ("flask.life", Flask),
            ("charm", Flask),
            ("gem", Gem),
            ("gem.activegem", Gem),
            ("currency.rune", Rune),
            ("currency.soulcore", Rune),
            ("currency.idol", Rune),
            ("currency.socketable", Rune),
            ("currency", Currency),
            ("currency.omen", Currency),
            ("map", Map),
            ("map.waystone", Map),
            ("sanctum", Map),
            ("sanctum.relic", Map),
        ] {
            assert_eq!(
                ItemCategory::from_trade_filter(option),
                Some(want),
                "{option}"
            );
        }
        for unknown in [
            "",
            "accessory",
            "accessory.charm",
            "accessory.",
            "unknown.ring",
        ] {
            assert_eq!(ItemCategory::from_trade_filter(unknown), None, "{unknown}");
        }
    }
}
