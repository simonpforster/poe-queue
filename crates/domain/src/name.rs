//! Clean-up shared by the names users type: groups, display names and entries.

/// `raw` without bidirectional controls, which can reorder the text around a
/// name, and trimmed. Tabs and line breaks become spaces and other control
/// characters are dropped, so a name stays on one line. Empty when nothing in
/// it would be visible.
pub fn clean_name(raw: &str) -> String {
    let name: String = raw
        .chars()
        .filter(|c| !is_bidi_control(*c))
        .filter_map(|c| match c {
            '\t' | '\n' | '\r' => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .collect();
    if name.chars().all(is_invisible) {
        return String::new();
    }
    name.trim().to_string()
}

/// Embeddings, overrides and isolates. The plain direction marks stay: they
/// only place neutral characters, and right-to-left names use them.
fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Whitespace, controls and Unicode's default-ignorable characters, plus the
/// blank Braille pattern.
pub(crate) fn is_invisible(c: char) -> bool {
    c.is_whitespace()
        || c.is_control()
        || matches!(c,
            '\u{ad}'
            | '\u{34f}'
            | '\u{61c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_without_visible_characters_become_empty() {
        for name in [
            "",
            "  ",
            "\u{200b}\u{202e}",
            "\u{2800}",
            "\u{3164} \u{feff}",
            "\0\n",
        ] {
            assert_eq!(clean_name(name), "", "{name:?}");
        }
    }

    #[test]
    fn controls_inside_names_are_replaced_or_dropped() {
        assert_eq!(clean_name("a\0b"), "ab");
        assert_eq!(clean_name("a\nb\tc\r\nd"), "a b c  d");
        assert_eq!(clean_name("a\u{1b}[31mb"), "a[31mb");
    }

    #[test]
    fn bidi_controls_are_stripped() {
        assert_eq!(clean_name("\u{202e} sredi\u{2066}aR \u{202c}"), "srediaR");
    }

    #[test]
    fn joiners_and_direction_marks_stay_in_visible_names() {
        for name in ["👩\u{200d}👧", "❤\u{fe0f}", "שלום\u{200f}!", "神々"] {
            assert_eq!(clean_name(name), name);
        }
    }
}
