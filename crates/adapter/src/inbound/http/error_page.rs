//! HTML error pages for browser navigation.
//!
//! Handlers return errors as plain text (`AppError`) or bare status codes.
//! This middleware turns those into a full page for normal requests. fixi
//! requests keep the plain text, which `app.js` shows in place, so an error
//! page is never swapped into part of a page.

use askama::Template;
use axum::body::{to_bytes, Body};
use axum::extract::Request;
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};

/// Messages are short; anything bigger isn't one of ours.
const MAX_MESSAGE_BYTES: usize = 4096;

#[derive(Template)]
#[template(path = "pages/error.html")]
pub struct ErrorPage {
    pub status: u16,
    pub title: &'static str,
    pub message: Option<String>,
}

pub async fn error_pages(req: Request, next: Next) -> Response {
    let wants_page =
        !req.headers().contains_key("fx-request") && !req.uri().path().starts_with("/static/");
    let res = next.run(req).await;
    let status = res.status();
    if !wants_page || !(status.is_client_error() || status.is_server_error()) {
        return res;
    }
    // Leave responses that are already pages (e.g. a form shown again with
    // its error) alone.
    let is_text_or_empty = match res.headers().get(header::CONTENT_TYPE) {
        None => true,
        Some(ct) => ct.to_str().is_ok_and(|ct| ct.starts_with("text/plain")),
    };
    if !is_text_or_empty {
        return res;
    }

    let (parts, body) = res.into_parts();
    let message = to_bytes(body, MAX_MESSAGE_BYTES)
        .await
        .ok()
        .and_then(|b| String::from_utf8(b.to_vec()).ok())
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty());
    let page = ErrorPage {
        status: status.as_u16(),
        title: title(status),
        message: message.filter(|m| !m.eq_ignore_ascii_case(title(status))),
    };
    let body = match page.render() {
        Ok(html) => Html(html).into_response().into_body(),
        Err(e) => {
            tracing::error!("error page render failed: {e}");
            Body::from(title(status))
        }
    };
    let mut res = Response::from_parts(parts, body);
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    res.headers_mut().remove(header::CONTENT_LENGTH);
    res
}

fn title(status: StatusCode) -> &'static str {
    match status {
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => "That didn't work",
        StatusCode::UNAUTHORIZED => "Please log in",
        StatusCode::FORBIDDEN => "Not allowed",
        StatusCode::NOT_FOUND => "Page not found",
        StatusCode::METHOD_NOT_ALLOWED => "Not allowed",
        StatusCode::CONFLICT => "That conflicts with something",
        StatusCode::TOO_MANY_REQUESTS => "Slow down",
        s if s.is_server_error() => "Something went wrong",
        _ => "That didn't work",
    }
}

/// Router fallback for paths that match no route.
pub async fn not_found() -> StatusCode {
    StatusCode::NOT_FOUND
}
