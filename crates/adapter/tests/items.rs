//! End-to-end tests of the item search page.

mod support;

use support::spawn;

#[tokio::test]
async fn odd_searches_match_nothing() {
    let app = spawn().await;
    app.seed_item("divine", "Divine Orb", &[("Standard", 300.0)])
        .await;
    assert!(
        app.page("/items?q=divine", None)
            .await
            .contains("<strong>Divine Orb</strong>")
    );
    for q in [
        "a".repeat(50_001),
        "%00zzz".into(),
        "%25%25".into(),
        "__".into(),
    ] {
        let page = app.page(&format!("/items?q={q}"), None).await;
        assert!(!page.contains("<strong>Divine Orb</strong>"), "{q:.20}");
    }
}

#[tokio::test]
async fn tiny_prices_are_not_shown_as_zero() {
    let app = spawn().await;
    app.seed_item("tiny", "Tiny Shard", &[("Standard", 0.004)])
        .await;
    let page = app.page("/items?q=tiny", None).await;
    assert!(!page.contains("0.00 exalted"), "{page}");
    assert!(page.contains("0.01 exalted"), "{page}");

    // A divine rate near zero makes the price in divines infinite.
    app.seed_item("divine", "Divine Orb", &[("Standard", 5e-324)])
        .await;
    let page = app.page("/items?q=tiny", None).await;
    assert!(!page.contains(">inf"), "{page}");
}
