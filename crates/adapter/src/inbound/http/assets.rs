//! Files in `static/`, compiled into the binary. `url` gives an
//! address that changes with the content, so browsers can keep it for good.

use std::fmt::Write;
use std::sync::LazyLock;

use axum::extract::{Path, RawQuery};
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use sha2::{Digest, Sha256};

const JS: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const SVG: &str = "image/svg+xml";

macro_rules! source {
    ($name:literal, $content_type:expr) => {
        (
            $name,
            $content_type,
            include_str!(concat!("../../../../../static/", $name)),
        )
    };
}

const SOURCES: &[(&str, &str, &str)] = &[
    source!("app.css", CSS),
    source!("item-icons.svg", SVG),
    source!("fixi.js", JS),
    source!("dragula.min.js", JS),
    source!("ws.js", JS),
    source!("app.js", JS),
    source!("overlay.js", JS),
];

struct Asset {
    name: &'static str,
    content_type: &'static str,
    body: &'static str,
    version: String,
    url: String,
}

static ASSETS: LazyLock<Vec<Asset>> = LazyLock::new(|| {
    SOURCES
        .iter()
        .map(|&(name, content_type, body)| {
            let version = version_of(body);
            Asset {
                name,
                content_type,
                url: format!("/static/{name}?v={version}"),
                body,
                version,
            }
        })
        .collect()
});

/// The first 4 bytes of the content's SHA-256, in hex. Unlike `DefaultHasher`
/// it doesn't change with the Rust release, so a toolchain bump keeps URLs.
fn version_of(body: &str) -> String {
    Sha256::digest(body)
        .iter()
        .take(4)
        .fold(String::new(), |mut out, b| {
            let _ = write!(out, "{b:02x}");
            out
        })
}

/// The versioned URL of a file in `static/`.
///
/// # Panics
///
/// Panics if `name` isn't in `SOURCES`: a template names a file that isn't served.
pub fn url(name: &str) -> &'static str {
    ASSETS.iter().find(|a| a.name == name).map_or_else(
        || panic!("{name} is missing from SOURCES"),
        |a| a.url.as_str(),
    )
}

/// `GET /static/{name}`
pub async fn serve(Path(name): Path<String>, RawQuery(query): RawQuery) -> Response {
    let Some(asset) = ASSETS.iter().find(|a| a.name == name) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    // A page from before a deploy may ask for an older version: it gets the
    // current file, which mustn't be kept under the old URL.
    let current = query
        .as_deref()
        .and_then(|q| q.strip_prefix("v="))
        .is_some_and(|v| v == asset.version);
    let cache = if current {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    (
        [(CONTENT_TYPE, asset.content_type), (CACHE_CONTROL, cache)],
        asset.body,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_a_sha256_prefix() {
        assert_eq!(version_of("abc"), "ba7816bf");
    }

    #[test]
    fn every_static_file_is_served() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../static");
        for file in std::fs::read_dir(dir).unwrap() {
            let name = file.unwrap().file_name().into_string().unwrap();
            assert!(ASSETS.iter().any(|a| a.name == name), "{name}");
        }
    }
}
