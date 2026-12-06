//! Example 5: an alerting consumer.
//!
//! Backfills 30 minutes of CPU samples containing a 4-minute spike, then polls
//! the query API with one-minute windows and fires alerts when the maximum
//! crosses a threshold.
//!
//!   cargo run --release --example 05_alerting_consumer

mod common;

use std::time::Duration;

use telemetryd::cli::Args;
use telemetryd::client::{Client, ClientConfig};
use telemetryd::model::Point;
use telemetryd::timeutil::now_nanos;

const THRESHOLD: f64 = 0.80;

fn main() {
    let args = Args::parse(std::env::args().skip(1));
    let url = common::base_url(&args);
    let tenant = common::tenant(&args);
    common::banner("05 alerting consumer", &url);

    let client = match Client::new(ClientConfig {
        base_url: url.clone(),
        tenant: tenant.clone(),
        api_key: common::api_key(&args),
        batch_size: 128,
        flush_interval: Duration::from_millis(100),
        ..ClientConfig::default()
    }) {
        Ok(client) => client,
        Err(err) => common::fatal(&err),
    };

    // 30 minutes, one sample every 10 seconds, with a spike from minute 10-14.
    let samples = 180;
    let step_ns = 10_000_000_000i64;
    let start = now_nanos() - samples as i64 * step_ns;
    let mut spike_samples = 0;

    for index in 0..samples {
        let minute = index / 6; // 6 samples per minute
        let value = if (10..14).contains(&minute) {
            spike_samples += 1;
            0.86 + (index % 5) as f64 * 0.02
        } else {
            0.30 + (index % 7) as f64 * 0.02
        };
        let point = Point::metric("cpu.usage", value)
            .with_tenant(&tenant)
            .with_ts(start + index as i64 * step_ns)
            .with_attr("host", "web-01")
            .with_attr("region", "eu-west-1");
        if client.enqueue(point).is_err() {
            common::fatal("local buffer full");
        }
    }

    if let Err(err) = client.flush(Duration::from_secs(10)) {
        common::fatal(&format!("flush failed: {err}"));
    }
    println!("backfilled {samples} samples ({spike_samples} above the threshold)");

    common::section("1-minute windows, max cpu.usage");
    let response = match client.query(&[
        ("tenant", &tenant),
        ("kind", "metric"),
        ("name", "cpu.usage"),
        ("range", "1h"),
        ("agg", "max"),
        ("group_by", "name"),
        ("window", "1m"),
    ]) {
        Ok(value) => value,
        Err(err) => common::fatal(&format!("query failed: {err}")),
    };

    let mut series = response["series"].as_array().cloned().unwrap_or_default();
    series.sort_by(|a, b| {
        a["window_start"]
            .as_str()
            .unwrap_or("")
            .cmp(b["window_start"].as_str().unwrap_or(""))
    });

    let mut alerts = 0;
    for window in &series {
        let max = window["max"].as_f64().unwrap_or(0.0);
        let when = window["window_start"].as_str().unwrap_or("?");
        if max >= THRESHOLD {
            alerts += 1;
            println!(
                "ALERT  {when}  cpu.usage max={max:.2} >= {THRESHOLD:.2}  (samples={})",
                window["count"].as_u64().unwrap_or(0)
            );
        }
    }

    if alerts == 0 {
        println!("no windows crossed the threshold");
    } else {
        println!(
            "\n{alerts} alerting windows out of {} observed",
            series.len()
        );
    }

    if let Some(latest) = series
        .last()
        .and_then(|window| window["window_start"].as_str())
    {
        println!("latest window: {latest}");
    }
}
