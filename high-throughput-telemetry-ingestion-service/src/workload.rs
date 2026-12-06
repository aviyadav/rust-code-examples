//! Deterministic synthetic telemetry used by the benchmarks, the load
//! generator and the examples.
//!
//! Shapes mirror real agent traffic: a few hot metric names with host/region
//! attributes, logs weighted towards info, and spans that form traces with a
//! parent/child relationship.

use crate::model::{Kind, Point};
use crate::timeutil::now_nanos;

/// Which signal a generator produces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Workload {
    Metric,
    Log,
    Span,
}

impl Workload {
    pub fn parse(raw: &str) -> Result<Workload, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "metric" | "metrics" => Ok(Workload::Metric),
            "log" | "logs" => Ok(Workload::Log),
            "span" | "spans" | "trace" | "traces" => Ok(Workload::Span),
            other => Err(format!(
                "unknown workload {other:?} (use metric, log or span)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Workload::Metric => "metric",
            Workload::Log => "log",
            Workload::Span => "span",
        }
    }
}

const METRIC_NAMES: [&str; 6] = [
    "cpu.usage",
    "mem.used.bytes",
    "http.requests",
    "http.latency.ms",
    "disk.io.ops",
    "queue.depth",
];
const SERVICES: [&str; 4] = ["checkout", "cart", "auth", "search"];
const REGIONS: [&str; 3] = ["eu-west-1", "us-east-1", "ap-south-1"];
const ROUTES: [&str; 4] = ["GET /cart", "POST /checkout", "GET /search", "POST /login"];

/// Sequence-driven generator with a tiny xorshift for value jitter.
pub struct Generator {
    kind: Workload,
    tenant: String,
    seq: u64,
    rng: u64,
    hosts: usize,
}

impl Generator {
    pub fn new(kind: Workload, tenant: impl Into<String>) -> Generator {
        Generator {
            kind,
            tenant: tenant.into(),
            seq: 0,
            rng: 0x9E37_79B9_7F4A_7C15,
            hosts: 8,
        }
    }

    pub fn with_hosts(mut self, hosts: usize) -> Generator {
        self.hosts = hosts.max(1);
        self
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x
    }

    /// Produce `n` points with timestamps around `now`.
    pub fn batch(&mut self, n: usize) -> Vec<Point> {
        let now = now_nanos();
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            let seq = self.seq;
            self.seq += 1;
            let jitter = self.next_u64() % 1_000;
            let ts = now - (jitter as i64) * 1_000;
            let host = format!("host-{:02}", (seq as usize) % self.hosts);
            let region = REGIONS[(seq as usize / self.hosts.max(1)) % REGIONS.len()];
            let service = SERVICES[(seq as usize) % SERVICES.len()];

            let mut point = match self.kind {
                Workload::Metric => {
                    let name = METRIC_NAMES[(seq as usize) % METRIC_NAMES.len()];
                    let value = match name {
                        "cpu.usage" => (self.next_u64() % 1000) as f64 / 1000.0,
                        "mem.used.bytes" => (self.next_u64() % (1 << 30)) as f64,
                        "http.latency.ms" => (self.next_u64() % 2_000) as f64 / 10.0,
                        _ => (self.next_u64() % 10_000) as f64,
                    };
                    Point::metric(name, value)
                }
                Workload::Log => {
                    let level = match self.next_u64() % 100 {
                        0..=1 => "error",
                        2..=8 => "warn",
                        9..=20 => "debug",
                        _ => "info",
                    };
                    Point::log(
                        level,
                        format!("handled request #{seq} in {}ms", self.next_u64() % 400),
                    )
                }
                Workload::Span => {
                    let mut span = Point::span(
                        ROUTES[(seq as usize) % ROUTES.len()],
                        format!("{:032x}", seq / 4),
                        format!("{:016x}", seq + 1),
                    );
                    if seq % 4 != 0 {
                        span.parent_span_id = format!("{:016x}", (seq / 4) * 4 + 1);
                    }
                    span.duration_ns = (self.next_u64() % 500_000_000) as i64;
                    span.status = if self.next_u64() % 100 == 0 {
                        "error"
                    } else {
                        "ok"
                    }
                    .into();
                    span
                }
            };

            point.tenant = self.tenant.clone();
            point.ts = ts;
            point.attrs.insert("host".into(), host);
            point.attrs.insert("region".into(), region.into());
            point.attrs.insert("service".into(), service.into());
            out.push(point);
        }
        out
    }
}

/// Serialise points as the ingest envelope the server expects.
pub fn envelope(tenant: &str, points: &[Point]) -> String {
    serde_json::json!({ "tenant": tenant, "points": points }).to_string()
}

/// Map a workload to the signal kind it produces.
pub fn kind_of(workload: Workload) -> Kind {
    match workload {
        Workload::Metric => Kind::Metric,
        Workload::Log => Kind::Log,
        Workload::Span => Kind::Span,
    }
}
