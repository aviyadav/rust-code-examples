use crate::models::LedgerEntry;
use sqlx::{PgPool, Postgres, QueryBuilder};
use uuid::Uuid;

/// Dynamic optional WHERE clauses. Never interpolate user input with format!():
/// push_bind() keeps everything parameterized (no SQL injection).
/// Types are checked at runtime here, so this is covered by #[sqlx::test].
pub async fn search_entries(
    pool: &PgPool,
    account_id: Uuid,
    min_amount_cents: Option<i64>,
    limit: i64,
) -> Result<Vec<LedgerEntry>, sqlx::Error> {
    let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
        "SELECT id, account_id, amount_cents, reference_code \
         FROM ledger_entries WHERE account_id = ",
    );
    qb.push_bind(account_id);

    if let Some(min_amount) = min_amount_cents {
        qb.push(" AND amount_cents >= ");
        qb.push_bind(min_amount);
    }

    qb.push(" ORDER BY created_at DESC LIMIT ");
    qb.push_bind(limit.clamp(1, 200)); // no unbounded queries

    qb.build_query_as::<LedgerEntry>().fetch_all(pool).await
}
