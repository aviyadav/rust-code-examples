//! In-process throughput benchmarks for every stage of the pipeline.
//!
//! Run with `cargo run --release --bin benchmark`, or `--quick` for a short
//! pass. Nothing here is a microbenchmark vanity number: each case reports the
//! sustained rate of the operation the service actually performs.

use std::hint::black_box;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use telemetryd::cli::Args;
use telemetryd::codec;
use telemetryd::metrics::Metrics;
use telemetryd::model::Point;
use telemetryd::pipeline::{Pipeline, PipelineConfig};
use telemetryd::store::{Store, StoreConfig};
use telemetryd::timeutil::{human_bytes, now_nanos};
use telemetryd::wal::{SyncMode, Wal, WalConfig};
use telemetryd::workload::{Generator, Workload};

struct Outcome {
    name: &'static str,
    ops_per_sec: f64,
    unit: &'static str,
    mib_per_sec: f64,
    p50_ms: f64,
    p99_ms: f64,
    note: String,
}

/// Run `f` repeatedly, returning sustained throughput and per-iteration
/// latency percentiles. `f` returns how many logical operations it performed.
fn measure<F>(
    name: &'static str,
    unit: &'static str,
    mib_per_op: f64,
    iters: u32,
    warmup: u32,
    mut f: F,
) -> Outcome
where
    F: FnMut() -> usize,
{
    for _ in 0..warmup {
        black_box(f());
    }
    let mut samples = Vec::with_capacity(iters as usize);
    let mut total_ops: u64 = 0;
    let mut total_ns: u128 = 0;

    for _ in 0..iters {
        let started = Instant::now();
        let ops = f();
        let ns = started.elapsed().as_nanos();
        samples.push(ns as u64);
        total_ops += ops as u64;
        total_ns += ns;
    }

    samples.sort_unstable();
    let p50 = samples[samples.len() / 2] as f64 / 1e6;
    let p99 = samples[(samples.len() * 99 / 100).min(samples.len() - 1)] as f64 / 1e6;
    let seconds = total_ns as f64 / 1e9;
    let ops_per_sec = if seconds > 0.0 {
        total_ops as f64 / seconds
    } else {
        0.0
    };
    let mib_per_sec = ops_per_sec * if mib_per_op > 0.0 { mib_per_op } else { 0.0 };

    Outcome {
        name,
        ops_per_sec,
        unit,
        mib_per_sec,
        p50_ms: p50,
        p99_ms: p99,
        note: String::new(),
    }
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "telemetryd-bench-{tag}-{}-{}",
        std::process::id(),
        now_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn main() {
    let args = Args::parse(std::env::args().skip(1));
    if args.flag("help") || args.flag("h") {
        print_help();
        return;
    }

    let quick = args.flag("quick");
    let iters = match args.u64("iters") {
        Ok(Some(v)) => v as u32,
        Ok(None) => {
            if quick {
                5
            } else {
                20
            }
        }
        Err(err) => {
            eprintln!("benchmark: {err}");
            return;
        }
    };
    let points = match args.u64("points") {
        Ok(Some(v)) => v as usize,
        Ok(None) => {
            if quick {
                500
            } else {
                2_000
            }
        }
        Err(err) => {
            eprintln!("benchmark: {err}");
            return;
        }
    };
    let only = args.string("only");
    let json = args.flag("json");

    let selected = |name: &str| match &only {
        Some(filter) => name.contains(filter.as_str()),
        None => true,
    };

    let mut results: Vec<Outcome> = Vec::new();

    if selected("codec") {
        results.push(bench_codec_encode(iters, points));
        results.push(bench_codec_decode(iters, points));
    }
    if selected("wal") {
        results.push(bench_wal(iters, points));
    }
    if selected("store") {
        results.push(bench_store(iters, points));
    }
    if selected("pipeline") {
        results.push(bench_pipeline(iters, points));
    }

    if json {
        print_json(&results);
    } else {
        print_table(&results);
    }
}

// PART2
fn bench_codec_encode(iters: u32, points: usize) -> Outcome {
    let mut generator = Generator::new(Workload::Metric, "bench");
    let batch = generator.batch(points);
    let encoded = codec::encode(&batch, true);
    let bytes_per_point = encoded.len() as f64 / points.max(1) as f64;

    let mut outcome = measure(
        "codec.encode",
        "points",
        bytes_per_point / (1024.0 * 1024.0),
        iters,
        2,
        || {
            let bytes = codec::encode(black_box(&batch), true);
            black_box(bytes.len());
            batch.len()
        },
    );
    outcome.note = format!("deflate, {} per batch", human_bytes(encoded.len() as u64));
    outcome
}

fn bench_codec_decode(iters: u32, points: usize) -> Outcome {
    let mut generator = Generator::new(Workload::Metric, "bench");
    let batch = generator.batch(points);
    let encoded = codec::encode(&batch, true);
    let bytes_per_point = encoded.len() as f64 / points.max(1) as f64;
    let mut scratch: Vec<Point> = Vec::with_capacity(points);

    let mut outcome = measure(
        "codec.decode",
        "points",
        bytes_per_point / (1024.0 * 1024.0),
        iters,
        2,
        || {
            scratch.clear();
            codec::decode(black_box(&encoded), &mut scratch).expect("decode");
            scratch.len()
        },
    );
    outcome.note = format!("inflate + {} columns", 12);
    outcome
}

fn bench_wal(iters: u32, points: usize) -> Outcome {
    let dir = temp_dir("wal");
    let mut generator = Generator::new(Workload::Metric, "bench");
    let batch = generator.batch(points);
    let record = codec::encode(&batch, false);
    let bytes_per_point = record.len() as f64 / points.max(1) as f64;

    let wal = Wal::open(
        WalConfig {
            dir: dir.join("wal"),
            segment_bytes: 1 << 30,
            sync_mode: SyncMode::None,
            sync_interval: Duration::from_millis(50),
            start_seq: 1,
        },
        Arc::new(Metrics::new()),
    )
    .expect("open wal");

    let mut outcome = measure(
        "wal.append",
        "points",
        bytes_per_point / (1024.0 * 1024.0),
        iters,
        2,
        || {
            wal.append(black_box(&record)).expect("append");
            batch.len()
        },
    );
    outcome.note = format!("{} per record, buffered", human_bytes(record.len() as u64));
    let _ = wal.close();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

fn bench_store(iters: u32, points: usize) -> Outcome {
    let dir = temp_dir("store");
    let store = Store::open(
        StoreConfig {
            root: dir.join("blocks"),
            compress: true,
            max_points_per_block: points.max(1),
            retention_hours: 0,
            fsync: false,
        },
        Arc::new(Metrics::new()),
    )
    .expect("open store");

    // Pre-generate so generation cost stays out of the timed section (the
    // clone into the writer is included and noted).
    let mut generator = Generator::new(Workload::Metric, "bench");
    let batches: Vec<Vec<Point>> = (0..iters).map(|_| generator.batch(points)).collect();
    let mut cursor = 0usize;
    // Size of one encoded block, used to report durable write bandwidth.
    let mib_per_point =
        codec::encode(&batches[0], true).len() as f64 / points.max(1) as f64 / (1024.0 * 1024.0);

    let mut outcome = measure("store.write", "points", mib_per_point, iters, 0, || {
        let batch = batches[cursor % batches.len()].clone();
        cursor += 1;
        let written = store.write_batch(batch).expect("write block");
        written.points
    });
    let _ = store.flush_index();
    outcome.note = "partition + encode + rename, no fsync".to_string();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

fn bench_pipeline(iters: u32, points: usize) -> Outcome {
    let dir = temp_dir("pipeline");
    let metrics = Arc::new(Metrics::new());
    let store = Store::open(
        StoreConfig {
            root: dir.join("blocks"),
            compress: true,
            max_points_per_block: points.max(1),
            retention_hours: 0,
            fsync: false,
        },
        Arc::clone(&metrics),
    )
    .expect("open store");
    let wal = Wal::open(
        WalConfig {
            dir: dir.join("wal"),
            segment_bytes: 1 << 30,
            sync_mode: SyncMode::None,
            sync_interval: Duration::from_millis(20),
            start_seq: 1,
        },
        Arc::clone(&metrics),
    )
    .expect("open wal");
    let pipeline = Pipeline::new(
        PipelineConfig {
            queue_capacity: 4096,
            submit_timeout: Duration::from_secs(5),
            max_batch_points: points.max(256),
            flush_interval: Duration::from_millis(20),
        },
        Arc::clone(&store),
        Some(Arc::clone(&wal)),
        Arc::clone(&metrics),
    );

    let mut generator = Generator::new(Workload::Metric, "bench");
    let batches: Vec<Vec<Point>> = (0..iters).map(|_| generator.batch(points)).collect();
    let mut cursor = 0usize;
    let mib_per_point =
        codec::encode(&batches[0], true).len() as f64 / points.max(1) as f64 / (1024.0 * 1024.0);

    let mut outcome = measure("pipeline.e2e", "points", mib_per_point, iters, 1, || {
        let batch = batches[cursor % batches.len()].clone();
        cursor += 1;
        let count = batch.len();
        pipeline.submit(batch).expect("submit");
        pipeline.flush(Duration::from_secs(30)).expect("flush");
        count
    });
    outcome.note = "queue -> WAL -> blocks, flush barrier per batch".to_string();
    pipeline.shutdown();
    let _ = wal.close();
    let _ = std::fs::remove_dir_all(&dir);
    outcome
}

fn print_table(results: &[Outcome]) {
    println!();
    println!(
        "{:<16} {:>14} {:>10} {:>10} {:>9} {:>9}  note",
        "benchmark", "ops/sec", "unit", "MiB/s", "p50 ms", "p99 ms"
    );
    println!("{}", "-".repeat(104));
    for r in results {
        println!(
            "{:<16} {:>14} {:>10} {:>10} {:>9.3} {:>9.3}  {}",
            r.name,
            fmt_count(r.ops_per_sec),
            r.unit,
            fmt_float(r.mib_per_sec),
            r.p50_ms,
            r.p99_ms,
            r.note
        );
    }
    println!();
}

fn print_json(results: &[Outcome]) {
    let rows: Vec<serde_json::Value> = results
        .iter()
        .map(|r| {
            serde_json::json!({
                "name": r.name,
                "ops_per_sec": (r.ops_per_sec * 100.0).round() / 100.0,
                "unit": r.unit,
                "mib_per_sec": (r.mib_per_sec * 100.0).round() / 100.0,
                "p50_ms": r.p50_ms,
                "p99_ms": r.p99_ms,
                "note": r.note,
            })
        })
        .collect();
    println!(
        "{}",
        serde_json::to_string_pretty(&rows).unwrap_or_default()
    );
}

fn fmt_count(value: f64) -> String {
    let rounded = value.round() as u64;
    let digits = rounded.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn fmt_float(value: f64) -> String {
    format!("{value:.1}")
}

fn print_help() {
    println!(
        "\
benchmark - in-process throughput suite

USAGE:
    benchmark [OPTIONS]

OPTIONS:
    --quick            Short pass (5 iterations, 500 points)
    --iters <N>        Iterations per benchmark (default 20)
    --points <N>       Points per batch (default 2000)
    --only <FILTER>    Run benchmarks whose name contains FILTER
    --json             Machine-readable output
    -h, --help         Show this help

BENCHMARKS:
    codec.encode   columnar encode + deflate
    codec.decode   inflate + columnar decode
    wal.append     WAL record encoding and write
    store.write    partition, encode, write and index a block
    pipeline.e2e   submit -> WAL -> block -> flush barrier
"
    );
}
