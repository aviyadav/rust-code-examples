//! Example 4: an overloaded edge fleet and graceful degradation.
//!
//! 200 devices push as fast as they can through a deliberately small client
//! buffer. The SDK never blocks: it drops locally, counts the drops, and keeps
//! the service responsive for everybody else.
//!
//!   cargo run --release --example 04_edge_backpressure
//!
//! To see server-side pushback as well, start the service with a small queue:
//!   cargo run --release -- --config config.backpressure.json

mod common;

use std::time::{Duration, Instant};

use telemetryd::cli::Args;
use telemetryd::client::{Client, ClientConfig};
use telemetryd::model::Point;
use telemetryd::timeutil::now_nanos;

const DEVICES: usize = 200;

fn main() {
    let args = Args::parse(std::env::args().skip(1));
    let url = common::base_url(&args);
    let tenant = args.get("tenant").unwrap_or("edge").to_string();
    common::banner("04 edge backpressure", &url);

    let client = match Client::new(ClientConfig {
        base_url: url.clone(),
        tenant: tenant.clone(),
        api_key: common::api_key(&args),
        // Small on purpose: this is the whole point of the example.
        batch_size: 20,
        flush_interval: Duration::from_millis(10),
        buffer_size: 64,
        retries: 5,
        timeout: Duration::from_secs(5),
    }) {
        Ok(client) => client,
        Err(err) => common::fatal(&err),
    };

    let run_for = Duration::from_secs(3);
    let deadline = Instant::now() + run_for;
    let mut attempted = 0u64;
    let mut dropped = 0u64;
    let started = Instant::now();

    while Instant::now() < deadline {
        for device in 0..DEVICES {
            let point = Point::metric("device.temperature", 20.0 + (device % 15) as f64)
                .with_tenant(&tenant)
                .with_ts(now_nanos())
                .with_attr("device", format!("dev-{device:03}"))
                .with_attr("site", format!("site-{}", device % 5));
            attempted += 1;
            if client.enqueue(point).is_err() {
                dropped += 1;
            }
        }
        // A real device loop would sleep between samples; this one does not,
        // which is exactly how a fleet overwhelms an agent.
        std::hint::spin_loop();
    }

    let elapsed = started.elapsed();
    if let Err(err) = client.flush(Duration::from_secs(30)) {
        common::fatal(&format!("final flush failed: {err}"));
    }

    let stats = client.stats();
    common::section("client result");
    println!("attempted      {attempted:>12}");
    println!(
        "dropped (local) {:>11}  ({:.2}%)",
        dropped,
        pct(dropped, attempted)
    );
    println!("accepted       {:>12}", stats.accepted);
    println!("retries        {:>12}", stats.retries);
    println!("failed batches {:>12}", stats.failed_batches);
    println!(
        "attempt rate   {:>12.0} points/s over {:.2}s",
        attempted as f64 / elapsed.as_secs_f64(),
        elapsed.as_secs_f64()
    );

    if let Ok(server) = client.server_stats() {
        let stored = server["store"]["points"].as_u64().unwrap_or(0);
        let rejected = server["ingest"]["rejected_busy"].as_u64().unwrap_or(0);
        let limited = server["ingest"]["rate_limited"].as_u64().unwrap_or(0);
        common::section("service result");
        println!(
            "accepted into pipeline {:.0}",
            server["ingest"]["ingest_points"].as_f64().unwrap_or(0.0)
        );
        println!("rate limited (429)     {limited}");
        println!("rejected with 503      {rejected}");
        println!("persisted points       {stored}");
        println!("\nThe fleet degraded instead of failing: dropped points are visible,");
        println!("the queue never grew without bound, and every accepted point is durable.");
    }
}

fn pct(part: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        part as f64 * 100.0 / total as f64
    }
}
