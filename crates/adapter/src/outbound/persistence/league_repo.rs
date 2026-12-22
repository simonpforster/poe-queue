use async_trait::async_trait;
use sqlx::SqlitePool;

use poe_queue_application::port::outbound::RepoError;
use poe_queue_application::port::outbound::league_repo::{KnownLeague, LeagueRepository};
use poe_queue_domain::league::League;

use super::db_err;

pub struct SqliteLeagueRepository {
    pool: SqlitePool,
}

impl SqliteLeagueRepository {
    #[must_use]
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

fn league(name: &str) -> Result<League, RepoError> {
    League::new(name).map_err(|e| RepoError::Database(format!("league {name:?}: {e}")))
}

#[async_trait]
impl LeagueRepository for SqliteLeagueRepository {
    async fn replace_all(&self, leagues: &[KnownLeague]) -> Result<(), RepoError> {
        let mut tx = self.pool.begin().await.map_err(|e| db_err(&e))?;
        sqlx::query("DELETE FROM leagues")
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(&e))?;
        for (position, k) in leagues.iter().enumerate() {
            sqlx::query(
                "INSERT INTO leagues (name, is_current, is_hardcore, position) VALUES (?, ?, ?, ?)
                 ON CONFLICT(name) DO NOTHING",
            )
            .bind(k.league.as_str())
            .bind(k.is_current)
            .bind(k.league.is_hardcore())
            .bind(i64::try_from(position).unwrap_or(i64::MAX))
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(&e))?;
        }
        tx.commit().await.map_err(|e| db_err(&e))
    }

    async fn list(&self) -> Result<Vec<KnownLeague>, RepoError> {
        let rows: Vec<(String, bool)> =
            sqlx::query_as("SELECT name, is_current FROM leagues ORDER BY position")
                .fetch_all(&self.pool)
                .await
                .map_err(|e| db_err(&e))?;
        rows.into_iter()
            .map(|(name, is_current)| {
                Ok(KnownLeague {
                    league: league(&name)?,
                    is_current,
                })
            })
            .collect()
    }

    async fn in_use(&self) -> Result<Vec<League>, RepoError> {
        let names: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT league FROM groups WHERE league <> '' ORDER BY league",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;
        names.iter().map(|n| league(n)).collect()
    }

    async fn has_unassigned(&self) -> Result<bool, RepoError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM groups WHERE league = '')
                 OR EXISTS (SELECT 1 FROM item_prices WHERE league = '')",
        )
        .fetch_one(&self.pool)
        .await
        .map_err(|e| db_err(&e))
    }

    async fn assign_unassigned(&self, league: &League) -> Result<u64, RepoError> {
        let mut tx = self.pool.begin().await.map_err(|e| db_err(&e))?;
        let groups = sqlx::query("UPDATE groups SET league = ? WHERE league = ''")
            .bind(league.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(&e))?
            .rows_affected();
        // A price already stored for that league wins over the old one.
        let prices = sqlx::query("UPDATE OR IGNORE item_prices SET league = ? WHERE league = ''")
            .bind(league.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(&e))?
            .rows_affected();
        sqlx::query("DELETE FROM item_prices WHERE league = ''")
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(&e))?;
        tx.commit().await.map_err(|e| db_err(&e))?;
        Ok(groups + prices)
    }
}
