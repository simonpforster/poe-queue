//! Work one request can cause. Timings, so ignored: run in release with
//! `cargo test --release -p poe-queue-adapter --test fuzz_load -- --ignored --nocapture --test-threads=1`.

mod support;

use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use support::{spawn, Via};

/// A search id near the longest accepted that inflates to almost 64 KiB.
fn dense_id(i: usize) -> String {
    let query = format!("{{\"n\":{i},\"a\":[{}0]}}", "0,".repeat(32_000));
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    gz.write_all(query.as_bytes()).unwrap();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(gz.finish().unwrap())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "finding F21: password hashing runs on the async workers and stalls every request"]
async fn logins_do_not_stall_other_requests() {
    let app = Arc::new(spawn().await);
    app.register("Alice", "alice@example.test").await;
    let logins: Vec<_> = (0..64)
        .map(|_| {
            let app = app.clone();
            tokio::spawn(async move {
                let form = [
                    ("email", "alice@example.test"),
                    ("password", "wrong-password"),
                ];
                app.post("/login", None, Via::Page, &form).await;
            })
        })
        .collect();
    let mut worst = Duration::ZERO;
    while !logins.iter().all(|l| l.is_finished()) {
        let start = Instant::now();
        app.page("/healthz", None).await;
        worst = worst.max(start.elapsed());
    }
    println!("worst /healthz during 64 logins: {worst:?}");
    assert!(worst < Duration::from_millis(100), "{worst:?}");
}

#[tokio::test]
#[ignore = "F22: performance item for the pricing and board-queries package, not a bug: every board render decodes each entry's trade link again"]
async fn dense_trade_links_do_not_slow_the_board() {
    let app = spawn().await;
    let alice = app.register("Alice", "alice@example.test").await;
    let mut took = vec![];
    for dense in [false, true] {
        let group = app.create_group(&alice, "Raid").await;
        for i in 0..100 {
            let id = if dense {
                dense_id(i)
            } else {
                format!("abc{i}")
            };
            let link = format!("https://www.pathofexile.com/trade2/search/poe2/Standard/{id}");
            let form = [("custom_name", "x"), ("trade_link", link.as_str())];
            let path = format!("/groups/{group}/entries");
            let res = app.post(&path, Some(&alice), Via::Page, &form).await;
            assert!(res.status().is_redirection(), "{}", res.status());
        }
        let start = Instant::now();
        for _ in 0..10 {
            app.page(&format!("/groups/{group}"), Some(&alice)).await;
        }
        took.push(start.elapsed() / 10);
    }
    println!(
        "page with 100 links: plain {:?}, dense {:?}",
        took[0], took[1]
    );
    assert!(took[1] < took[0] * 3, "{took:?}");
}
