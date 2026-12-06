//! Process metrics: atomic counters plus fixed-bucket histograms, rendered in
//! Prometheus text format for `/metrics` and as JSON for `/v1/stats`.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::Serialize;

pub const DEFAULT_BUCKETS: &[f64] = &[
    0.0005, 0.001, 0.0025, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];
pub const FLUSH_BUCKETS: &[f64] = &[0.001, 0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5];
pub const QUERY_BUCKETS: &[f64] = &[0.0005, 0.001, 0.0025, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0];

/// Fixed-bucket histogram. `counts[i]` counts observations at or below
/// `bounds[i]`; the last slot is the +Inf overflow.
pub struct Histogram {
    bounds: &'static [f64],
    counts: Box<[AtomicU64]>,
    sum_nanos: AtomicU64,
    total: AtomicU64,
}

impl Default for Histogram {
    fn default() -> Self {
        Histogram::new(DEFAULT_BUCKETS)
    }
}

impl Histogram {
    pub fn new(bounds: &'static [f64]) -> Histogram {
        let mut counts = Vec::with_capacity(bounds.len() + 1);
        for _ in 0..=bounds.len() {
            counts.push(AtomicU64::new(0));
        }
        Histogram {
            bounds,
            counts: counts.into_boxed_slice(),
            sum_nanos: AtomicU64::new(0),
            total: AtomicU64::new(0),
        }
    }

    pub fn observe(&self, d: Duration) {
        let secs = d.as_secs_f64();
        let idx = self.bounds.partition_point(|&b| b < secs);
        self.counts[idx].fetch_add(1, Ordering::Relaxed);
        self.sum_nanos
            .fetch_add(d.as_nanos() as u64, Ordering::Relaxed);
        self.total.fetch_add(1, Ordering::Relaxed);
    }

    pub fn count(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    pub fn mean_seconds(&self) -> f64 {
        let n = self.count();
        if n == 0 {
            0.0
        } else {
            self.sum_nanos.load(Ordering::Relaxed) as f64 / n as f64 / 1e9
        }
    }

    fn render(&self, name: &str, help: &str, out: &mut String) {
        let _ = writeln!(out, "# HELP {name} {help}");
        let _ = writeln!(out, "# TYPE {name} histogram");
        let mut cumulative = 0u64;
        for (i, bound) in self.bounds.iter().enumerate() {
            cumulative += self.counts[i].load(Ordering::Relaxed);
            let _ = writeln!(out, "{name}_bucket{{le=\"{bound}\"}} {cumulative}");
        }
        cumulative += self.counts[self.bounds.len()].load(Ordering::Relaxed);
        let _ = writeln!(out, "{name}_bucket{{le=\"+Inf\"}} {cumulative}");
        let sum = self.sum_nanos.load(Ordering::Relaxed) as f64 / 1e9;
        let _ = writeln!(out, "{name}_sum {sum:.9}");
        let _ = writeln!(out, "{name}_count {cumulative}");
    }
}

/// Every counter the service exports.
#[derive(Default)]
pub struct Metrics {
    pub started: std::sync::OnceLock<Instant>,

    pub ingest_requests: AtomicU64,
    pub ingest_points: AtomicU64,
    pub ingest_bytes: AtomicU64,
    pub ingest_invalid_points: AtomicU64,
    pub ingest_rejected_busy: AtomicU64,
    pub ingest_rejected_auth: AtomicU64,
    pub ingest_rejected_bad_request: AtomicU64,
    pub ingest_rate_limited: AtomicU64,

    pub pipeline_queue_depth: AtomicU64,
    pub pipeline_queue_capacity: AtomicU64,
    pub pipeline_batches: AtomicU64,
    pub pipeline_flush_points: AtomicU64,
    pub pipeline_dropped: AtomicU64,
    pub pipeline_wait_nanos: AtomicU64,

    pub wal_appends: AtomicU64,
    pub wal_bytes: AtomicU64,
    pub wal_syncs: AtomicU64,
    pub wal_recovered: AtomicU64,
    pub wal_size: AtomicU64,
    pub wal_segments: AtomicU64,
    pub wal_truncated: AtomicU64,

    pub store_blocks: AtomicU64,
    pub store_bytes: AtomicU64,
    pub store_points: AtomicU64,

    pub query_requests: AtomicU64,
    pub query_scanned: AtomicU64,
    pub query_matched: AtomicU64,

    pub flush_errors: AtomicU64,
    pub wal_errors: AtomicU64,

    pub ingest_latency: Histogram,
    pub http_latency: Histogram,
    pub flush_latency: Histogram,
    pub query_latency: Histogram,
    pub wal_sync_latency: Histogram,
}

impl Metrics {
    pub fn new() -> Metrics {
        let m = Metrics {
            started: std::sync::OnceLock::new(),
            ingest_latency: Histogram::new(DEFAULT_BUCKETS),
            http_latency: Histogram::new(DEFAULT_BUCKETS),
            flush_latency: Histogram::new(FLUSH_BUCKETS),
            query_latency: Histogram::new(QUERY_BUCKETS),
            wal_sync_latency: Histogram::new(DEFAULT_BUCKETS),
            ..Metrics::default()
        };
        let _ = m.started.set(Instant::now());
        m
    }

    pub fn uptime_seconds(&self) -> f64 {
        self.started
            .get()
            .map(|s| s.elapsed().as_secs_f64())
            .unwrap_or(0.0)
    }

    /// Compact JSON view used by `/v1/stats` and by benchmarks that verify
    /// accepted versus persisted counts.
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            uptime_seconds: round3(self.uptime_seconds()),
            ingest_requests: self.ingest_requests.load(Ordering::Relaxed),
            ingest_points: self.ingest_points.load(Ordering::Relaxed),
            ingest_bytes: self.ingest_bytes.load(Ordering::Relaxed),
            ingest_invalid_points: self.ingest_invalid_points.load(Ordering::Relaxed),
            rejected_busy: self.ingest_rejected_busy.load(Ordering::Relaxed),
            rejected_auth: self.ingest_rejected_auth.load(Ordering::Relaxed),
            rejected_bad_request: self.ingest_rejected_bad_request.load(Ordering::Relaxed),
            rate_limited: self.ingest_rate_limited.load(Ordering::Relaxed),
            queue_depth: self.pipeline_queue_depth.load(Ordering::Relaxed),
            queue_capacity: self.pipeline_queue_capacity.load(Ordering::Relaxed),
            batches: self.pipeline_batches.load(Ordering::Relaxed),
            flushed_points: self.pipeline_flush_points.load(Ordering::Relaxed),
            dropped: self.pipeline_dropped.load(Ordering::Relaxed),
            wal_appends: self.wal_appends.load(Ordering::Relaxed),
            wal_bytes: self.wal_bytes.load(Ordering::Relaxed),
            wal_syncs: self.wal_syncs.load(Ordering::Relaxed),
            wal_recovered: self.wal_recovered.load(Ordering::Relaxed),
            wal_size: self.wal_size.load(Ordering::Relaxed),
            wal_segments: self.wal_segments.load(Ordering::Relaxed),
            store_blocks: self.store_blocks.load(Ordering::Relaxed),
            store_bytes: self.store_bytes.load(Ordering::Relaxed),
            store_points: self.store_points.load(Ordering::Relaxed),
            query_requests: self.query_requests.load(Ordering::Relaxed),
            query_scanned: self.query_scanned.load(Ordering::Relaxed),
            query_matched: self.query_matched.load(Ordering::Relaxed),
            flush_errors: self.flush_errors.load(Ordering::Relaxed),
            wal_errors: self.wal_errors.load(Ordering::Relaxed),
            ingest_latency_ms: round3(self.ingest_latency.mean_seconds() * 1000.0),
            flush_latency_ms: round3(self.flush_latency.mean_seconds() * 1000.0),
            query_latency_ms: round3(self.query_latency.mean_seconds() * 1000.0),
        }
    }

    pub fn render_prometheus(&self) -> String {
        let mut out = String::with_capacity(4096);
        let _ = writeln!(
            out,
            "# HELP telemetryd_uptime_seconds Seconds since process start."
        );
        let _ = writeln!(out, "# TYPE telemetryd_uptime_seconds gauge");
        let _ = writeln!(
            out,
            "telemetryd_uptime_seconds {:.3}",
            self.uptime_seconds()
        );

        counter(
            &mut out,
            "telemetryd_ingest_requests_total",
            &self.ingest_requests,
        );
        counter(
            &mut out,
            "telemetryd_ingest_points_total",
            &self.ingest_points,
        );
        counter(
            &mut out,
            "telemetryd_ingest_bytes_total",
            &self.ingest_bytes,
        );
        counter(
            &mut out,
            "telemetryd_ingest_invalid_points_total",
            &self.ingest_invalid_points,
        );
        let _ = writeln!(out, "# TYPE telemetryd_ingest_rejected_total counter");
        let _ = writeln!(
            out,
            "telemetryd_ingest_rejected_total{{reason=\"busy\"}} {}",
            self.ingest_rejected_busy.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            out,
            "telemetryd_ingest_rejected_total{{reason=\"auth\"}} {}",
            self.ingest_rejected_auth.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            out,
            "telemetryd_ingest_rejected_total{{reason=\"bad_request\"}} {}",
            self.ingest_rejected_bad_request.load(Ordering::Relaxed)
        );
        let _ = writeln!(
            out,
            "telemetryd_ingest_rejected_total{{reason=\"rate_limited\"}} {}",
            self.ingest_rate_limited.load(Ordering::Relaxed)
        );

        gauge(
            &mut out,
            "telemetryd_pipeline_queue_depth",
            &self.pipeline_queue_depth,
        );
        gauge(
            &mut out,
            "telemetryd_pipeline_queue_capacity",
            &self.pipeline_queue_capacity,
        );
        counter(
            &mut out,
            "telemetryd_pipeline_batches_total",
            &self.pipeline_batches,
        );
        counter(
            &mut out,
            "telemetryd_pipeline_flush_points_total",
            &self.pipeline_flush_points,
        );
        counter(
            &mut out,
            "telemetryd_pipeline_dropped_total",
            &self.pipeline_dropped,
        );
        let _ = writeln!(
            out,
            "# TYPE telemetryd_pipeline_submit_wait_seconds_total counter\ntelemetryd_pipeline_submit_wait_seconds_total {:.6}",
            self.pipeline_wait_nanos.load(Ordering::Relaxed) as f64 / 1e9
        );

        counter(&mut out, "telemetryd_wal_appends_total", &self.wal_appends);
        counter(&mut out, "telemetryd_wal_bytes_total", &self.wal_bytes);
        counter(&mut out, "telemetryd_wal_syncs_total", &self.wal_syncs);
        counter(
            &mut out,
            "telemetryd_wal_recovered_records_total",
            &self.wal_recovered,
        );
        counter(
            &mut out,
            "telemetryd_wal_truncated_segments_total",
            &self.wal_truncated,
        );
        counter(&mut out, "telemetryd_wal_errors_total", &self.wal_errors);
        gauge(&mut out, "telemetryd_wal_size_bytes", &self.wal_size);
        gauge(&mut out, "telemetryd_wal_segments", &self.wal_segments);

        counter(
            &mut out,
            "telemetryd_storage_blocks_total",
            &self.store_blocks,
        );
        counter(
            &mut out,
            "telemetryd_storage_bytes_total",
            &self.store_bytes,
        );
        counter(
            &mut out,
            "telemetryd_storage_points_total",
            &self.store_points,
        );
        counter(
            &mut out,
            "telemetryd_flush_errors_total",
            &self.flush_errors,
        );

        counter(
            &mut out,
            "telemetryd_query_requests_total",
            &self.query_requests,
        );
        counter(
            &mut out,
            "telemetryd_query_scanned_points_total",
            &self.query_scanned,
        );
        counter(
            &mut out,
            "telemetryd_query_matched_points_total",
            &self.query_matched,
        );

        self.ingest_latency.render(
            "telemetryd_ingest_duration_seconds",
            "Decode, validate and enqueue time.",
            &mut out,
        );
        self.flush_latency.render(
            "telemetryd_flush_duration_seconds",
            "Encode and persist one batch.",
            &mut out,
        );
        self.http_latency.render(
            "telemetryd_http_request_duration_seconds",
            "Total handler time per HTTP request.",
            &mut out,
        );
        self.query_latency.render(
            "telemetryd_query_duration_seconds",
            "Query wall time.",
            &mut out,
        );
        self.wal_sync_latency.render(
            "telemetryd_wal_sync_duration_seconds",
            "Time spent fsyncing the WAL.",
            &mut out,
        );
        out
    }
}

fn counter(out: &mut String, name: &str, value: &AtomicU64) {
    let _ = writeln!(out, "# TYPE {name} counter");
    let _ = writeln!(out, "{name} {}", value.load(Ordering::Relaxed));
}

fn gauge(out: &mut String, name: &str, value: &AtomicU64) {
    let _ = writeln!(out, "# TYPE {name} gauge");
    let _ = writeln!(out, "{name} {}", value.load(Ordering::Relaxed));
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// JSON projection of [`Metrics`].
#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub uptime_seconds: f64,
    pub ingest_requests: u64,
    pub ingest_points: u64,
    pub ingest_bytes: u64,
    pub ingest_invalid_points: u64,
    pub rejected_busy: u64,
    pub rejected_auth: u64,
    pub rejected_bad_request: u64,
    pub rate_limited: u64,
    pub queue_depth: u64,
    pub queue_capacity: u64,
    pub batches: u64,
    pub flushed_points: u64,
    pub dropped: u64,
    pub wal_appends: u64,
    pub wal_bytes: u64,
    pub wal_syncs: u64,
    pub wal_recovered: u64,
    pub wal_size: u64,
    pub wal_segments: u64,
    pub store_blocks: u64,
    pub store_bytes: u64,
    pub store_points: u64,
    pub query_requests: u64,
    pub query_scanned: u64,
    pub query_matched: u64,
    pub flush_errors: u64,
    pub wal_errors: u64,
    pub ingest_latency_ms: f64,
    pub flush_latency_ms: f64,
    pub query_latency_ms: f64,
}
