CREATE TABLE IF NOT EXISTS transfers (
    id              UUID PRIMARY KEY,
    from_account_id UUID NOT NULL REFERENCES accounts (id),
    to_account_id   UUID NOT NULL REFERENCES accounts (id),
    amount_cents    BIGINT NOT NULL CHECK (amount_cents > 0),
    -- Database-enforced idempotency: network retries cannot double-spend.
    idempotency_key TEXT NOT NULL UNIQUE,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (from_account_id <> to_account_id)
);
