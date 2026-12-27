mod blocking;
mod db;
mod error;
mod handlers;
mod http_client;
mod middleware;
mod models;
mod state;

use axum::{
    Router,
    routing::{get, post},
};

use state::AppState;
use std::env;
use tower_http::trace::TraceLayer;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let _ = blocking::run_blocking(dotenvy::dotenv).await;
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let database_url = env::var("DATABASE_URL")?;
    let pool = db::create_pool(&database_url).await?;
    let http = http_client::create_client()?;
    let state = AppState { db: pool, http };
    let cors = middleware::cors_layer()?;
    let app = Router::new()
        .route("/api/health", get(health_check))
        .route(
            "/api/users",
            get(handlers::list_users).post(handlers::create_user),
        )
        .route(
            "/api/users/{id}",
            get(handlers::get_user)
                .put(handlers::update_user)
                .delete(handlers::delete_user),
        )
        .with_state(state)
        .layer(cors)
        .layer(middleware::body_limit_layer())
        .layer(TraceLayer::new_for_http());
    let host = env::var("APP_HOST").unwrap_or_else(|_| "0.0.0.0".to_string());
    let port = env::var("APP_PORT").unwrap_or_else(|_| "3000".to_string());
    let address = format!("{}:{}", host, port);
    let listener = tokio::net::TcpListener::bind(&address).await?;
    tracing::info!(address = %address, "Server listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn health_check() -> &'static str {
    "OK"
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("Shutdown signal received");
}
