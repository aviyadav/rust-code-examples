use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Debug, Serialize)]
pub struct Account {
    pub id: Uuid,
    pub owner_email: String,
    pub balance_cents: i64,
    // TIMESTAMPTZ without NOT NULL -> must be Option, or compilation fails.
    pub frozen_at: Option<DateTime<Utc>>,
}

#[derive(Debug, FromRow, Serialize)]
pub struct LedgerEntry {
    pub id: Uuid,
    pub account_id: Uuid,
    pub amount_cents: i64,
    pub reference_code: String,
}
