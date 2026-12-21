use std::collections::HashMap;

use async_trait::async_trait;
use sqlx::SqlitePool;

use poe_queue_application::port::outbound::user_repo::{RepoError, UserRepository};
use poe_queue_domain::user::entity::User;
use poe_queue_domain::user::value::UserId;

pub struct SqliteUserRepository {
    pool: SqlitePool,
}

impl SqliteUserRepository {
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
        let created_at = user.created_at().to_rfc3339();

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
            _ => RepoError::Database(e.to_string()),
        })?;

        Ok(())
    }

    async fn find_by_id(&self, id: &UserId) -> Result<Option<User>, RepoError> {
        let id_str = id.as_uuid().to_string();

        let row = sqlx::query_as::<_, UserRow>(
            "SELECT id, email, password_hash, display_name, created_at FROM users WHERE id = ?",
        )
        .bind(&id_str)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| RepoError::Database(e.to_string()))?;

        Ok(row.map(|r| r.into_entity()))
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
        .map_err(|e| RepoError::Database(e.to_string()))?;

        Ok(row.map(|r| r.into_entity()))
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
        let rows = query
            .fetch_all(&self.pool)
            .await
            .map_err(|e| RepoError::Database(e.to_string()))?;
        rows.into_iter()
            .map(|(id, name)| Ok((UserId::from_uuid(super::parse_uuid(&id)?), name)))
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
    fn into_entity(self) -> User {
        let uuid = uuid::Uuid::parse_str(&self.id).expect("invalid uuid in database");
        let created_at = chrono::DateTime::parse_from_rfc3339(&self.created_at)
            .expect("invalid datetime in database")
            .with_timezone(&chrono::Utc);
        User::reconstitute(
            UserId::from_uuid(uuid),
            self.email,
            self.password_hash,
            self.display_name,
            created_at,
        )
    }
}
