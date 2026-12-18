use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;

use crate::{
    accounts, entries,
    models::{Account, LedgerEntry},
    transfers::{TransferError, transfer_funds},
};

pub fn router(pool: PgPool) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/accounts", get(list_accounts))
        .route("/accounts/{id}", get(get_account))
        .route("/accounts/{id}/entries", get(get_entries))
        .route("/transfers", post(create_transfer))
        .with_state(pool)
}

pub async fn serve(pool: PgPool, port: u16) -> std::io::Result<()> {
    let app = router(pool);
    let addr = std::net::SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!("ledger-api listening on http://{addr}");
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
            tracing::info!("shutdown signal received");
        })
        .await
}

// ---------- handlers ----------

async fn health(State(pool): State<PgPool>) -> Result<&'static str, ApiError> {
    sqlx::query("SELECT 1").execute(&pool).await?;
    Ok("ok")
}

async fn list_accounts(State(pool): State<PgPool>) -> Result<Json<Vec<Account>>, ApiError> {
    Ok(Json(accounts::list_accounts(&pool).await?))
}

async fn get_account(
    State(pool): State<PgPool>,
    Path(id): Path<Uuid>,
) -> Result<Json<Account>, ApiError> {
    let account = accounts::find_account(&pool, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(account))
}

#[derive(Debug, Deserialize)]
struct EntriesQuery {
    min_amount_cents: Option<i64>,
    limit: Option<i64>,
}

async fn get_entries(
    State(pool): State<PgPool>,
    Path(id): Path<Uuid>,
    Query(q): Query<EntriesQuery>,
) -> Result<Json<Vec<LedgerEntry>>, ApiError> {
    let rows =
        entries::search_entries(&pool, id, q.min_amount_cents, q.limit.unwrap_or(50)).await?;
    Ok(Json(rows))
}

#[derive(Debug, Deserialize)]
struct TransferRequest {
    from_account_id: Uuid,
    to_account_id: Uuid,
    amount_cents: i64,
    idempotency_key: String,
}

async fn create_transfer(
    State(pool): State<PgPool>,
    Json(req): Json<TransferRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    if req.idempotency_key.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "idempotency_key must not be empty".into(),
        ));
    }
    transfer_funds(
        &pool,
        req.from_account_id,
        req.to_account_id,
        req.amount_cents,
        &req.idempotency_key,
    )
    .await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "status": "committed", "idempotency_key": req.idempotency_key })),
    ))
}

// ---------- error mapping ----------

#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    #[error("account not found")]
    NotFound,
    #[error("{0}")]
    BadRequest(String),
    #[error(transparent)]
    Transfer(#[from] TransferError),
    #[error(transparent)]
    Db(#[from] sqlx::Error),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, message) = match &self {
            Self::NotFound => (StatusCode::NOT_FOUND, self.to_string()),
            Self::BadRequest(_) => (StatusCode::BAD_REQUEST, self.to_string()),
            Self::Transfer(TransferError::InvalidAmount | TransferError::SameAccount) => {
                (StatusCode::BAD_REQUEST, self.to_string())
            }
            Self::Transfer(TransferError::AccountNotFound(_)) => {
                (StatusCode::NOT_FOUND, self.to_string())
            }
            Self::Transfer(TransferError::InsufficientFunds) => {
                (StatusCode::UNPROCESSABLE_ENTITY, self.to_string())
            }
            Self::Transfer(TransferError::Database(e)) => Self::db_status(e, &self),
            Self::Db(e) => Self::db_status(e, &self),
        };
        (status, Json(json!({ "error": message }))).into_response()
    }
}

impl ApiError {
    fn db_status(e: &sqlx::Error, full: &Self) -> (StatusCode, String) {
        match e {
            // Fail-fast acquire_timeout -> clean 503 instead of hung requests.
            sqlx::Error::PoolTimedOut => (
                StatusCode::SERVICE_UNAVAILABLE,
                "database busy: no pool connection available within acquire_timeout".into(),
            ),
            // UNIQUE violation on transfers.idempotency_key -> retry detected.
            sqlx::Error::Database(db) if db.code().as_deref() == Some("23505") => (
                StatusCode::CONFLICT,
                "duplicate idempotency_key: this transfer was already processed".into(),
            ),
            _ => {
                tracing::error!(error = %full, "unexpected database error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal server error".into(),
                )
            }
        }
    }
}
