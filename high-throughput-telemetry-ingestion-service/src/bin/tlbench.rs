//! tlbench - HTTP load generator for the ingest endpoint.
//!
//! Two modes:
//! * `--spawn` starts a real service in this process, benchmarks it, verifies
//!   that everything accepted reached disk, and shuts it down.
//! * without `--spawn` it drives any running `telemetryd` via `--url`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use telemetryd::cli::Args;
use telemetryd::client::transport::Transport;
use telemetryd::config::Config;
use telemetryd::http::HttpServer;
use telemetryd::service::Service;
use telemetryd::timeutil::{human_bytes, now_nanos};
use telemetryd::workload::{envelope, Generator, Workload};

#[derive(Default)]
struct Counters {
    requests: AtomicU64,
    events: AtomicU64,
    bytes: AtomicU64,
    ok: AtomicU64,
    rate_limited: AtomicU64,
    bad: AtomicU64,
    server_error: AtomicU64,
    transport_errors: AtomicU64,
}

struct WorkerResult {
    latencies_ns: Vec<u64>,
}

fn worker(
    url: String,
    api_key: Option<String>,
    payloads: Arc<Vec<String>>,
    points_per_request: usize,
    deadline: Instant,
    stop: Arc<AtomicBool>,
    counters: Arc<Counters>,
) -> WorkerResult {
    let transport = Transport::new(&url, api_key.as_deref(), Duration::from_secs(10));
    let mut latencies = Vec::with_capacity(4096);
    let mut index = 0usize;

    while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
        let body = &payloads[index % payloads.len()];
        index += 1;

        let started = Instant::now();
        let outcome = transport.post("/v1/ingest", body);
        latencies.push(started.elapsed().as_nanos() as u64);

        counters.requests.fetch_add(1, Ordering::Relaxed);
        counters
            .bytes
            .fetch_add(body.len() as u64, Ordering::Relaxed);

        match outcome {
            Ok(response) if response.is_success() => {
                let accepted = response
                    .json()
                    .ok()
                    .and_then(|v| v.get("accepted").and_then(|a| a.as_u64()))
                    .unwrap_or(points_per_request as u64);
                counters.events.fetch_add(accepted, Ordering::Relaxed);
                counters.ok.fetch_add(1, Ordering::Relaxed);
            }
            Ok(response) if response.status == 429 => {
                counters.rate_limited.fetch_add(1, Ordering::Relaxed);
            }
            Ok(response) if response.status >= 500 => {
                counters.server_error.fetch_add(1, Ordering::Relaxed);
            }
            Ok(_) => {
                counters.bad.fetch_add(1, Ordering::Relaxed);
            }
            Err(_) => {
                counters.transport_errors.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    WorkerResult {
        latencies_ns: latencies,
    }
}

struct Options {
    url: String,
    tenant: String,
    api_key: Option<String>,
    workload: Workload,
    points_per_request: usize,
    workers: usize,
    duration: Duration,
    spawn: bool,
    data_dir: Option<PathBuf>,
    verify: bool,
    json: bool,
}

impl Options {
    fn parse(args: &Args) -> Result<Options, String> {
        let workload = Workload::parse(args.get("workload").unwrap_or("metric"))?;
        let spawn = args.flag("spawn");
        let url = args
            .string("url")
            .unwrap_or_else(|| "http://127.0.0.1:8080".to_string());
        Ok(Options {
            url,
            tenant: args.get("tenant").unwrap_or("bench").to_string(),
            api_key: args.string("api-key"),
            workload,
            points_per_request: args.usize("points")?.unwrap_or(100),
            workers: args.usize("workers")?.unwrap_or(8),
            duration: args.duration("duration")?.unwrap_or(Duration::from_secs(5)),
            spawn,
            data_dir: args.get("data-dir").map(PathBuf::from),
            verify: args.flag("verify"),
            json: args.flag("json"),
        })
    }
}

fn main() {
    let args = Args::parse(std::env::args().skip(1));
    if args.flag("help") || args.flag("h") {
        print_help();
        return;
    }

    let options = match Options::parse(&args) {
        Ok(options) => options,
        Err(err) => {
            eprintln!("tlbench: {err}");
            std::process::exit(2);
        }
    };

    // Optional in-process service.
    let mut server: Option<HttpServer> = None;
    let mut service: Option<Arc<Service>> = None;
    let mut owned_dir: Option<PathBuf> = None;
    let mut url = options.url.clone();

    if options.spawn {
        let dir = options.data_dir.clone().unwrap_or_else(|| {
            let dir = std::env::temp_dir().join(format!(
                "telemetryd-tlbench-{}-{}",
                std::process::id(),
                now_nanos()
            ));
            owned_dir = Some(dir.clone());
            dir
        });
        let mut config = Config {
            listen: "127.0.0.1:0".into(),
            data_dir: dir.display().to_string(),
            ..Config::default()
        };
        config.pipeline.flush_interval_ms = 100;
        config.pipeline.max_batch_points = 8192;
        config.wal.sync_interval_ms = 50;
        config.http.threads = options.workers.max(2);
        config.storage.retention_hours = 0;

        let started = match Service::start(config.clone()) {
            Ok(service) => service,
            Err(err) => {
                eprintln!("tlbench: start service: {err}");
                std::process::exit(1);
            }
        };
        let listener =
            match HttpServer::start(Arc::clone(&started), &config.listen, config.threads()) {
                Ok(server) => server,
                Err(err) => {
                    started.shutdown();
                    eprintln!("tlbench: start http: {err}");
                    std::process::exit(1);
                }
            };
        url = format!("http://{}", listener.addr());
        server = Some(listener);
        service = Some(started);
    }

    let payloads = Arc::new(build_payloads(
        &options.tenant,
        options.workload,
        options.points_per_request,
        options.workers,
    ));
    let counters = Arc::new(Counters::default());
    let stop = Arc::new(AtomicBool::new(false));
    let deadline = Instant::now() + options.duration;

    println!(
        "tlbench: {} workers x {} {} points/request for {:.1}s against {}",
        options.workers,
        options.points_per_request,
        options.workload.as_str(),
        options.duration.as_secs_f64(),
        url
    );

    let started = Instant::now();
    let mut handles = Vec::with_capacity(options.workers);
    for _ in 0..options.workers {
        let url = url.clone();
        let api_key = options.api_key.clone();
        let payloads = Arc::clone(&payloads);
        let stop = Arc::clone(&stop);
        let counters = Arc::clone(&counters);
        let points = options.points_per_request;
        handles.push(std::thread::spawn(move || {
            worker(url, api_key, payloads, points, deadline, stop, counters)
        }));
    }

    let results: Vec<WorkerResult> = handles
        .into_iter()
        .filter_map(|handle| handle.join().ok())
        .collect();
    let elapsed = started.elapsed();
    stop.store(true, Ordering::Relaxed);

    // PART2
    let requests = counters.requests.load(Ordering::Relaxed);
    let events = counters.events.load(Ordering::Relaxed);
    let bytes = counters.bytes.load(Ordering::Relaxed);
    let mut latencies: Vec<u64> = results
        .into_iter()
        .flat_map(|result| result.latencies_ns)
        .collect();
    latencies.sort_unstable();
    let percentile = |p: f64| -> f64 {
        if latencies.is_empty() {
            return 0.0;
        }
        let index = ((latencies.len() as f64 * p) as usize).min(latencies.len() - 1);
        latencies[index] as f64 / 1e6
    };
    let max_ms = latencies.last().map(|v| *v as f64 / 1e6).unwrap_or(0.0);
    let seconds = elapsed.as_secs_f64().max(1e-9);

    // Verification: flush, then compare accepted with persisted points.
    let verified = if options.verify {
        let transport = Transport::new(&url, options.api_key.as_deref(), Duration::from_secs(120));
        let _ = transport.post("/v1/flush?timeout_ms=120000", "");
        transport
            .get("/v1/stats")
            .ok()
            .and_then(|outcome| outcome.json().ok())
            .and_then(|v| {
                v.get("store")
                    .and_then(|s| s.get("points"))
                    .and_then(|p| p.as_u64())
            })
    } else {
        None
    };

    if options.json {
        let body = serde_json::json!({
            "url": url,
            "workers": options.workers,
            "points_per_request": options.points_per_request,
            "duration_s": (seconds * 1000.0).round() / 1000.0,
            "requests": requests,
            "requests_per_sec": (requests as f64 / seconds * 100.0).round() / 100.0,
            "events": events,
            "events_per_sec": (events as f64 / seconds * 100.0).round() / 100.0,
            "mib_per_sec": (bytes as f64 / seconds / (1024.0 * 1024.0) * 100.0).round() / 100.0,
            "latency_ms": {
                "p50": (percentile(0.50) * 1000.0).round() / 1000.0,
                "p95": (percentile(0.95) * 1000.0).round() / 1000.0,
                "p99": (percentile(0.99) * 1000.0).round() / 1000.0,
                "max": (max_ms * 1000.0).round() / 1000.0,
            },
            "status": {
                "ok": counters.ok.load(Ordering::Relaxed),
                "rate_limited": counters.rate_limited.load(Ordering::Relaxed),
                "bad_request": counters.bad.load(Ordering::Relaxed),
                "server_error": counters.server_error.load(Ordering::Relaxed),
                "transport_errors": counters.transport_errors.load(Ordering::Relaxed),
            },
            "verified_store_points": verified,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&body).unwrap_or_default()
        );
    } else {
        println!();
        println!("  wall time      {:.2} s", seconds);
        println!(
            "  requests       {}  ({} req/s)",
            fmt_count(requests as f64),
            fmt_count(requests as f64 / seconds)
        );
        println!(
            "  events         {}  ({} events/s)",
            fmt_count(events as f64),
            fmt_count(events as f64 / seconds)
        );
        println!(
            "  payload        {}  ({}/s)",
            human_bytes(bytes),
            human_bytes((bytes as f64 / seconds) as u64)
        );
        println!(
            "  latency        p50 {:.2} ms   p95 {:.2} ms   p99 {:.2} ms   max {:.2} ms",
            percentile(0.50),
            percentile(0.95),
            percentile(0.99),
            max_ms
        );
        println!(
            "  status         2xx {}   429 {}   4xx {}   5xx {}   transport errors {}",
            fmt_count(counters.ok.load(Ordering::Relaxed) as f64),
            fmt_count(counters.rate_limited.load(Ordering::Relaxed) as f64),
            fmt_count(counters.bad.load(Ordering::Relaxed) as f64),
            fmt_count(counters.server_error.load(Ordering::Relaxed) as f64),
            counters.transport_errors.load(Ordering::Relaxed)
        );
        match verified {
            Some(stored) => {
                let delta = stored as i64 - events as i64;
                println!(
                    "  verified       {} points in blocks (delta {})",
                    fmt_count(stored as f64),
                    delta
                );
            }
            None if options.verify => println!("  verified       stats unavailable"),
            None => {}
        }
        println!();
    }

    if let Some(mut listener) = server {
        listener.shutdown();
    }
    if let Some(service) = service {
        service.shutdown();
    }
    if let Some(dir) = owned_dir {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Pre-build a handful of distinct envelopes so each worker sends varied data
/// without paying JSON encoding cost inside the measured loop.
fn build_payloads(tenant: &str, workload: Workload, points: usize, variants: usize) -> Vec<String> {
    let variants = variants.clamp(1, 64);
    let mut out = Vec::with_capacity(variants);
    for index in 0..variants {
        let mut generator = Generator::new(workload, tenant);
        if index > 0 {
            let _ = generator.batch(index * 7);
        }
        let batch = generator.batch(points.max(1));
        out.push(envelope(tenant, &batch));
    }
    out
}

fn fmt_count(value: f64) -> String {
    let digits = (value.round() as u64).to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn print_help() {
    println!(
        "\
tlbench - HTTP throughput and latency benchmark for telemetryd

USAGE:
    tlbench [OPTIONS]

OPTIONS:
    --spawn                Start an in-process service and benchmark it
    --data-dir <PATH>      Data directory for --spawn (default: temp dir)
    --url <URL>            Target service (default: http://127.0.0.1:8080)
    --tenant <NAME>        Tenant to write (default: bench)
    --api-key <KEY>        API key header when the server requires one
    --workload <KIND>      metric | log | span (default: metric)
    --points <N>           Points per request (default: 100)
    --workers <N>          Concurrent clients (default: 8)
    --duration <DURATION>  Run time, e.g. 5s, 30s, 2m (default: 5s)
    --verify               Flush, then compare accepted with persisted points
    --json                 Machine-readable summary
    -h, --help             Show this help

EXAMPLES:
    tlbench --spawn --duration 10s --workers 8 --points 200
    tlbench --url http://127.0.0.1:8080 --workload span --verify
"
    );
}
