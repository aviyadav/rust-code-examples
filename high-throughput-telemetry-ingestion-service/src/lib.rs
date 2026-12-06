//! High-throughput telemetry ingestion service.
//!
//! Pipeline: HTTP ingest -> validation -> bounded queue -> WAL (durability) ->
//! batched columnar blocks (storage) -> query API.
//!
//! The crate is split so the hot path stays inspectable:
//! * [`codec`]   - columnar batch encoding shared by the WAL and block files
//! * [`wal`]     - crash-safe append log with group commit
//! * [`store`]   - immutable compressed blocks plus a JSONL index
//! * [`pipeline`]- bounded queue, writer thread, time/size based batcher
//! * [`query`]   - filtered scans and aggregation over blocks

pub mod checksum;
pub mod cli;
pub mod client;
pub mod codec;
pub mod config;
pub mod http;
pub mod metrics;
pub mod model;
pub mod pipeline;
pub mod query;
pub mod queue;
pub mod ratelimit;
pub mod service;
pub mod store;
pub mod timeutil;
pub mod wal;
pub mod workload;

pub use config::Config;
pub use model::{Kind, Point};

/// Crate version, reported by `/v1/version` and the CLI.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
