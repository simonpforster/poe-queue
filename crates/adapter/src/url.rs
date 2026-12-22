/// Percent-encode everything but unreserved characters, for a path segment or query value.
pub(crate) fn encode_component(s: &str) -> String {
    use std::fmt::Write;

    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::encode_component;

    #[test]
    fn encodes_reserved_and_multibyte_characters() {
        assert_eq!(
            encode_component("Fate of the Vaal"),
            "Fate%20of%20the%20Vaal"
        );
        assert_eq!(encode_component("a&b=c/é"), "a%26b%3Dc%2F%C3%A9");
        assert_eq!(encode_component("A-b_c.d~1"), "A-b_c.d~1");
    }
}
