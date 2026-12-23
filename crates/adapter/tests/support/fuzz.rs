//! Shared by the fuzz tests: a replayable generator, the iteration count and
//! the oracle for rendered HTML.

/// A small deterministic generator (`SplitMix64`), so failures replay.
/// `FUZZ_SEED` varies it.
pub struct Rng(u64, bool);

impl Rng {
    pub fn new(stream: u64) -> Self {
        let seed = std::env::var("FUZZ_SEED")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(1u64);
        Self(seed.wrapping_mul(0x9E37_79B9).wrapping_add(stream), false)
    }

    /// Also draws numbers a damaged database could hold, not only what the
    /// pricing writes.
    #[must_use]
    pub fn damaged(mut self) -> Self {
        self.1 = true;
        self
    }

    pub fn is_damaged(&self) -> bool {
        self.1
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).unwrap()).unwrap()
    }

    pub fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }
}

/// How many rounds a random test runs: `FUZZ_ITERS`, 40 by default.
pub fn iterations() -> usize {
    std::env::var("FUZZ_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(40)
}

/// No unescaped input and only http(s) or site-local URLs in a rendered page.
/// Input is marked with `zq`: `<zq`, `"zq=` and `'zq=` must never appear raw.
pub fn check_html(body: &str, what: &str) {
    for raw in ["<zq", "\"zq=", "'zq="] {
        assert!(!body.contains(raw), "{raw} unescaped for {what}");
    }
    for attr in ["href=\"", "src=\"", "action=\"", "fx-action=\""] {
        for (i, _) in body.match_indices(attr) {
            let rest = &body[i + attr.len()..];
            let url = rest[..rest.find('"').unwrap()].to_ascii_lowercase();
            // A path or fragment, not a protocol-relative `//host` address.
            let local = (url.starts_with('/') && !url.starts_with("//")) || url.starts_with('#');
            let absolute = url.starts_with("http://") || url.starts_with("https://");
            assert!(
                local || absolute || url.is_empty(),
                "{attr}{url} for {what}"
            );
        }
    }
}

/// The first place `word` stands alone in `text`, not inside a longer word:
/// "inf" in "inf exalted" but not in "info".
pub fn find_word(text: &str, word: &str) -> Option<usize> {
    text.match_indices(word).map(|(i, _)| i).find(|&i| {
        let before = text[..i].chars().next_back();
        let after = text[i + word.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}
