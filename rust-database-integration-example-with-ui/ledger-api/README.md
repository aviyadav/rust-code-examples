# Ledger API

A small Rust + Axum + SQLx REST service for moving money between accounts and
recording ledger entries, backed by PostgreSQL.

The service is intentionally narrow so it can demonstrate production-oriented
SQLx patterns: compile-time checked queries, migrations as a separate deployment
step, bounded connection pools, dynamic parameterized search, atomic transfers,
rollback-on-drop, idempotency, and isolated async database tests.

## Background: concurrency context from the article

The accompanying article in [`rust-sql-ex.md`](./rust-sql-ex.md) — *Running SQL
Concurrently Across Three DuckDB Servers with Quack* — explores what happens when
many SQL statements run at the same time:

- A coordinator fans statements out concurrently and gathers results and timings.
- Concurrent reads see a consistent snapshot of committed transactions; they never
  observe a half-finished individual write or a result that changes mid-scan.
- Independent statements are separate autocommit transactions: there is no
  distributed transaction, so partial success is possible and successful
  statements are not rolled back.
- Quack itself is experimental and explicitly not intended for production.

This project applies those same concurrency and consistency questions to a
PostgreSQL-backed ledger. It is **not** a DuckDB/Quack cluster; PostgreSQL
provides the ACID transactions, row locking, and snapshot isolation:

- **Atomic transfers:** inserting the transfer row and updating both balances
  happen in one transaction. Any error (or a dropped future) rolls the whole
  operation back, so there are no partial writes.
- **Concurrent opposite transfers:** rows are locked in deterministic UUID order,
  preventing the `A -> B` / `B -> A` deadlock (`40P01`). Covered by an async test.
- **Consistent reads:** PostgreSQL MVCC means a `SELECT` scans a stable snapshot.
- **Retry safety:** a `UNIQUE` constraint on `transfers.idempotency_key` turns a
  network retry into a `23505` conflict (`409`) instead of a double-spend.
- **Bounded concurrency:** the pool has a max connection budget and a short
  `acquire_timeout`, returning `503` under saturation instead of piling up work.

## Project layout

```text
src/
├── main.rs       # CLI: serve | migrate | seed
├── db.rs         # Pool configuration, PgBouncer support, migrations
├── api.rs        # Axum routes, request validation, HTTP error mapping
├── accounts.rs   # Compile-time checked account queries
├── entries.rs    # Dynamic QueryBuilder search (parameterized, bounded)
├── transfers.rs  # Transactional transfer with row locks + idempotency
├── models.rs     # Account / LedgerEntry row types
└── seed.rs       # Idempotent demo data (Alice, Bob, Carol)
migrations/       # SQL schema applied by sqlx::migrate!
tests/ledger.rs   # #[sqlx::test] integration tests
```

## API endpoints

| Method | Path                         | Description                                      |
|--------|------------------------------|--------------------------------------------------|
| GET    | `/health`                    | Checks database connectivity (`SELECT 1`)        |
| GET    | `/accounts`                  | Lists accounts (bounded to 100)                  |
| GET    | `/accounts/{id}`             | Fetches one account (`404` if missing)           |
| GET    | `/accounts/{id}/entries`     | Ledger entries; `min_amount_cents`, `limit` (clamped 1–200) |
| POST   | `/transfers`                 | Atomic transfer with required `idempotency_key`  |

Environment variables are read from `.env` (see `.env.example`):
`DATABASE_URL`, `POOL_MAX_CONNECTIONS`, `PGBOUNCER_TX_POOLING`, `PORT`, `RUST_LOG`.

## Setup & run

### 1. Create the database (adjust user/password to your local setup):
```bash
psql -U postgres -h localhost -c "CREATE DATABASE ledger;"
```

### 2. Configure environment:
```bash
cp .env.example .env    # then edit DATABASE_URL credentials
```

### 3. Apply the schema before the first build. This matters: `sqlx::query!` verifies against the live schema at compile time, so the tables must already exist. Two options:

```bash
# Option A (recommended): sqlx-cli — no project compilation needed
cargo install sqlx-cli --no-default-features --features rustls,postgres
cargo sqlx migrate run


# Option B (no sqlx-cli): apply via psql; `cargo run -- migrate` later records
# the versions safely because migrations use IF NOT EXISTS.
psql "postgres://postgres:postgres@localhost:5432/ledger" -v ON_ERROR_STOP=1 \
  -f migrations/20261219000001_create_accounts.sql \
  -f migrations/20261219000002_create_ledger_entries.sql \
  -f migrations/20261219000003_create_transfers.sql
```

### 4. Build, seed, serve:

```bash
cargo build            # macros check every query against your local schema
cargo run -- migrate   # records migrations in _sqlx_migrations (no-op if Option A)
cargo run -- seed      # initializes 3 accounts + 10 ledger entries (idempotent)
cargo run -- serve     # or just: cargo run
```

### 5. Try the API (seeded IDs: Alice 1111…, Bob 2222…, Carol 3333…):

```bash
curl -s http://localhost:8080/health
curl -s http://localhost:8080/accounts | jq

# Nullable frozen_at -> null for Alice, timestamp for Carol
curl -s http://localhost:8080/accounts/33333333-3333-3333-3333-333333333333 | jq

# Dynamic QueryBuilder search: optional filter + clamped LIMIT
curl -s "http://localhost:8080/accounts/11111111-1111-1111-1111-111111111111/entries?min_amount_cents=10000&limit=5" | jq

# Insufficient funds: Bob (25_000) tries to send 50_000 -> 422, rollback on drop
curl -i -X POST http://localhost:8080/transfers -H 'Content-Type: application/json' -d '{
  "from_account_id": "22222222-2222-2222-2222-222222222222",
  "to_account_id":   "11111111-1111-1111-1111-111111111111",
  "amount_cents": 50000, "idempotency_key": "demo-001" }'

# Happy path: Alice -> Bob 50_000 -> 201; Alice=50000, Bob=75000
curl -i -X POST http://localhost:8080/transfers -H 'Content-Type: application/json' -d '{
  "from_account_id": "11111111-1111-1111-1111-111111111111",
  "to_account_id":   "22222222-2222-2222-2222-222222222222",
  "amount_cents": 50000, "idempotency_key": "demo-002" }'

# Repeat the exact same request -> 409 (UNIQUE idempotency_key, no double-spend)
```

### 6. Run the tests — `#[sqlx::test]` creates isolated temporary databases on your local server, runs migrations, and cleans up (no Docker):

```bash
cargo test
# If DATABASE_URL isn't picked up from .env in your shell:
# DATABASE_URL=postgres://postgres:postgres@localhost:5432/ledger cargo test
```

### 7. Offline CI/Docker-style builds (optional locally):

```bash
cargo sqlx prepare              # generates .sqlx/ — commit it to Git
SQLX_OFFLINE=true cargo build --release   # no database needed at compile time
cargo sqlx prepare --check      # add to CI to catch a stale query cache
```
