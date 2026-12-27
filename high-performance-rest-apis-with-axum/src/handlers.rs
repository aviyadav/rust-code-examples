use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
};

use crate::{
    error::AppError,
    models::{CreateUserRequest, UpdateUserRequest, User},
    state::AppState,
};
use serde::Deserialize;
use sqlx::Error;
use uuid::Uuid;

#[derive(Deserialize)]
pub struct Pagination {
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

// CREATE USER
pub async fn create_user(
    State(state): State<AppState>,
    Json(payload): Json<CreateUserRequest>,
) -> Result<(StatusCode, Json<User>), AppError> {
    let name = payload.name.trim();
    let email = payload.email.trim();

    if name.is_empty() || email.is_empty() {
        return Err(AppError::BadRequest(
            "Name and email are required".to_string(),
        ));
    }

    let id = Uuid::new_v4();
    tracing::info!(user_id = %id, name = %name, email = %email, "Creating user");
    let result = sqlx::query_as::<_, User>(
        r#"
        INSERT INTO users (id, name, email)
        VALUES ($1, $2, $3)
        RETURNING id, name, email, created_at
        "#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .fetch_one(&state.db)
    .await;

    match result {
        Ok(user) => {
            tracing::info!(user_id = %user.id, "User created");
            Ok((StatusCode::CREATED, Json(user)))
        }
        Err(Error::Database(db_error)) if db_error.is_unique_violation() => Err(AppError::Conflict),
        Err(error) => Err(AppError::Database(error)),
    }
}

// GET ALL USERS
pub async fn list_users(
    State(state): State<AppState>,
    Query(params): Query<Pagination>,
) -> Result<Json<Vec<User>>, AppError> {
    let limit = params.limit.unwrap_or(20).clamp(1, 100);
    let offset = params.offset.unwrap_or(0).max(0);
    tracing::info!(limit, offset, "Listing users");
    let users = sqlx::query_as::<_, User>(
        r#"
        SELECT id, name, email, created_at
        FROM users
        ORDER BY created_at DESC, id DESC
        LIMIT $1 OFFSET $2
        "#,
    )
    .bind(limit)
    .bind(offset)
    .fetch_all(&state.db)
    .await
    .map_err(AppError::Database)?;
    Ok(Json(users))
}

// GET USER BY ID
pub async fn get_user(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<User>, AppError> {
    tracing::info!(user_id = %id, "Fetching user");
    let user = sqlx::query_as::<_, User>(
        r#"
        SELECT id, name, email, created_at
        FROM users
        WHERE id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(&state.db)
    .await
    .map_err(AppError::Database)?
    .ok_or(AppError::NotFound)?;
    Ok(Json(user))
}

// UPDATE USER
pub async fn update_user(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
    Json(payload): Json<UpdateUserRequest>,
) -> Result<Json<User>, AppError> {
    let name = payload.name.trim();
    let email = payload.email.trim();
    if name.is_empty() || email.is_empty() {
        return Err(AppError::BadRequest(
            "Name and email are required".to_string(),
        ));
    }
    tracing::info!(user_id = %id, "Updating user");
    let result = sqlx::query_as::<_, User>(
        r#"
        UPDATE users
        SET name = $1, email = $2
        WHERE id = $3
        RETURNING id, name, email, created_at
        "#,
    )
    .bind(name)
    .bind(email)
    .bind(id)
    .fetch_optional(&state.db)
    .await;
    match result {
        Ok(Some(user)) => {
            tracing::info!(user_id = %user.id, "User updated");
            Ok(Json(user))
        }
        Ok(None) => Err(AppError::NotFound),
        Err(Error::Database(db_error)) if db_error.is_unique_violation() => Err(AppError::Conflict),
        Err(error) => Err(AppError::Database(error)),
    }
}

// DELETE USER
pub async fn delete_user(
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<StatusCode, AppError> {
    tracing::info!(user_id = %id, "Deleting user");
    let result = sqlx::query("DELETE FROM users WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await
        .map_err(AppError::Database)?;
    if result.rows_affected() == 0 {
        return Err(AppError::NotFound);
    }
    tracing::info!(user_id = %id, "User deleted");
    Ok(StatusCode::NO_CONTENT)
}
