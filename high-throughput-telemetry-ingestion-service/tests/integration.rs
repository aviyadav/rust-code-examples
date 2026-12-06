//! End-to-end tests: real HTTP server, real WAL, real block store.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use telemetryd::client::transport::Transport;
use telemetryd::client::{Client, ClientConfig};
use telemetryd::codec;
use telemetryd::config::Config;
use telemetryd::http::HttpServer;
use telemetryd::model::{Kind, Point};
use telemetryd::service::Service;
use telemetryd::timeutil::now_nanos;
use telemetryd::wal::{SyncMode, Wal, WalConfig};

struct Harness {
    service: Arc<Service>,
    server: HttpServer,
    dir: PathBuf,
    base_url: String,
}

impl Harness {
    fn start(config: Config) -> Harness {
        let dir = PathBuf::from(&config.data_dir);
        let service = Service::start(config.clone()).expect("start service");
        let server =
            HttpServer::start(Arc::clone(&service), &config.listen, 2).expect("start http");
        let base_url = format!("http://{}", server.addr());
        Harness {
            service,
            server,
            dir,
            base_url,
        }
    }

    fn client(&self, tenant: &str) -> Client {
        Client::new(ClientConfig {
            base_url: self.base_url.clone(),
            tenant: tenant.to_string(),
            batch_size: 32,
            flush_interval: Duration::from_millis(20),
            ..ClientConfig::default()
        })
        .expect("client")
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        self.server.shutdown();
        self.service.shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn temp_dir(name: &str) -> PathBuf {
    let unique = format!("telemetryd-{name}-{}-{}", std::process::id(), now_nanos());
    let dir = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn test_config(dir: &Path) -> Config {
    let mut config = Config {
        listen: "127.0.0.1:0".into(),
        data_dir: dir.display().to_string(),
        ..Config::default()
    };
    config.pipeline.flush_interval_ms = 20;
    config.pipeline.max_batch_points = 512;
    config.wal.sync_interval_ms = 5;
    config.storage.retention_hours = 0;
    config.http.threads = 2;
    config
}

fn metric(tenant: &str, name: &str, value: f64, host: &str) -> Point {
    Point::metric(name, value)
        .with_tenant(tenant)
        .with_ts(now_nanos())
        .with_attr("host", host)
}

#[test]
fn ingest_flush_query_roundtrip() {
    let dir = temp_dir("roundtrip");
    let harness = Harness::start(test_config(&dir));
    let client = harness.client("acme");

    let mut expected_sum = 0.0;
    for i in 0..200 {
        let value = i as f64;
        expected_sum += value;
        client
            .enqueue(metric("acme", "cpu.usage", value, "web-1"))
            .unwrap();
    }
    for i in 0..50 {
        let mut log = Point::log(if i % 2 == 0 { "error" } else { "info" }, "request done");
        log.tenant = "acme".into();
        log.ts = now_nanos();
        log.attrs.insert("service".into(), "api".into());
        client.enqueue(log).unwrap();
    }
    client.flush(Duration::from_secs(10)).expect("flush");

    let metrics = client
        .query(&[
            ("tenant", "acme"),
            ("kind", "metric"),
            ("range", "1h"),
            ("limit", "1000"),
        ])
        .expect("query metrics");
    assert_eq!(
        metrics["matched"].as_u64().unwrap(),
        200,
        "all metrics persisted"
    );
    assert_eq!(metrics["points"].as_array().unwrap().len(), 200);

    let aggregated = client
        .query(&[
            ("tenant", "acme"),
            ("kind", "metric"),
            ("range", "1h"),
            ("agg", "avg"),
            ("group_by", "name"),
        ])
        .expect("aggregate");
    let series = aggregated["series"].as_array().unwrap();
    assert_eq!(series.len(), 1);
    let avg = series[0]["avg"].as_f64().unwrap();
    assert!((avg - expected_sum / 200.0).abs() < 1e-6, "avg={avg}");

    let logs = client
        .query(&[
            ("tenant", "acme"),
            ("kind", "log"),
            ("level", "error"),
            ("range", "1h"),
        ])
        .expect("query logs");
    assert_eq!(logs["matched"].as_u64().unwrap(), 25);

    let stats = client.server_stats().expect("stats");
    assert!(stats["store"]["points"].as_u64().unwrap() >= 250);
}

#[test]
fn query_matches_attributes_and_trace() {
    let dir = temp_dir("filters");
    let harness = Harness::start(test_config(&dir));
    let client = harness.client("acme");

    let trace = "0af7651916cd43dd8448eb211c80319c";
    for i in 0..5 {
        let mut span = Point::span("GET /checkout", trace, format!("{:016x}", i + 1));
        span.tenant = "acme".into();
        span.ts = now_nanos();
        span.duration_ns = 1_000_000 * (i as i64 + 1);
        span.attrs
            .insert("service".into(), if i == 0 { "api" } else { "db" }.into());
        client.enqueue(span).unwrap();
    }
    client.flush(Duration::from_secs(10)).expect("flush");

    let by_trace = client
        .query(&[
            ("tenant", "acme"),
            ("kind", "span"),
            ("trace_id", trace),
            ("range", "1h"),
        ])
        .expect("trace query");
    assert_eq!(by_trace["matched"].as_u64().unwrap(), 5);

    let by_attr = client
        .query(&[
            ("tenant", "acme"),
            ("kind", "span"),
            ("attr", "service:db"),
            ("range", "1h"),
        ])
        .expect("attr query");
    assert_eq!(by_attr["matched"].as_u64().unwrap(), 4);
    drop(client);
}

#[test]
fn requires_api_key_when_configured() {
    let dir = temp_dir("auth");
    let mut config = test_config(&dir);
    config.auth.api_keys.insert("s3cret".into(), "acme".into());
    let harness = Harness::start(config);
    let transport = Transport::new(&harness.base_url, None, Duration::from_secs(5));

    let unauthorized = transport
        .post("/v1/ingest", r#"{"tenant":"acme","points":[]}"#)
        .expect("transport");
    assert_eq!(unauthorized.status, 401);

    let transport = Transport::new(&harness.base_url, Some("s3cret"), Duration::from_secs(5));
    let body = serde_json::json!({
        "tenant": "acme",
        "points": [metric("acme", "m", 1.0, "h")]
    })
    .to_string();
    let authorized = transport.post("/v1/ingest", &body).expect("transport");
    assert_eq!(authorized.status, 202);

    // A key bound to another tenant cannot write into a different one.
    let transport = Transport::new(&harness.base_url, Some("s3cret"), Duration::from_secs(5));
    let body = serde_json::json!({
        "tenant": "globex",
        "points": [metric("globex", "m", 1.0, "h")]
    })
    .to_string();
    let denied = transport.post("/v1/ingest", &body).expect("transport");
    assert_eq!(denied.status, 400, "{}", denied.body);
}

#[test]
fn oversized_body_is_rejected() {
    let dir = temp_dir("limits");
    let mut config = test_config(&dir);
    config.limits.max_body_bytes = 256;
    let harness = Harness::start(config);
    let transport = Transport::new(&harness.base_url, None, Duration::from_secs(5));

    let big = "x".repeat(4096);
    let body = serde_json::json!({
        "tenant": "acme",
        "points": [metric("acme", &big, 1.0, "h")]
    })
    .to_string();
    let outcome = transport.post("/v1/ingest", &body).expect("transport");
    assert_eq!(outcome.status, 413);
}

#[test]
fn rate_limit_returns_429() {
    let dir = temp_dir("ratelimit");
    let mut config = test_config(&dir);
    config.rate_limit.events_per_second = 1.0;
    config.rate_limit.burst = 2;
    let harness = Harness::start(config);
    let transport = Transport::new(&harness.base_url, None, Duration::from_secs(5));

    let body = serde_json::json!({
        "tenant": "acme",
        "points": [metric("acme", "m", 1.0, "h")]
    })
    .to_string();
    let first = transport.post("/v1/ingest", &body).expect("transport");
    let second = transport.post("/v1/ingest", &body).expect("transport");
    let third = transport.post("/v1/ingest", &body).expect("transport");
    assert_eq!(first.status, 202);
    assert_eq!(second.status, 202);
    assert_eq!(third.status, 429, "burst exhausted: {}", third.body);
}

#[test]
fn wal_records_replay_into_blocks_on_start() {
    let dir = temp_dir("recovery");
    std::fs::create_dir_all(dir.join("wal")).unwrap();

    // Simulate a crash: records written to the WAL, never checkpointed.
    {
        let wal = Wal::open(
            WalConfig {
                dir: dir.join("wal"),
                segment_bytes: 1 << 20,
                sync_mode: SyncMode::Always,
                sync_interval: Duration::from_millis(10),
                start_seq: 1,
            },
            Arc::new(telemetryd::metrics::Metrics::new()),
        )
        .expect("open wal");
        let points: Vec<Point> = (0..40)
            .map(|i| metric("acme", "recovered", i as f64, "edge-1"))
            .collect();
        wal.append(&codec::encode(&points, false)).unwrap();
        wal.close().unwrap();
    }

    let harness = Harness::start(test_config(&dir));
    assert_eq!(harness.service.recovery.records, 1, "one wal record");
    assert_eq!(harness.service.recovery.points, 40);
    let client = harness.client("acme");
    let result = client
        .query(&[("tenant", "acme"), ("kind", "metric"), ("range", "1h")])
        .expect("query");
    assert_eq!(result["matched"].as_u64().unwrap(), 40);
    drop(client);
}

#[test]
fn points_are_partitioned_by_tenant_kind_and_hour() {
    let dir = temp_dir("partitions");
    let harness = Harness::start(test_config(&dir));
    let client = harness.client("acme");

    for tenant in ["acme", "globex"] {
        for kind in [Kind::Metric, Kind::Log] {
            for i in 0..10 {
                let mut point = Point::new(kind, "op");
                point.tenant = tenant.into();
                point.ts = now_nanos() + i;
                point.value = 1.0;
                point.message = "hello".into();
                client.enqueue(point).unwrap();
            }
        }
    }
    client.flush(Duration::from_secs(10)).expect("flush");
    drop(client);

    let stats = harness.service.store.stats();
    assert!(
        stats.blocks >= 4,
        "expected 4 partitions, got {}",
        stats.blocks
    );
    assert_eq!(stats.points, 40);

    let entries = harness.service.store.entries();
    assert!(entries
        .iter()
        .any(|e| e.path.contains("tenant=acme/kind=metric")));
    assert!(entries
        .iter()
        .any(|e| e.path.contains("tenant=globex/kind=log")));
}

#[test]
fn flush_is_a_barrier_for_everything_accepted_before_it() {
    let dir = temp_dir("barrier");
    let harness = Harness::start(test_config(&dir));
    let client = harness.client("acme");

    for round in 0..5 {
        for i in 0..100 {
            client
                .enqueue(metric("acme", "barrier", (round * 100 + i) as f64, "h"))
                .unwrap();
        }
        client.flush(Duration::from_secs(10)).expect("flush");
        let result = client
            .query(&[("tenant", "acme"), ("kind", "metric"), ("range", "1h")])
            .expect("query");
        assert_eq!(
            result["matched"].as_u64().unwrap(),
            (round + 1) * 100,
            "round {round} must see all accepted points"
        );
    }
    drop(client);
}
