use crate::models::Account;
use sqlx::PgPool;
use uuid::Uuid;

pub async fn find_account(pool: &PgPool, account_id: Uuid) -> Result<Option<Account>, sqlx::Error> {
    sqlx::query_as!(
        Account,
        r#"
        SELECT id, owner_email, balance_cents, frozen_at
        FROM accounts
        WHERE id = $1
        "#,
        account_id
    )
    .fetch_optional(pool)
    .await
}

/// Convenience endpoint for exploring the seeded data (bounded, per checklist).
pub async fn list_accounts(pool: &PgPool) -> Result<Vec<Account>, sqlx::Error> {
    sqlx::query_as!(
        Account,
        r#"
        SELECT id, owner_email, balance_cents, frozen_at
        FROM accounts
        ORDER BY owner_email
        LIMIT 100
        "#
    )
    .fetch_all(pool)
    .await
}
