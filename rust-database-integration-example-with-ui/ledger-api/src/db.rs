use sqlx::PgPool;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::str::FromStr;
use std::time::Duration;

pub async fn create_pg_pool(
    database_url: &str,
    max_connections: u32,
    using_pgbouncer_tx_pool: bool,
) -> Result<PgPool, sqlx::Error> {
    let mut connect_opts = PgConnectOptions::from_str(database_url)?.application_name("ledger-api");

    // Critical behind PgBouncer in transaction pooling mode: disables
    // client-side prepared statement caching so statements do not collide
    // across multiplexed backend connections ("sqlx_s_1 does not exist").
    // (PgBouncer 1.21+ protocol-level prepared statements are the alternative.)
    if using_pgbouncer_tx_pool {
        connect_opts = connect_opts.statement_cache_capacity(0);
    }

    PgPoolOptions::new()
        // Keep bounded across ALL replicas: replicas * max_connections < DB max_connections.
        .max_connections(max_connections)
        // Small warm floor without holding idle connections unnecessarily.
        .min_connections(2)
        // Fail fast under saturation (default is 30s!) so the HTTP layer can
        // return 503 cleanly instead of piling up sockets, memory and retries.
        .acquire_timeout(Duration::from_secs(3))
        // Close idle connections before NAT gateways/firewalls silently drop them.
        .idle_timeout(Duration::from_secs(300))
        // Recycle connections periodically for clean failover and memory hygiene.
        .max_lifetime(Duration::from_secs(1800))
        .connect_with(connect_opts)
        .await
}

/// Dedicated migration entry point (article §5: run migrations as a separate
/// pre-deployment step, not inside every replica's startup path).
pub async fn run_migrations(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    sqlx::migrate!("./migrations").run(pool).await
}
