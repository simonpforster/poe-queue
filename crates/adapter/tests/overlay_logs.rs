//! Overlay tokens stay out of the logs (ADR 0021). Alone in its file: a
//! per-test tracing subscriber only works when no other test has already
//! registered the call sites.

mod support;

use std::io::Write;
use std::sync::{Arc, Mutex};

use reqwest::StatusCode;
use support::{Via, between, next_html, spawn};

/// Collects what tracing writes, per test thread.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Self;
    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

#[tokio::test]
async fn the_token_never_reaches_the_logs() {
    let logs = Captured::default();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_writer(logs.clone())
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .finish(),
    );
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let group = app.create_group(&alice, "Raiders").await;
    let page = app
        .post(
            &format!("/groups/{group}/overlay/enable"),
            Some(&alice),
            Via::Page,
            &[],
        )
        .await
        .text()
        .await
        .unwrap();
    let link = between(&page, r#"id="overlay-link" readonly value=""#, "\"");
    let token = link.rsplit('/').next().unwrap().to_string();
    let path = format!("/overlay/{token}");
    let live = format!("{path}/live");
    app.page(&path, None).await;
    let mut ws = app.connect_ws_at(&live, None, None).await.unwrap();
    next_html(&mut ws).await;
    let unknown = "cd".repeat(32);
    app.get(&format!("/overlay/{unknown}"), None).await;
    // A blocked cross-site post logs its path too.
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert("sec-fetch-site", "cross-site".parse().unwrap());
    let res = app.post_with(&path, None, Via::Page, &[], headers).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    drop(ws);

    let out = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    assert!(
        out.contains("/overlay/<redacted>"),
        "requests are logged: {out}"
    );
    assert!(!out.contains(&token) && !out.contains(&unknown), "{out}");
}
