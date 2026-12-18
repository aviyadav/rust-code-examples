# Ledger UI (Bun)

Web UI + small backend for the example in
`rust-corner/ledger-api`. It talks to the same PostgreSQL database and runs the
same migrations, so the Rust service and this UI can point at the same DB.

## Full operation cycle

1. **Migration** — `POST /api/migrations` applies `migrations/*.sql` (copied from
   `ledger-api`) and records them in `schema_migrations`. Existing schema from
   `ledger-api` is safe because the SQL uses `IF NOT EXISTS`.
2. **Account creation** — `POST /api/accounts` creates an account (optional
   opening balance adds an `OPENING-DEPOSIT` ledger entry).
3. **Adding data** — `POST /api/accounts/:id/entries` adds ledger entries;
   `GET /api/accounts/:id/entries` filters by `min_amount_cents` and `limit`
   (clamped 1–200).
4. **Transfers** — `POST /api/transfers` moves funds atomically with
   deterministic row locks and `idempotency_key` uniqueness (`409` on retry,
   `422` on insufficient funds), matching `ledger-api`.
5. **Seed** — `POST /api/seed` inserts the same idempotent demo data (Alice,
   Bob, Carol).

## UI flow (end to end)

Open http://localhost:3000 after `bun run start`. The header badge shows DB
health.

1. **Run migrations.** Click **Run migrations**. It reads the sorted
   `migrations/*.sql` files, skips versions already in `schema_migrations`, and
   applies the rest in one transaction per file. The button reads
   `(N pending)` when work remains and `(up to date)` otherwise; clicking it when
   up to date just reports that. Because the SQL uses `IF NOT EXISTS`, a DB
   already migrated by `ledger-api` is safe.
2. **Seed demo data (optional).** **Seed demo data** inserts Alice, Bob, Carol
   and 10 ledger entries with fixed IDs; re-running is a no-op and never resets
   balances.
3. **Create an account.** Fill **Owner email** and **Opening balance (cents)**,
   optionally tick **Frozen**, then **Create account**. The account appears in
   **Accounts**; a non-zero opening balance also writes an
   `OPENING-DEPOSIT` ledger entry. Duplicate emails return `409`.
4. **Inspect an account.** Click a row in **Accounts** to select it. Its entries
   load in the **Entries** panel, newest first.
5. **Add ledger data.** In the selected account's panel, set **Min amount
   (cents)** / **Limit** and click **Filter** to narrow the list (limit is
   clamped 1–200), or submit **Add ledger entry** with an amount and reference
   code. Entries are records only; they do not change the account balance.
6. **Transfer funds.** Pick **From** and **To** accounts, enter **Amount
   (cents)** and an **Idempotency key** (pre-filled, regenerated after each
   success), then **Send transfer**. On success balances update atomically and
   the transfer appears in **Recent transfers**. Errors show in a toast:
   insufficient funds `422`, duplicate idempotency key `409`, same account or
   non-positive amount `400`, missing account `404`.
7. **Verify.** Account balances in the left table reflect the transfer, entries
   for the selected account show their timestamps, and **Recent transfers**
   lists the committed transfer.

The same flow works from the API with `curl` against `/api/migrations`,
`/api/accounts`, `/api/accounts/:id/entries`, `/api/transfers`, and
`/api/seed`.

## Run

```bash
bun install
# .env is auto-loaded; defaults to postgres://postgres:postgres@localhost:5432/ledger
cp .env.example .env   # optional
bun run start          # http://localhost:3000
bun test               # integration test (needs the local Postgres)
```

## Files

- `src/server.ts` — Bun.serve routes, SQL, migrations, transfer transaction
- `src/frontend.ts` / `src/style.css` / `index.html` — vanilla TS UI
- `migrations/` — SQL copied from `rust-corner/ledger-api/migrations`
- `src/db.ts` — `Bun.sql` pool
