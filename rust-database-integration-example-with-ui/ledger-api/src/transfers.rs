use sqlx::PgPool;
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum TransferError {
    #[error("amount must be positive")]
    InvalidAmount,
    #[error("cannot transfer to the same account")]
    SameAccount,
    #[error("account {0} not found")]
    AccountNotFound(Uuid),
    #[error("insufficient funds")]
    InsufficientFunds,
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

pub async fn transfer_funds(
    pool: &PgPool,
    from_id: Uuid,
    to_id: Uuid,
    amount_cents: i64,
    idempotency_key: &str,
) -> Result<(), TransferError> {
    if amount_cents <= 0 {
        return Err(TransferError::InvalidAmount);
    }
    if from_id == to_id {
        return Err(TransferError::SameAccount);
    }

    let mut tx = pool.begin().await?;

    // Lock both rows in deterministic UUID order: A->B and B->A transfers
    // acquire locks in the same order, eliminating the 40P01 deadlock cycle.
    let (first_id, second_id) = if from_id < to_id {
        (from_id, to_id)
    } else {
        (to_id, from_id)
    };

    // &mut *tx: Executor is implemented for &mut PgConnection, not &mut Transaction.
    let locked_rows = sqlx::query!(
        r#"
        SELECT id, balance_cents
        FROM accounts
        WHERE id = $1 OR id = $2
        ORDER BY id
        FOR UPDATE
        "#,
        first_id,
        second_id
    )
    .fetch_all(&mut *tx)
    .await?;

    let from_balance = locked_rows
        .iter()
        .find(|row| row.id == from_id)
        .map(|row| row.balance_cents)
        .ok_or(TransferError::AccountNotFound(from_id))?;

    if !locked_rows.iter().any(|row| row.id == to_id) {
        return Err(TransferError::AccountNotFound(to_id));
    }

    if from_balance < amount_cents {
        // Early return drops `tx` -> SQLx automatically schedules ROLLBACK
        // before the connection returns to the pool. Same happens on any `?`
        // error path or if Axum drops the handler future (client disconnect).
        return Err(TransferError::InsufficientFunds);
    }

    // Idempotency enforced by the UNIQUE constraint on idempotency_key:
    // a retried request fails with 23505 instead of double-spending.
    sqlx::query!(
        r#"
        INSERT INTO transfers (id, from_account_id, to_account_id, amount_cents, idempotency_key)
        VALUES ($1, $2, $3, $4, $5)
        "#,
        Uuid::new_v4(),
        from_id,
        to_id,
        amount_cents,
        idempotency_key
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query!(
        "UPDATE accounts SET balance_cents = balance_cents - $1 WHERE id = $2",
        amount_cents,
        from_id
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query!(
        "UPDATE accounts SET balance_cents = balance_cents + $1 WHERE id = $2",
        amount_cents,
        to_id
    )
    .execute(&mut *tx)
    .await?;

    // No external HTTP calls or slow work inside the transaction: it pins a
    // pooled connection AND PostgreSQL row locks for its whole duration.
    tx.commit().await?;
    Ok(())
}
