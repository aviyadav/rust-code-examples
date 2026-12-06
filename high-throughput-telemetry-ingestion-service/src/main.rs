//! `telemetryd` - high-throughput telemetry ingestion service.

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::Arc;

use telemetryd::cli::Args;
use telemetryd::config::Config;
use telemetryd::http::HttpServer;
use telemetryd::service::Service;

const HELP: &str = "\
telemetryd - high-throughput telemetry ingestion service

USAGE:
    telemetryd [OPTIONS]

OPTIONS:
    --config <PATH>       JSON config file (defaults are used when omitted)
    --listen <ADDR>       Override the bind address, e.g. 127.0.0.1:8080 or :0
    --data-dir <PATH>     Override the data directory (WAL + blocks)
    --log-level <LEVEL>   debug | info | warn | error
    --no-wal              Disable the write-ahead log (fast, loses data on crash)
    --print-config        Print the effective configuration as JSON and exit
    --version             Print the version and exit
    -h, --help            Show this help

ENDPOINTS:
    POST /v1/ingest       Accept a JSON batch of metrics, logs or spans
    POST /v1/flush        Force pending points into durable blocks
    GET  /v1/query        Filter and aggregate stored points
    GET  /v1/stats        Counters, queue depth, store size
    GET  /metrics         Prometheus exposition
    GET  /healthz         Liveness probe
";

fn main() {
    let args = Args::parse(std::env::args().skip(1));

    if args.flag("help") || args.flag("h") {
        print!("{HELP}");
        return;
    }
    if args.flag("version") {
        println!("telemetryd {}", telemetryd::version());
        return;
    }

    let config_path = args.get("config").map(PathBuf::from);
    let mut config = match Config::load(config_path.as_deref()) {
        Ok(config) => config,
        Err(err) => fail(&err),
    };

    if let Some(listen) = args.get("listen") {
        config.listen = listen.to_string();
    }
    if let Some(dir) = args.get("data-dir") {
        config.data_dir = dir.to_string();
    }
    if let Some(level) = args.get("log-level") {
        config.log.level = level.to_string();
    }
    if args.flag("no-wal") {
        config.wal.enabled = false;
    }
    if let Err(err) = config.validate() {
        fail(&format!("invalid configuration: {err}"));
    }

    if args.flag("print-config") {
        match serde_json::to_string_pretty(&config) {
            Ok(json) => println!("{json}"),
            Err(err) => fail(&format!("encode config: {err}")),
        }
        return;
    }

    let service = match Service::start(config.clone()) {
        Ok(service) => service,
        Err(err) => fail(&err),
    };

    let mut server = match HttpServer::start(Arc::clone(&service), &config.listen, config.threads())
    {
        Ok(server) => server,
        Err(err) => {
            service.shutdown();
            fail(&err);
        }
    };

    println!(
        "telemetryd {} listening on http://{}",
        telemetryd::version(),
        server.addr()
    );
    println!("  data dir  : {}", config.data_dir);
    println!(
        "  wal       : {}",
        if config.wal.enabled {
            format!(
                "{} (every {} ms)",
                config.wal.sync_mode, config.wal.sync_interval_ms
            )
        } else {
            "disabled".to_string()
        }
    );
    println!("  blocks    : {}", config.blocks_dir().display());
    println!("  ingest    : POST /v1/ingest   query: GET /v1/query   stats: GET /v1/stats");
    println!("  press Ctrl+C to stop");

    let (tx, rx) = mpsc::channel::<()>();
    if let Err(err) = ctrlc::set_handler(move || {
        let _ = tx.send(());
    }) {
        eprintln!("telemetryd: warning: signal handler unavailable: {err}");
    }
    let _ = rx.recv();

    println!("\ntelemetryd: shutting down");
    server.shutdown();
    service.shutdown();

    let stats = service.store.stats();
    println!(
        "telemetryd: stopped ({} blocks, {} points, {} on disk)",
        stats.blocks,
        stats.points,
        telemetryd::timeutil::human_bytes(stats.bytes)
    );
}

fn fail(message: &str) -> ! {
    eprintln!("telemetryd: {message}");
    std::process::exit(1)
}
