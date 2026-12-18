-- IF NOT EXISTS keeps `cargo run -- migrate` safe even if the schema was
-- first applied manually via psql (bootstrap path, see setup instructions).
CREATE TABLE IF NOT EXISTS accounts (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),  -- PostgreSQL 13+
    owner_email   TEXT NOT NULL UNIQUE,
    balance_cents BIGINT NOT NULL DEFAULT 0 CHECK (balance_cents >= 0),
    frozen_at     TIMESTAMPTZ,                                 -- nullable -> Option<DateTime<Utc>>
    created_at    TIMESTAMPTZ NOT NULL DEFAULT now()
);
