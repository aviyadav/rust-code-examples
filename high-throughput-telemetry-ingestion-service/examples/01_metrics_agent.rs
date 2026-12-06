//! Example 1: a metrics agent.
//!
//! Scrapes fake host metrics every 100 ms for three hosts, streams them to the
//! service through the SDK, then reads back per-metric averages.
//!
//!   cargo run --release --example 01_metrics_agent

mod common;

use std::thread::sleep;
use std::time::Duration;

use telemetryd::cli::Args;
use telemetryd::client::{Client, ClientConfig};
use telemetryd::model::Point;
use telemetryd::timeutil::now_nanos;

const HOSTS: [(&str, &str); 3] = [
    ("web-01", "eu-west-1"),
    ("web-02", "us-east-1"),
    ("web-03", "ap-south-1"),
];

fn main() {
    let args = Args::parse(std::env::args().skip(1));
    let url = common::base_url(&args);
    let tenant = common::tenant(&args);
    common::banner("01 metrics agent", &url);

    let client = match Client::new(ClientConfig {
        base_url: url.clone(),
        tenant: tenant.clone(),
        api_key: common::api_key(&args),
        batch_size: 200,
        flush_interval: Duration::from_millis(100),
        buffer_size: 10_000,
        ..ClientConfig::default()
    }) {
        Ok(client) => client,
        Err(err) => common::fatal(&err),
    };

    // 10 scrape rounds x 3 hosts x 3 metrics = 90 points.
    for round in 0..10 {
        let ts = now_nanos();
        for (index, (host, region)) in HOSTS.iter().enumerate() {
            let load = 0.25 + 0.5 * (((round + index) as f64) / 10.0);
            push(
                &client,
                metric("cpu.usage", load, host, region, &tenant, ts),
            );
            push(
                &client,
                metric(
                    "mem.used.bytes",
                    4.0e9 + load * 1.0e9,
                    host,
                    region,
                    &tenant,
                    ts,
                ),
            );
            push(
                &client,
                metric(
                    "disk.io.ops",
                    100.0 + load * 900.0,
                    host,
                    region,
                    &tenant,
                    ts,
                ),
            );
        }
        sleep(Duration::from_millis(100));
    }

    if let Err(err) = client.flush(Duration::from_secs(10)) {
        common::fatal(&format!("flush failed: {err}"));
    }

    let stats = client.stats();
    common::section("client");
    println!(
        "enqueued={} accepted={} rejected={} dropped={} requests={}",
        stats.enqueued, stats.accepted, stats.rejected, stats.dropped, stats.requests
    );

    common::section("per-metric averages (last hour)");
    let response = match client.query(&[
        ("tenant", &tenant),
        ("kind", "metric"),
        ("range", "1h"),
        ("agg", "avg"),
        ("group_by", "name"),
    ]) {
        Ok(value) => value,
        Err(err) => common::fatal(&format!("query failed: {err}")),
    };

    println!("{:<18} {:>6} {:>14}", "metric", "count", "avg");
    for series in response["series"].as_array().cloned().unwrap_or_default() {
        println!(
            "{:<18} {:>6} {:>14.2}",
            series["key"].as_str().unwrap_or("?"),
            series["count"].as_u64().unwrap_or(0),
            series["avg"].as_f64().unwrap_or(0.0)
        );
    }
    println!(
        "\nmatched {} points",
        response["matched"].as_u64().unwrap_or(0)
    );
}

fn metric(name: &str, value: f64, host: &str, region: &str, tenant: &str, ts: i64) -> Point {
    Point::metric(name, value)
        .with_tenant(tenant)
        .with_ts(ts)
        .with_attr("host", host)
        .with_attr("region", region)
        .with_attr("env", "prod")
}

/// Enqueue, reporting (and counting) the rare buffer-full case.
fn push(client: &Client, point: Point) {
    if client.enqueue(point).is_err() {
        eprintln!("warning: local buffer full, point dropped");
    }
}
