use ledger_api::{api, db, seed};
use std::env;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,sqlx=warn")),
        )
        .init();

    let command = env::args().nth(1).unwrap_or_else(|| "serve".to_string());
    if !matches!(command.as_str(), "serve" | "migrate" | "seed") {
        eprintln!("usage: cargo run -- [serve|migrate|seed]");
        std::process::exit(2);
    }

    let database_url =
        env::var("DATABASE_URL").expect("DATABASE_URL must be set (copy .env.example to .env)");
    let max_connections: u32 = env::var("POOL_MAX_CONNECTIONS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10);
    let pgbouncer_tx = env::var("PGBOUNCER_TX_POOLING")
        .map(|v| matches!(v.as_str(), "1" | "true" | "yes"))
        .unwrap_or(false);
    let port: u16 = env::var("PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8080);

    let pool = db::create_pg_pool(&database_url, max_connections, pgbouncer_tx).await?;

    match command.as_str() {
        "migrate" => {
            db::run_migrations(&pool).await?;
            tracing::info!("migrations up to date");
        }
        "seed" => {
            db::run_migrations(&pool).await?;
            seed::seed(&pool).await?;
        }
        _ => api::serve(pool, port).await?, // "serve"
    }
    Ok(())
}
