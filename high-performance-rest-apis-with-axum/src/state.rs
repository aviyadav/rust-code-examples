use reqwest::Client;
use sqlx::PgPool;

#[derive(Clone)]
pub struct AppState {
    pub db: PgPool,
    /// Shared HTTP client; clone this handle for outbound requests instead of
    /// creating a new client per request. No route makes outbound calls yet,
    /// so silence dead-code until the first one is added.
    #[allow(dead_code)]
    pub http: Client,
}
