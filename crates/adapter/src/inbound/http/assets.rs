//! Files in `static/`, compiled into the binary. `url` gives an
//! address that changes with the content, so browsers can keep it for good.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::LazyLock;

use axum::extract::{Path, RawQuery};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

const JS: &str = "text/javascript; charset=utf-8";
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
    source!("item-icons.svg", SVG),
    source!("fixi.js", JS),
    source!("dragula.min.js", JS),
    source!("ws.js", JS),
    source!("app.js", JS),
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
            let mut hasher = DefaultHasher::new();
            body.hash(&mut hasher);
            let version = format!("{:08x}", hasher.finish() as u32);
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

/// The versioned URL of a file in `static/`. Panics if it isn't in `SOURCES`.
pub fn url(name: &str) -> &'static str {
    ASSETS
        .iter()
        .find(|a| a.name == name)
        .map(|a| a.url.as_str())
        .unwrap_or_else(|| panic!("{name} is missing from SOURCES"))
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
    fn every_static_file_is_served() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../static");
        for file in std::fs::read_dir(dir).unwrap() {
            let name = file.unwrap().file_name().into_string().unwrap();
            assert!(ASSETS.iter().any(|a| a.name == name), "{name}");
        }
    }
}
