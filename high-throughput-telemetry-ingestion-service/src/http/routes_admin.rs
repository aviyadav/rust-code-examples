//! Operational endpoints: `/v1/stats`, `/v1/version`, and the service index.

use std::sync::Arc;

use serde::Serialize;

use super::routes::Reply;
use crate::metrics::Snapshot;
use crate::service::Service;
use crate::store::StoreStats;

#[derive(Serialize)]
struct RecoveryView {
    resumed_from: u64,
    records: u64,
    points: u64,
    torn_tail: bool,
}

#[derive(Serialize)]
struct StatsResponse {
    version: &'static str,
    uptime_seconds: f64,
    ingest: Snapshot,
    store: StoreStats,
    recovery: RecoveryView,
    queue_depth: usize,
    queue_capacity: usize,
    wal_enabled: bool,
    data_dir: String,
}

/// `/v1/stats` - the machine-readable view used by benchmarks to prove that
/// accepted points actually reached disk.
pub fn stats(service: &Arc<Service>) -> Reply {
    let body = StatsResponse {
        version: crate::version(),
        uptime_seconds: service.metrics.uptime_seconds(),
        ingest: service.metrics.snapshot(),
        store: service.store.stats(),
        recovery: RecoveryView {
            resumed_from: service.recovery.resumed_from,
            records: service.recovery.records,
            points: service.recovery.points,
            torn_tail: service.recovery.torn_tail,
        },
        queue_depth: service.pipeline.queue_depth(),
        queue_capacity: service.config.pipeline.queue_size,
        wal_enabled: service.config.wal.enabled,
        data_dir: service.config.data_dir.clone(),
    };
    Reply::json(200, &body)
}

#[derive(Serialize)]
struct VersionResponse {
    service: &'static str,
    version: &'static str,
    api: &'static str,
}

pub fn version(_service: &Arc<Service>) -> Reply {
    Reply::json(
        200,
        &VersionResponse {
            service: "telemetryd",
            version: crate::version(),
            api: "v1",
        },
    )
}

#[derive(Serialize)]
struct Endpoint {
    method: &'static str,
    path: &'static str,
    purpose: &'static str,
}

#[derive(Serialize)]
struct IndexResponse {
    service: &'static str,
    version: &'static str,
    endpoints: Vec<Endpoint>,
}

pub fn index(_service: &Arc<Service>) -> Reply {
    let endpoints = vec![
        Endpoint {
            method: "POST",
            path: "/v1/ingest",
            purpose: "accept a batch of points (JSON envelope or bare array)",
        },
        Endpoint {
            method: "POST",
            path: "/v1/flush",
            purpose: "flush pending points to blocks and wait for durability",
        },
        Endpoint {
            method: "GET",
            path: "/v1/query",
            purpose: "filter, aggregate and page through stored points",
        },
        Endpoint {
            method: "GET",
            path: "/v1/stats",
            purpose: "counters, queue depth, store size and recovery summary",
        },
        Endpoint {
            method: "GET",
            path: "/metrics",
            purpose: "Prometheus text exposition of service metrics",
        },
        Endpoint {
            method: "GET",
            path: "/healthz",
            purpose: "liveness probe",
        },
        Endpoint {
            method: "GET",
            path: "/readyz",
            purpose: "readiness probe",
        },
        Endpoint {
            method: "GET",
            path: "/v1/version",
            purpose: "service and API version",
        },
    ];
    Reply::json(
        200,
        &IndexResponse {
            service: "telemetryd",
            version: crate::version(),
            endpoints,
        },
    )
}
