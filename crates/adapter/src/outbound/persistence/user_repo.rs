use std::collections::HashMap;

use async_trait::async_trait;
use sqlx::SqlitePool;

use poe_queue_application::port::outbound::user_repo::{RepoError, UserRepository};
use poe_queue_domain::user::entity::User;
use poe_queue_domain::user::value::UserId;

use super::{db_err, parse_db_string, parse_uuid};
use poe_queue_domain::time::to_db_string;

pub struct SqliteUserRepository {
    pool: SqlitePool,
}

impl SqliteUserRepository {
    #[must_use]
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl UserRepository for SqliteUserRepository {
    async fn save(&self, user: &User) -> Result<(), RepoError> {
        let id = user.id().as_uuid().to_string();
        let email = user.email();
        let password_hash = user.password_hash();
        let display_name = user.display_name();
        let created_at = to_db_string(*user.created_at());

        sqlx::query(
            "INSERT INTO users (id, email, password_hash, display_name, created_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(&id)
        .bind(email)
        .bind(password_hash)
        .bind(display_name)
        .bind(&created_at)
        .execute(&self.pool)
        .await
        .map_err(|e| match e.as_database_error() {
            Some(db) if db.is_unique_violation() => RepoError::Duplicate,
            _ => db_err(&e),
        })?;

        Ok(())
    }

    async fn find_by_email(&self, email: &str) -> Result<Option<User>, RepoError> {
        // NOCASE also finds accounts registered before emails were lowercased.
        let row = sqlx::query_as::<_, UserRow>(
            "SELECT id, email, password_hash, display_name, created_at FROM users
             WHERE email = ? COLLATE NOCASE",
        )
        .bind(email)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| db_err(&e))?;

        row.map(UserRow::into_entity).transpose()
    }

    async fn display_names(&self, ids: &[UserId]) -> Result<HashMap<UserId, String>, RepoError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql = format!("SELECT id, display_name FROM users WHERE id IN ({placeholders})");
        // Only `?` placeholders are interpolated; values are bound.
        let mut query = sqlx::query_as::<_, (String, String)>(sqlx::AssertSqlSafe(sql));
        for id in ids {
            query = query.bind(id.as_uuid().to_string());
        }
        let rows = query.fetch_all(&self.pool).await.map_err(|e| db_err(&e))?;
        rows.into_iter()
            .map(|(id, name)| Ok((UserId::from_uuid(parse_uuid(&id)?), name)))
            .collect()
    }
}

#[derive(sqlx::FromRow)]
struct UserRow {
    id: String,
    email: String,
    password_hash: String,
    display_name: String,
    created_at: String,
}

impl UserRow {
    fn into_entity(self) -> Result<User, RepoError> {
        Ok(User::reconstitute(
            UserId::from_uuid(parse_uuid(&self.id)?),
            self.email,
            self.password_hash,
            self.display_name,
            parse_db_string(&self.created_at)?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn repo_with(id: &str, created_at: &str) -> (SqliteUserRepository, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("test.db").display());
        let pool = crate::connect_database(&url).await.unwrap();
        sqlx::query(
            "INSERT INTO users (id, email, password_hash, display_name, created_at)
             VALUES (?, 'a@example.test', 'hash', 'A', ?)",
        )
        .bind(id)
        .bind(created_at)
        .execute(&pool)
        .await
        .unwrap();
        (SqliteUserRepository::new(pool), dir)
    }

    #[tokio::test]
    async fn reads_a_sqlite_default_timestamp() {
        let (repo, _dir) =
            repo_with(&uuid::Uuid::new_v4().to_string(), "2026-01-02 03:04:05").await;
        let user = repo.find_by_email("a@example.test").await.unwrap().unwrap();
        assert_eq!(
            to_db_string(*user.created_at()),
            "2026-01-02T03:04:05+00:00"
        );
    }

    #[tokio::test]
    async fn bad_rows_are_errors_not_panics() {
        let (repo, _dir) = repo_with("not-a-uuid", "2026-01-02T03:04:05+00:00").await;
        assert!(repo.find_by_email("a@example.test").await.is_err());
        let (repo, _dir) = repo_with(&uuid::Uuid::new_v4().to_string(), "yesterday").await;
        assert!(repo.find_by_email("a@example.test").await.is_err());
    }
}
