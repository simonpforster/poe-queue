//! End-to-end tests of the item search page.

mod support;

use support::{TestApp, spawn};

async fn seed_item(app: &TestApp, api_id: &str, name: &str, exalted: f64) {
    let id = uuid::Uuid::new_v4().to_string();
    let now = poe_queue_domain::time::to_db_string(poe_queue_domain::time::now());
    sqlx::query(
        "INSERT INTO poe_items (id, api_id, name, category, icon_url, is_currency, cached_at)
         VALUES (?, ?, ?, 'currency', '', 1, ?)",
    )
    .bind(&id)
    .bind(api_id)
    .bind(name)
    .bind(&now)
    .execute(&app.db)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO item_prices (poe_item_id, league, price_exalted, updated_at)
         VALUES (?, 'Standard', ?, ?)",
    )
    .bind(&id)
    .bind(exalted)
    .bind(&now)
    .execute(&app.db)
    .await
    .unwrap();
}

#[tokio::test]
async fn odd_searches_match_nothing() {
    let app = spawn().await;
    seed_item(&app, "divine", "Divine Orb", 300.0).await;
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
        assert!(!page.contains("<strong>Divine Orb</strong>"), "{:.20}", q);
    }
}

#[tokio::test]
async fn tiny_prices_are_not_shown_as_zero() {
    let app = spawn().await;
    seed_item(&app, "tiny", "Tiny Shard", 0.004).await;
    let page = app.page("/items?q=tiny", None).await;
    assert!(!page.contains("0.00 exalted"), "{page}");
    assert!(page.contains("0.01 exalted"), "{page}");

    // A divine rate near zero makes the price in divines infinite.
    seed_item(&app, "divine", "Divine Orb", 5e-324).await;
    let page = app.page("/items?q=tiny", None).await;
    assert!(!page.contains(">inf"), "{page}");
}
