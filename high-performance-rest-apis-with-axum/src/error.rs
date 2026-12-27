use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};

use serde::Serialize;
use sqlx::Error;

#[derive(Serialize)]
pub struct ErrorResponse {
    pub success: bool,
    pub message: String,
}

pub enum AppError {
    Database(Error),
    NotFound,
    BadRequest(String),
    Conflict,
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let (status, message) = match self {
            AppError::Database(error) => {
                tracing::error!(error = ?error, "Database error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Internal server error".to_string(),
                )
            }

            AppError::NotFound => (StatusCode::NOT_FOUND, "Resource not found".to_string()),

            AppError::BadRequest(message) => (StatusCode::BAD_REQUEST, message),

            AppError::Conflict => (StatusCode::CONFLICT, "Resource already exists".to_string()),
        };

        let body = ErrorResponse {
            success: false,
            message,
        };
        (status, Json(body)).into_response()
    }
}
