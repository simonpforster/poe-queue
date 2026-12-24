//! Cross-site request forgery protection by checking where a request came
//! from (ADR 0009), rather than with tokens in every form.

use axum::extract::Request;
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// Rejects state-changing requests (anything but GET, HEAD, OPTIONS, TRACE)
/// that a browser says came from another site.
pub async fn reject_cross_origin(req: Request, next: Next) -> Response {
    if !req.method().is_safe() && !is_same_origin_request(req.headers()) {
        tracing::warn!(method = %req.method(), path = %super::overlay::log_uri(req.uri()), "blocked cross-origin request");
        return (StatusCode::FORBIDDEN, "cross-origin request blocked").into_response();
    }
    next.run(req).await
}

/// Modern browsers send `Sec-Fetch-Site` with every request; older ones at
/// least send `Origin` on POSTs. A request with neither isn't from a browser
/// (or is from one old enough that the `SameSite=Lax` cookie still protects it).
fn is_same_origin_request(headers: &HeaderMap) -> bool {
    match headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        // "none": the user started it (address bar, bookmark), not a page.
        Some(site) => site == "same-origin" || site == "none",
        None => origin_matches_host(headers),
    }
}

/// True when the request has no `Origin` or its host matches the `Host` the
/// request was sent to. An opaque `Origin: null` never matches.
pub fn origin_matches_host(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let (Ok(origin), Some(Ok(host))) = (
        origin.to_str(),
        headers.get(header::HOST).map(|h| h.to_str()),
    ) else {
        return false;
    };
    origin
        .split_once("://")
        .is_some_and(|(_, authority)| authority.eq_ignore_ascii_case(host))
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(header::HOST, HeaderValue::from_static("queue.example"));
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_str(v).unwrap());
        }
        h
    }

    #[test]
    fn origin_must_match_host() {
        assert!(origin_matches_host(&headers(&[])));
        assert!(origin_matches_host(&headers(&[(
            "origin",
            "https://Queue.example"
        )])));
        assert!(!origin_matches_host(&headers(&[(
            "origin",
            "https://evil.example"
        )])));
        assert!(!origin_matches_host(&headers(&[(
            "origin",
            "https://queue.example:8443"
        )])));
        assert!(!origin_matches_host(&headers(&[("origin", "null")])));
    }

    #[test]
    fn sec_fetch_site_takes_precedence() {
        assert!(is_same_origin_request(&headers(&[(
            "sec-fetch-site",
            "same-origin"
        )])));
        assert!(is_same_origin_request(&headers(&[(
            "sec-fetch-site",
            "none"
        )])));
        // Same site but another origin (e.g. a sibling subdomain) is still refused.
        assert!(!is_same_origin_request(&headers(&[(
            "sec-fetch-site",
            "same-site"
        )])));
        assert!(!is_same_origin_request(&headers(&[
            ("sec-fetch-site", "cross-site"),
            ("origin", "https://queue.example"),
        ])));
        // Without it, fall back to Origin.
        assert!(is_same_origin_request(&headers(&[(
            "origin",
            "https://queue.example"
        )])));
        assert!(!is_same_origin_request(&headers(&[(
            "origin",
            "https://evil.example"
        )])));
        assert!(is_same_origin_request(&headers(&[])));
    }
}
