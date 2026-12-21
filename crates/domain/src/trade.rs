//! Links to searches on the official PoE2 trade site (ADR 0012), e.g.
//! `https://www.pathofexile.com/trade2/search/poe2/Standard/<id>`.
//! Also the item images its listings show.

use crate::league::League;

/// Longest search id accepted. Current ids encode the whole query, so they
/// can be long; entry trade links are capped at 500 characters anyway.
const MAX_SEARCH_ID_LEN: usize = 480;

/// A trade site search: the league from the URL path, and the search id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TradeSearchLink {
    league: League,
    search_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("not a PoE2 trade site search link")]
pub struct NotATradeSearch;

impl TradeSearchLink {
    /// Parse `http(s)://[*.]pathofexile.com/trade2/search/poe2/{league}/{id}`,
    /// with an optional `/live` suffix, query string or fragment. The league
    /// is percent-decoded.
    pub fn parse(url: &str) -> Result<Self, NotATradeSearch> {
        let url = url.trim();
        let rest = strip_prefix_ignore_case(url, "https://")
            .or_else(|| strip_prefix_ignore_case(url, "http://"))
            .ok_or(NotATradeSearch)?;
        let (host, path) = rest.split_once('/').ok_or(NotATradeSearch)?;
        let host = host.to_ascii_lowercase();
        if host != "pathofexile.com" && !host.ends_with(".pathofexile.com") {
            return Err(NotATradeSearch);
        }
        let path = path.split(['?', '#']).next().unwrap_or_default();
        let mut segments = path.split('/');
        let mut expect = |want: &str| segments.next().filter(|s| *s == want).map(|_| ());
        expect("trade2")
            .and_then(|_| expect("search"))
            .and_then(|_| expect("poe2"))
            .ok_or(NotATradeSearch)?;
        let league = segments
            .next()
            .and_then(percent_decode)
            .and_then(|l| League::new(&l).ok())
            .ok_or(NotATradeSearch)?;
        let search_id = segments.next().ok_or(NotATradeSearch)?;
        let valid_id = !search_id.is_empty()
            && search_id.len() <= MAX_SEARCH_ID_LEN
            && search_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !valid_id {
            return Err(NotATradeSearch);
        }
        match (segments.next(), segments.next()) {
            (None, _) | (Some(""), None) | (Some("live"), None) => {}
            (Some("live"), Some("")) => {}
            _ => return Err(NotATradeSearch),
        }
        Ok(Self {
            league,
            search_id: search_id.to_string(),
        })
    }

    pub fn league(&self) -> &League {
        &self.league
    }

    pub fn search_id(&self) -> &str {
        &self.search_id
    }
}

/// Longest listing icon URL accepted; real ones are about 150 characters.
const MAX_ICON_URL_LEN: usize = 1000;
/// The only host listing icons are accepted from: the game's image server.
const ICON_HOST: &str = "web.poecdn.com";

/// The image of an item, from a trade site listing (ADR 0011, ADR 0012).
/// Listings are written by sellers' clients, so only `https` URLs on the
/// game's image server are accepted: a listing can't put an arbitrary image
/// on the page.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ListingIcon(String);

impl ListingIcon {
    /// `https://web.poecdn.com/<path>`, or `None` for anything else.
    pub fn parse(url: &str) -> Option<Self> {
        let rest = strip_prefix_ignore_case(url, "https://")?;
        let (host, path) = rest.split_at(rest.find('/')?);
        let valid = host.eq_ignore_ascii_case(ICON_HOST)
            && path.len() > 1
            && url.len() <= MAX_ICON_URL_LEN
            && url
                .bytes()
                .all(|b| b.is_ascii_graphic() && !matches!(b, b'\\' | b'"' | b'\'' | b'<' | b'>'));
        valid.then(|| Self(url.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn strip_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

/// Decode `%XX` escapes; `None` for a malformed escape or invalid UTF-8.
fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(url: &str) -> Result<(String, String), NotATradeSearch> {
        TradeSearchLink::parse(url).map(|l| (l.league().as_str().to_string(), l.search_id().into()))
    }

    #[test]
    fn reads_league_and_search_id() {
        assert_eq!(
            parse("https://www.pathofexile.com/trade2/search/poe2/Standard/H4sIAAAA_b-9"),
            Ok(("Standard".into(), "H4sIAAAA_b-9".into()))
        );
        assert_eq!(
            parse("https://www.pathofexile.com/trade2/search/poe2/HC%20Rise%20of%20the%20Abyssal/Ab3LSL5Fq"),
            Ok(("HC Rise of the Abyssal".into(), "Ab3LSL5Fq".into())),
            "the league is percent-decoded"
        );
    }

    #[test]
    fn accepts_live_searches_query_strings_and_other_hosts() {
        for url in [
            "https://www.pathofexile.com/trade2/search/poe2/Standard/abc/live",
            "https://www.pathofexile.com/trade2/search/poe2/Standard/abc/",
            "https://www.pathofexile.com/trade2/search/poe2/Standard/abc?q=1#x",
            "HTTPS://WWW.PATHOFEXILE.COM/trade2/search/poe2/Standard/abc",
            "http://pathofexile.com/trade2/search/poe2/Standard/abc",
            "https://jp.pathofexile.com/trade2/search/poe2/Standard/abc",
        ] {
            assert_eq!(parse(url), Ok(("Standard".into(), "abc".into())), "{url}");
        }
    }

    #[test]
    fn rejects_links_that_are_not_trade2_searches() {
        for url in [
            "",
            "pathofexile.com/trade2/search/poe2/Standard/abc",
            "https://poe.ninja/poe2/economy",
            "https://evilpathofexile.com/trade2/search/poe2/Standard/abc",
            "https://www.pathofexile.com.evil.test/trade2/search/poe2/Standard/abc",
            "https://www.pathofexile.com/trade/search/Standard/abc",
            "https://www.pathofexile.com/trade2/exchange/poe2/Standard/abc",
            "https://www.pathofexile.com/trade2/search/poe2/Standard",
            "https://www.pathofexile.com/trade2/search/poe2/Standard/",
            "https://www.pathofexile.com/trade2/search/poe2//abc",
            "https://www.pathofexile.com/trade2/search/poe2/Standard/a%20b",
            "https://www.pathofexile.com/trade2/search/poe2/Bad%ZZ/abc",
            "https://www.pathofexile.com/trade2/search/poe2/Standard/abc/extra",
        ] {
            assert_eq!(parse(url), Err(NotATradeSearch), "{url}");
        }
    }

    #[test]
    fn listing_icons_come_from_the_image_server() {
        let spark = "https://web.poecdn.com/gen/image/WzI1LDE0LHsiZiI6IjJESXRlbXMvR2Vtcy9TcGFyayJ9XQ/abc/Spark.png";
        assert_eq!(
            ListingIcon::parse(spark).map(|i| i.as_str().to_string()),
            Some(spark.into())
        );
        assert!(ListingIcon::parse("HTTPS://WEB.POECDN.COM/image/x.png").is_some());
    }

    #[test]
    fn listing_icons_elsewhere_are_refused() {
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
            assert_eq!(ListingIcon::parse(url), None, "{url}");
        }
        let long = format!("https://web.poecdn.com/{}", "a".repeat(MAX_ICON_URL_LEN));
        assert_eq!(ListingIcon::parse(&long), None);
    }
}
