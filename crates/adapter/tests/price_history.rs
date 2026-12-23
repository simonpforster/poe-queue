//! The price history repository (ADR 0016).

mod support;

use poe_queue_adapter::outbound::persistence::price_history_repo::SqlitePriceHistoryRepository;
use poe_queue_application::port::outbound::price_history_repo::{
    PriceHistoryRepository, PricePoint, PriceSource, SeriesKey,
};
use poe_queue_application::port::outbound::trade::TradeListing;
use poe_queue_application::port::outbound::trade_link_price_repo::LinkSearchOutcome;
use poe_queue_domain::league::League;
use poe_queue_domain::time::{Duration as TimeDelta, from_unix_seconds, now};
use support::spawn;

fn point(subject: &str, secs_ago: i64, median: Option<f64>) -> PricePoint {
    PricePoint {
        series: SeriesKey {
            source: PriceSource::TradeLink,
            league: League::standard(),
            subject: subject.into(),
        },
        recorded_at: from_unix_seconds(now().unix_timestamp() - secs_ago).unwrap(),
        outcome: if median.is_some() {
            LinkSearchOutcome::Priced
        } else {
            LinkSearchOutcome::NoListings
        },
        median_exalted: median,
        cheapest_exalted: median.map(|m| m - 1.0),
        total: 17,
        divine_exalted: Some(300.0),
        asks: vec![
            TradeListing {
                amount: 2.5,
                currency: "divine".into(),
            },
            TradeListing {
                amount: 60.0,
                currency: "chaos".into(),
            },
        ],
    }
}

#[tokio::test]
async fn the_repository_keeps_points_per_series_in_time_order() {
    let app = spawn().await;
    let repo = SqlitePriceHistoryRepository::new(app.db.clone());
    let a_new = point("a", 10, Some(5.0));
    let a_old = point("a", 7_200, Some(4.0));
    let a_none = point("a", 3_600, None);
    for p in [&a_new, &a_old, &a_none, &point("b", 10, Some(9.0))] {
        repo.record(p).await.unwrap();
    }
    let day_ago = now() - TimeDelta::days(1);
    let got = repo.series(&a_new.series, day_ago).await.unwrap();
    assert_eq!(got, [a_old.clone(), a_none, a_new.clone()]);

    let since = now() - TimeDelta::hours(1) - TimeDelta::minutes(30);
    assert_eq!(repo.series(&a_new.series, since).await.unwrap().len(), 2);

    // A second point in the same second is dropped; the first stays.
    let mut again = a_new.clone();
    again.median_exalted = Some(99.0);
    repo.record(&again).await.unwrap();
    let got = repo.series(&a_new.series, day_ago).await.unwrap();
    assert_eq!(got.len(), 3);
    assert_eq!(got[2].median_exalted, Some(5.0));

    let unknown = SeriesKey {
        subject: "c".into(),
        ..a_new.series
    };
    assert_eq!(repo.series(&unknown, day_ago).await.unwrap().len(), 0);
}
