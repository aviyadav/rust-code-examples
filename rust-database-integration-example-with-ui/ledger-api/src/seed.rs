//! Idempotent demo data for the article's examples.
//! Fixed UUIDs so README curl commands and tests can reference them.
//! ON CONFLICT DO NOTHING: re-running never duplicates rows and never
//! resets balances that transfers have already changed.

use chrono::{DateTime, TimeDelta, Utc};
use sqlx::PgPool;
use uuid::Uuid;

pub const ALICE_ID: Uuid = Uuid::from_u128(0x11111111_1111_1111_1111_111111111111);
pub const BOB_ID: Uuid = Uuid::from_u128(0x22222222_2222_2222_2222_222222222222);
pub const CAROL_ID: Uuid = Uuid::from_u128(0x33333333_3333_3333_3333_333333333333);

pub async fn seed(pool: &PgPool) -> Result<(), sqlx::Error> {
    let now = Utc::now();

    // (id, email, starting balance in cents, frozen_at)
    // Carol is frozen to demonstrate the nullable TIMESTAMPTZ -> Option mapping.
    let accounts: [(Uuid, &str, i64, Option<DateTime<Utc>>); 3] = [
        (ALICE_ID, "alice@example.com", 100_000, None), // $1,000.00
        (BOB_ID, "bob@example.com", 25_000, None),      //   $250.00
        (CAROL_ID, "carol@example.com", 50_000, Some(now)), //   $500.00, frozen
    ];

    for (id, email, balance_cents, frozen_at) in accounts {
        sqlx::query!(
            r#"
            INSERT INTO accounts (id, owner_email, balance_cents, frozen_at)
            VALUES ($1, $2, $3, $4)
            ON CONFLICT (id) DO NOTHING
            "#,
            id,
            email,
            balance_cents,
            frozen_at
        )
        .execute(pool)
        .await?;
    }

    // (account, amount in cents, reference code, days ago)
    let entries = [
        (ALICE_ID, 100_000_i64, "OPENING-DEPOSIT", 30_i64),
        (ALICE_ID, 25_000, "PAYROLL-2026-11", 14),
        (ALICE_ID, 12_500, "INV-2026-0001", 10),
        (ALICE_ID, 7_500, "INV-2026-0002", 5),
        (ALICE_ID, 3_200, "COFFEE-SUPPLY", 2),
        (BOB_ID, 25_000, "OPENING-DEPOSIT", 30),
        (BOB_ID, 9_900, "INV-2026-0003", 8),
        (BOB_ID, 1_500, "REFUND-0042", 3),
        (CAROL_ID, 50_000, "OPENING-DEPOSIT", 30),
        (CAROL_ID, 2_750, "INV-2026-0004", 6),
    ];

    for (i, (account_id, amount_cents, reference_code, days_ago)) in entries.into_iter().enumerate()
    {
        // Deterministic entry IDs keep the seed idempotent.
        let id = Uuid::from_u128(0xaaaaaaaa_0000_0000_0000_000000000000 + (i as u128 + 1));
        let created_at = now - TimeDelta::days(days_ago);

        sqlx::query!(
            r#"
            INSERT INTO ledger_entries (id, account_id, amount_cents, reference_code, created_at)
            VALUES ($1, $2, $3, $4, $5)
            ON CONFLICT (id) DO NOTHING
            "#,
            id,
            account_id,
            amount_cents,
            reference_code,
            created_at
        )
        .execute(pool)
        .await?;
    }

    tracing::info!("seed complete: 3 accounts, 10 ledger entries (idempotent)");
    Ok(())
}
