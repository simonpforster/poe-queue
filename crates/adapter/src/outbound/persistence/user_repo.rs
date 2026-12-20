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
        .map_err(|e| RepoError::Database(e.to_string()))?;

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
        let row = sqlx::query_as::<_, UserRow>(
            "SELECT id, email, password_hash, display_name, created_at FROM users WHERE email = ?",
        )
        .bind(email)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| RepoError::Database(e.to_string()))?;

        Ok(row.map(|r| r.into_entity()))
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
