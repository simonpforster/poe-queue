use async_trait::async_trait;
use sqlx::SqlitePool;

use poe_queue_application::port::outbound::RepoError;
use poe_queue_application::port::outbound::price_history_repo::{
    PriceHistoryRepository, PricePoint, SeriesKey,
};
use poe_queue_application::port::outbound::trade::TradeListing;
use poe_queue_application::port::outbound::trade_link_price_repo::LinkSearchOutcome;
use poe_queue_domain::time::{Timestamp, from_unix_seconds, to_unix_seconds};

use super::db_err;

pub struct SqlitePriceHistoryRepository {
    pool: SqlitePool,
}

impl SqlitePriceHistoryRepository {
    #[must_use]
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl PriceHistoryRepository for SqlitePriceHistoryRepository {
    async fn record(&self, p: &PricePoint) -> Result<(), RepoError> {
        let mut tx = self.pool.begin().await.map_err(|e| db_err(&e))?;
        sqlx::query(
            "INSERT INTO price_series (source, league, subject) VALUES (?, ?, ?)
             ON CONFLICT (source, league, subject) DO NOTHING",
        )
        .bind(p.series.source.as_str())
        .bind(p.series.league.as_str())
        .bind(&p.series.subject)
        .execute(&mut *tx)
        .await
        .map_err(|e| db_err(&e))?;
        sqlx::query(
            "INSERT OR IGNORE INTO price_points
                 (series_id, recorded_at, outcome, median_exalted, cheapest_exalted, total,
                  divine_exalted, asks)
             SELECT id, ?, ?, ?, ?, ?, ?, ? FROM price_series
             WHERE source = ? AND league = ? AND subject = ?",
        )
        .bind(to_unix_seconds(p.recorded_at))
        .bind(p.outcome.as_str())
        .bind(p.median_exalted)
        .bind(p.cheapest_exalted)
        .bind(i64::from(p.total))
        .bind(p.divine_exalted)
        .bind(encode_asks(&p.asks))
        .bind(p.series.source.as_str())
        .bind(p.series.league.as_str())
        .bind(&p.series.subject)
        .execute(&mut *tx)
        .await
        .map_err(|e| db_err(&e))?;
        tx.commit().await.map_err(|e| db_err(&e))
    }

    async fn latest(&self, key: &SeriesKey) -> Result<Option<PricePoint>, RepoError> {
        let row = sqlx::query_as::<_, PointRow>(
            "SELECT recorded_at, outcome, median_exalted, cheapest_exalted, total,
                    divine_exalted, asks
             FROM price_points
             WHERE series_id = (SELECT id FROM price_series
                                WHERE source = ? AND league = ? AND subject = ?)
             ORDER BY recorded_at DESC LIMIT 1",
        )
        .bind(key.source.as_str())
        .bind(key.league.as_str())
        .bind(&key.subject)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        row.map(|r| r.into_point(key)).transpose()
    }

    async fn series(
        &self,
        key: &SeriesKey,
        since: Timestamp,
    ) -> Result<Vec<PricePoint>, RepoError> {
        let rows = sqlx::query_as::<_, PointRow>(
            "SELECT recorded_at, outcome, median_exalted, cheapest_exalted, total,
                    divine_exalted, asks
             FROM price_points
             WHERE series_id = (SELECT id FROM price_series
                                WHERE source = ? AND league = ? AND subject = ?)
               AND recorded_at >= ?
             ORDER BY recorded_at",
        )
        .bind(key.source.as_str())
        .bind(key.league.as_str())
        .bind(&key.subject)
        .bind(to_unix_seconds(since))
        .fetch_all(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        rows.into_iter().map(|r| r.into_point(key)).collect()
    }
}

#[derive(sqlx::FromRow)]
struct PointRow {
    recorded_at: i64,
    outcome: String,
    median_exalted: Option<f64>,
    cheapest_exalted: Option<f64>,
    total: i64,
    divine_exalted: Option<f64>,
    asks: Option<String>,
}

impl PointRow {
    fn into_point(self, key: &SeriesKey) -> Result<PricePoint, RepoError> {
        let outcome = LinkSearchOutcome::parse(&self.outcome)
            .ok_or_else(|| RepoError::Database(format!("unknown outcome {:?}", self.outcome)))?;
        Ok(PricePoint {
            series: key.clone(),
            recorded_at: from_unix_seconds(self.recorded_at)
                .map_err(|e| RepoError::Database(e.to_string()))?,
            outcome,
            median_exalted: self.median_exalted,
            cheapest_exalted: self.cheapest_exalted,
            total: u32::try_from(self.total)
                .map_err(|_| RepoError::Database(format!("invalid total {}", self.total)))?,
            divine_exalted: self.divine_exalted,
            asks: self.asks.as_deref().map_or_default(decode_asks),
        })
    }
}

/// `amount currency` pairs joined by `;`, `None` when there are none. A
/// currency id with a space or `;` can't be read back, so it is left out.
fn encode_asks(asks: &[TradeListing]) -> Option<String> {
    let text = asks
        .iter()
        .filter(|a| {
            let readable = !a.currency.contains([' ', ';']);
            if !readable {
                tracing::warn!(currency = %a.currency, "an ask in an unreadable currency id isn't stored");
            }
            readable
        })
        .map(|a| format!("{} {}", a.amount, a.currency))
        .collect::<Vec<_>>()
        .join(";");
    (!text.is_empty()).then_some(text)
}

fn decode_asks(text: &str) -> Vec<TradeListing> {
    text.split(';')
        .filter_map(|pair| {
            let (amount, currency) = pair.split_once(' ')?;
            Some(TradeListing {
                amount: amount.parse().ok()?,
                currency: currency.to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(amount: f64, currency: &str) -> TradeListing {
        TradeListing {
            amount,
            currency: currency.into(),
        }
    }

    #[test]
    fn asks_round_trip() {
        let asks = vec![
            ask(60.0, "chaos"),
            ask(0.5, "divine"),
            ask(1200.25, "exalted"),
        ];
        let text = encode_asks(&asks).unwrap();
        assert_eq!(text, "60 chaos;0.5 divine;1200.25 exalted");
        assert_eq!(decode_asks(&text), asks);
    }

    #[test]
    fn no_asks_are_stored_as_null() {
        assert_eq!(encode_asks(&[]), None);
    }

    #[test]
    fn unreadable_currencies_are_left_out_not_stored_broken() {
        let asks = [ask(1.0, "a b"), ask(2.0, "c;d"), ask(3.0, "ok")];
        assert_eq!(encode_asks(&asks).as_deref(), Some("3 ok"));
        assert_eq!(decode_asks("garbage;1 x"), vec![ask(1.0, "x")]);
    }
}
