//! Matching names people type against the catalogue, to borrow an image for
//! entries without a catalogue item (ADR 0013).

use super::category::ItemCategory;
use super::entity::PoeItem;

/// Shortest entry name matched as the start of an item's name.
const MIN_PREFIX_LEN: usize = 4;

/// Lowercase words, without punctuation: `Atziri's Vaal-Orb` is `atziris`,
/// `vaal`, `orb`.
pub(super) fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .replace(['\'', '\u{2019}'], "")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Whether `part` occurs in `whole` as consecutive words.
fn contains(whole: &[String], part: &[String]) -> bool {
    !part.is_empty() && whole.windows(part.len()).any(|w| w == part)
}

/// The catalogue item an entry's name most likely means. In order: the
/// longest item name within it (`Headhunter, good roll`), the longest base
/// type (`Sapphire Ring with ES`), then the shortest item name it starts
/// (`Divine` for `Divine Orb`). Wrong now and then, which is accepted for
/// an image.
#[must_use]
pub fn closest_item<'a>(entry: &str, items: &'a [PoeItem]) -> Option<&'a PoeItem> {
    let entry_words = words(entry);
    if entry_words.is_empty() {
        return None;
    }
    // Ties go to the first in the alphabet, so a match doesn't change between runs.
    let longest = |found: &mut dyn Iterator<Item = (usize, &'a PoeItem)>| {
        found
            .min_by_key(|(len, i)| (std::cmp::Reverse(*len), i.name(), i.api_id()))
            .map(|(_, i)| i)
    };
    let by_name = longest(&mut items.iter().filter_map(|i| {
        let name = words(i.name());
        contains(&entry_words, &name).then(|| (i.name().len(), i))
    }));
    // One-word base types (`Ring`, `Sapphire`) say no more than a category.
    let by_base = || {
        longest(&mut items.iter().filter_map(|i| {
            let base = i.base_type()?;
            let base_words = words(base);
            (base_words.len() > 1 && contains(&entry_words, &base_words)).then_some((base.len(), i))
        }))
    };
    let by_prefix = || {
        if entry.trim().len() < MIN_PREFIX_LEN
            || (entry_words.len() == 1 && ItemCategory::from_name(entry).is_some())
        {
            return None;
        }
        items
            .iter()
            .filter(|i| words(i.name()).starts_with(&entry_words))
            .min_by_key(|i| (i.name().len(), i.name(), i.api_id()))
    };
    by_name.or_else(by_base).or_else(by_prefix)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, base: Option<&str>) -> PoeItem {
        PoeItem::new(
            name.into(),
            name.into(),
            base.map(Into::into),
            "x".into(),
            String::new(),
            false,
        )
    }

    fn matched(entry: &str) -> Option<String> {
        let items = [
            item("Headhunter", Some("Heavy Belt")),
            item("Ingenuity", Some("Utility Belt")),
            item("Dream Fragments", Some("Sapphire Ring")),
            item("Band", Some("Ring")),
            item("Voices", Some("Sapphire")),
            item("Orb of Annulment", None),
            item("Vaal Orb", None),
            item("Divine Orb", None),
            item("Divine Orb Shard", None),
            item("Orb", None),
            item("Atziri's Communion", None),
            item("Ring of Pain", None),
            item("Qua Blade", None),
            item("Quar Blade", None),
        ];
        closest_item(entry, &items).map(|i| i.name().to_string())
    }

    #[test]
    fn names_match_whole_words_and_the_longest_wins() {
        for (entry, want) in [
            ("headhunter", "Headhunter"),
            ("Headhunter (good roll)", "Headhunter"),
            ("vaal orb x20", "Vaal Orb"),
            ("Atziris Communion", "Atziri's Communion"),
            ("ES Sapphire Ring", "Dream Fragments"),
            ("Heavy Belt for Ingenuity", "Ingenuity"),
            ("Divine", "Divine Orb"),
            ("Quar", "Quar Blade"),
            ("Ring of", "Ring of Pain"),
        ] {
            assert_eq!(matched(entry).as_deref(), Some(want), "{entry}");
        }
    }

    #[test]
    fn vague_or_unknown_names_match_nothing() {
        for entry in [
            "",
            "?!",
            "Doom Loop",
            "ring",
            "Headhunters",
            "Div",
            "nice ring",
            "Sapphire",
            "Qua",
            " Qua ",
        ] {
            assert_eq!(matched(entry), None, "{entry}");
        }
    }
}
