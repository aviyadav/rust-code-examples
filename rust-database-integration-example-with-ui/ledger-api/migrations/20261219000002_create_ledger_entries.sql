CREATE TABLE IF NOT EXISTS ledger_entries (
    id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    account_id     UUID NOT NULL REFERENCES accounts (id),
    amount_cents   BIGINT NOT NULL,
    reference_code TEXT NOT NULL,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- Supports: WHERE account_id = $1 ... ORDER BY created_at DESC LIMIT $n
CREATE INDEX IF NOT EXISTS ledger_entries_account_created_at_idx
    ON ledger_entries (account_id, created_at DESC);
