//! Item images, all from the game's own image server.

/// Longest icon URL accepted; real ones are about 150 characters.
const MAX_ICON_URL_LEN: usize = 1000;
const ICON_SCHEME: &str = "https://";
/// The only host icons are accepted from: the game's image server.
const ICON_HOST: &str = "web.poecdn.com";

/// The image of an item, from the price catalogue or a trade site listing
/// (ADR 0011, ADR 0012, ADR 0013). Both are outside data, and listings are
/// written by sellers' clients, so only `https` URLs on the game's image
/// server are accepted: neither can put an arbitrary image on the page.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ItemIcon(String);

impl ItemIcon {
    /// `https://web.poecdn.com/<path>`, or `None` for anything else.
    #[must_use]
    pub fn parse(url: &str) -> Option<Self> {
        let scheme = url.get(..ICON_SCHEME.len())?;
        let rest = &url[ICON_SCHEME.len()..];
        let (host, path) = rest.split_at(rest.find('/')?);
        let valid = scheme.eq_ignore_ascii_case(ICON_SCHEME)
            && host.eq_ignore_ascii_case(ICON_HOST)
            && path.len() > 1
            && url.len() <= MAX_ICON_URL_LEN
            && url
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'"' | b'\'' | b'<' | b'>'));
        valid.then(|| Self(url.to_string()))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_come_from_the_image_server() {
        let spark = "https://web.poecdn.com/gen/image/WzI1LDE0LHsiZiI6IjJESXRlbXMvR2Vtcy9TcGFyayJ9XQ/abc/Spark.png";
        assert_eq!(
            ItemIcon::parse(spark).map(|i| i.as_str().to_string()),
            Some(spark.into())
        );
        assert!(ItemIcon::parse("HTTPS://WEB.POECDN.COM/image/x.png").is_some());
    }

    #[test]
    fn icons_elsewhere_are_refused() {
        for url in [
            "",
            "http://web.poecdn.com/image/x.png",
            "//web.poecdn.com/image/x.png",
            "web.poecdn.com/image/x.png",
            "https://web.poecdn.com",
            "https://web.poecdn.com/",
            "https://evil.test/image/x.png",
            "https://web.poecdn.com.evil.test/x.png",
            "https://evilweb.poecdn.com/x.png",
            "https://web.poecdn.com@evil.test/x.png",
            "https://web.poecdn.com:8443/x.png",
            "https://web.poecdn.com\\@evil.test/x.png",
            "https://web.poecdn.com/x.png\" onerror=\"alert(1)",
            "https://web.poecdn.com/x y.png",
            "javascript:alert(1)",
            "data:image/png;base64,AAAA",
        ] {
            assert_eq!(ItemIcon::parse(url), None, "{url}");
        }
        let long = format!("https://web.poecdn.com/{}", "a".repeat(MAX_ICON_URL_LEN));
        assert_eq!(ItemIcon::parse(&long), None);
    }
}
