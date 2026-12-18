use ledger_api::{
    accounts::find_account,
    entries::search_entries,
    seed::{self, ALICE_ID, BOB_ID, CAROL_ID},
    transfers::{TransferError, transfer_funds},
};
use sqlx::PgPool;
use uuid::Uuid;

async fn balance(pool: &PgPool, id: Uuid) -> i64 {
    sqlx::query_scalar!("SELECT balance_cents FROM accounts WHERE id = $1", id)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrations = "./migrations")]
async fn seed_is_idempotent(pool: PgPool) {
    seed::seed(&pool).await.unwrap();
    seed::seed(&pool).await.unwrap();
    // "count!" override: aggregates are otherwise inferred as Option<i64>.
    let accounts: i64 = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM accounts"#)
        .fetch_one(&pool)
        .await
        .unwrap();
    let entries: i64 = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM ledger_entries"#)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(accounts, 3);
    assert_eq!(entries, 10);
}

#[sqlx::test(migrations = "./migrations")]
async fn find_account_maps_nullable_frozen_at(pool: PgPool) {
    seed::seed(&pool).await.unwrap();
    let alice = find_account(&pool, ALICE_ID).await.unwrap().unwrap();
    assert!(alice.frozen_at.is_none());
    let carol = find_account(&pool, CAROL_ID).await.unwrap().unwrap();
    assert!(carol.frozen_at.is_some());
    let missing = Uuid::from_u128(0x99999999_9999_9999_9999_999999999999);
    assert!(find_account(&pool, missing).await.unwrap().is_none());
}

#[sqlx::test(migrations = "./migrations")]
async fn transfer_rejects_insufficient_balance_and_rolls_back(pool: PgPool) {
    seed::seed(&pool).await.unwrap();
    // Bob has 25_000 cents; try to send 50_000.
    let err = transfer_funds(&pool, BOB_ID, ALICE_ID, 50_000, "tx-key-1")
        .await
        .unwrap_err();
    assert!(matches!(err, TransferError::InsufficientFunds));

    // Rollback-on-drop: balances unchanged, no transfer row persisted.
    assert_eq!(balance(&pool, BOB_ID).await, 25_000);
    assert_eq!(balance(&pool, ALICE_ID).await, 100_000);
    let count: i64 = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM transfers"#)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
}

#[sqlx::test(migrations = "./migrations")]
async fn transfer_commits_atomically(pool: PgPool) {
    seed::seed(&pool).await.unwrap();
    transfer_funds(&pool, ALICE_ID, BOB_ID, 50_000, "tx-key-ok")
        .await
        .unwrap();
    assert_eq!(balance(&pool, ALICE_ID).await, 50_000);
    assert_eq!(balance(&pool, BOB_ID).await, 75_000);
    let count: i64 = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM transfers WHERE idempotency_key = $1"#,
        "tx-key-ok"
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(count, 1);
}

#[sqlx::test(migrations = "./migrations")]
async fn duplicate_idempotency_key_is_rejected_by_unique_constraint(pool: PgPool) {
    seed::seed(&pool).await.unwrap();
    transfer_funds(&pool, ALICE_ID, BOB_ID, 1_000, "retry-key")
        .await
        .unwrap();

    // Simulated network retry with the same key: 23505, no double-spend.
    let err = transfer_funds(&pool, ALICE_ID, BOB_ID, 2_000, "retry-key")
        .await
        .unwrap_err();
    match err {
        TransferError::Database(sqlx::Error::Database(db)) => {
            assert_eq!(db.code().as_deref(), Some("23505"));
        }
        other => panic!("expected unique violation, got {other:?}"),
    }
    assert_eq!(balance(&pool, ALICE_ID).await, 99_000);
    assert_eq!(balance(&pool, BOB_ID).await, 26_000);
}

#[sqlx::test(migrations = "./migrations")]
async fn transfer_validates_input_and_missing_accounts(pool: PgPool) {
    seed::seed(&pool).await.unwrap();
    assert!(matches!(
        transfer_funds(&pool, ALICE_ID, BOB_ID, 0, "k1").await,
        Err(TransferError::InvalidAmount)
    ));
    assert!(matches!(
        transfer_funds(&pool, ALICE_ID, ALICE_ID, 100, "k2").await,
        Err(TransferError::SameAccount)
    ));
    let missing = Uuid::from_u128(0x99999999_9999_9999_9999_999999999999);
    assert!(matches!(
        transfer_funds(&pool, missing, BOB_ID, 100, "k3").await,
        Err(TransferError::AccountNotFound(id)) if id == missing
    ));
    assert!(matches!(
        transfer_funds(&pool, ALICE_ID, missing, 100, "k4").await,
        Err(TransferError::AccountNotFound(id)) if id == missing
    ));
}

#[sqlx::test(migrations = "./migrations")]
async fn opposite_concurrent_transfers_do_not_deadlock(pool: PgPool) {
    seed::seed(&pool).await.unwrap();
    let p1 = pool.clone();
    let p2 = pool.clone();
    // A->B and B->A at the same time: deterministic lock ordering prevents 40P01.
    let t1 =
        tokio::spawn(
            async move { transfer_funds(&p1, ALICE_ID, BOB_ID, 1_000, "key-a-to-b").await },
        );
    let t2 =
        tokio::spawn(
            async move { transfer_funds(&p2, BOB_ID, ALICE_ID, 2_000, "key-b-to-a").await },
        );
    let (r1, r2) = tokio::join!(t1, t2);
    r1.unwrap().unwrap();
    r2.unwrap().unwrap();
    assert_eq!(balance(&pool, ALICE_ID).await, 100_000 - 1_000 + 2_000);
    assert_eq!(balance(&pool, BOB_ID).await, 25_000 + 1_000 - 2_000);
}

#[sqlx::test(migrations = "./migrations")]
async fn search_entries_filters_and_clamps_limit(pool: PgPool) {
    seed::seed(&pool).await.unwrap();
    let all = search_entries(&pool, ALICE_ID, None, 50).await.unwrap();
    assert_eq!(all.len(), 5);

    let big = search_entries(&pool, ALICE_ID, Some(12_500), 50)
        .await
        .unwrap();
    assert_eq!(big.len(), 3); // 100_000, 25_000, 12_500
    assert!(big.iter().all(|e| e.amount_cents >= 12_500));

    let clamped_low = search_entries(&pool, ALICE_ID, None, 0).await.unwrap();
    assert_eq!(clamped_low.len(), 1); // clamp(1, 200)

    let clamped_high = search_entries(&pool, ALICE_ID, None, 10_000).await.unwrap();
    assert_eq!(clamped_high.len(), 5);
}
