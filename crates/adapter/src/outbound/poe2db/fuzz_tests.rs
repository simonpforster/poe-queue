//! poe2db's page is third-party HTML: whatever it holds, reading it must
//! neither panic nor take long, and what it yields must be usable names. Run
//! longer with `PROPTEST_CASES=100000 cargo test -p poe-queue-adapter --release poe2db::fuzz_tests`.

use std::sync::mpsc;
use std::time::Duration;

use proptest::prelude::*;

use super::{decode, parse_spirit_gems};

fn html() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        any::<char>().prop_map(String::from),
        "[a-zA-Z ]{1,8}",
        prop::sample::select(vec![
            "<a ",
            "<a",
            "<a class=\"gemitem\">",
            "<a class=\"gem_red\" href=\"/x\">",
            "<a data-class=\"gemitem\">",
            "<a class=\"x gem_blue y\">",
            "</a>",
            "<a/>",
            "<",
            ">",
            "<img src=x>",
            "</",
            "<!--",
            "-->",
            "&amp;",
            "&lt;",
            "&#",
            "&#x",
            "&#0;",
            "&#32;",
            "&#xD800;",
            "&#x110000;",
            "&#99999999999;",
            "&;",
            "&",
            ";",
            "&nbsp;",
            "\"",
            "'",
            "\u{0}",
            "\u{202e}",
            "İ",
            "\n",
        ])
        .prop_map(String::from),
    ];
    prop::collection::vec(piece, 0..40).prop_map(|v| v.concat())
}

/// `text` as the whole text of a gem link, so every case reaches the name.
fn gem_link(text: &str) -> String {
    format!("<a class=\"gemitem\">{text}</a>")
}

proptest! {
    #[test]
    fn a_page_never_panics(page in html()) {
        let _ = parse_spirit_gems(&page);
    }

    #[test]
    fn decoding_never_panics_and_never_grows(text in html()) {
        let decoded = decode(&text);
        prop_assert!(decoded.len() <= text.len());
    }

    /// A name is what a person would read: not blank, no stray edges.
    #[test]
    #[ignore = "finding: a numeric entity (`&#32;`) can leave a blank or untrimmed name"]
    fn names_are_trimmed(text in html()) {
        for name in parse_spirit_gems(&gem_link(&text)) {
            prop_assert_eq!(name.trim(), name.as_str(), "edges of {:?}", name);
            prop_assert!(!name.is_empty());
        }
    }

    #[test]
    #[ignore = "finding: a numeric entity (`&#0;`) puts a control character in a name"]
    fn names_have_no_control_characters(text in html()) {
        for name in parse_spirit_gems(&gem_link(&text)) {
            prop_assert!(!name.chars().any(char::is_control), "control in {name:?}");
        }
    }

    /// Only the gem classes count, whatever else the page links.
    #[test]
    fn a_link_without_a_gem_class_yields_nothing(
        class in "[a-z_ -]{0,20}",
        text in "[A-Za-z ]{1,12}",
    ) {
        prop_assume!(!class.split_whitespace().any(|c| {
            matches!(c, "gemitem" | "gem_red" | "gem_green" | "gem_blue")
        }));
        let page = format!("<a class=\"{class}\" href=\"/x\">{text}</a>");
        prop_assert!(parse_spirit_gems(&page).is_empty());
    }
}

#[test]
fn a_gem_link_yields_its_text() {
    let page =
        r#"<a class="gemitem" href="/Spark">Spark</a><a class="gem_red"><b>Ice</b> &amp; Fire</a>"#;
    let names = parse_spirit_gems(page);
    assert!(
        names.contains("Spark") && names.contains("Ice & Fire"),
        "{names:?}"
    );
}

#[test]
#[ignore = "finding: a numeric entity (`&#32;`) leaves a blank name"]
fn a_blank_entity_is_not_a_name() {
    assert!(parse_spirit_gems(&gem_link("&#32;")).is_empty());
    assert!(parse_spirit_gems(&gem_link("  ")).is_empty());
}

#[test]
#[ignore = "finding: a numeric entity (`&#0;`) puts a control character in a name"]
fn an_entity_cannot_put_a_control_character_in_a_name() {
    let names = parse_spirit_gems(&gem_link("Sp&#0;ark &#10;"));
    assert!(
        names.iter().all(|n| !n.chars().any(char::is_control)),
        "{names:?}"
    );
}

/// A page is read in time linear in its size, however its tags are arranged.
/// Run on a thread and waited for, so a quadratic scan fails after the wait
/// instead of running on (150k openers of an unfixed scan take seconds; a
/// linear one, milliseconds).
#[test]
#[ignore = "finding: openers without a closer make the page scan quadratic"]
fn hostile_pages_are_read_in_linear_time() {
    let page = format!("{}</a>", "<a x>".repeat(150_000));
    let (done, wait) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = parse_spirit_gems(&page);
        let _ = done.send(());
    });
    assert!(
        wait.recv_timeout(Duration::from_secs(2)).is_ok(),
        "150k unclosed openers were still being read after 2s"
    );
}
