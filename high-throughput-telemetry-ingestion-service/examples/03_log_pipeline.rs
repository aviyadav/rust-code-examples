//! Example 3: log aggregation.
//!
//! Streams 300 application logs from three services, then reads back the error
//! tail and a per-level breakdown.
//!
//!   cargo run --release --example 03_log_pipeline

mod common;

use std::time::Duration;

use telemetryd::cli::Args;
use telemetryd::client::{Client, ClientConfig};
use telemetryd::model::Point;
use telemetryd::timeutil::{now_nanos, rfc3339};

const SERVICES: [&str; 3] = ["checkout", "cart", "auth"];
const LEVELS: [(&str, usize); 4] = [("debug", 40), ("info", 40), ("warn", 15), ("error", 5)];

fn main() {
    let args = Args::parse(std::env::args().skip(1));
    let url = common::base_url(&args);
    let tenant = common::tenant(&args);
    common::banner("03 log pipeline", &url);

    let client = match Client::new(ClientConfig {
        base_url: url.clone(),
        tenant: tenant.clone(),
        api_key: common::api_key(&args),
        batch_size: 100,
        flush_interval: Duration::from_millis(100),
        ..ClientConfig::default()
    }) {
        Ok(client) => client,
        Err(err) => common::fatal(&err),
    };

    let base = now_nanos() - 60_000_000_000; // one minute of history
    let mut emitted = 0usize;
    for index in 0..300usize {
        let service = SERVICES[index % SERVICES.len()];
        let level = pick_level(index);
        let mut point = Point::log(
            level,
            format!(
                "{service}: request {} completed with status {}",
                index,
                if level == "error" { 500 } else { 200 }
            ),
        );
        point.tenant = tenant.clone();
        point.ts = base + (index as i64) * 200_000_000;
        point.attrs.insert("service".into(), service.into());
        point
            .attrs
            .insert("host".into(), format!("host-{:02}", index % 4));
        if level == "error" {
            point
                .attrs
                .insert("error.kind".into(), "upstream_timeout".into());
        }
        if client.enqueue(point).is_err() {
            common::fatal("local buffer full");
        }
        emitted += 1;
    }

    if let Err(err) = client.flush(Duration::from_secs(10)) {
        common::fatal(&format!("flush failed: {err}"));
    }
    println!("emitted {emitted} logs");

    common::section("count by level (last hour)");
    let counts = match client.query(&[
        ("tenant", &tenant),
        ("kind", "log"),
        ("range", "1h"),
        ("agg", "count"),
        ("group_by", "level"),
    ]) {
        Ok(value) => value,
        Err(err) => common::fatal(&format!("query failed: {err}")),
    };
    for series in counts["series"].as_array().cloned().unwrap_or_default() {
        println!(
            "{:<10} {:>6}",
            series["key"].as_str().unwrap_or("?"),
            series["count"].as_u64().unwrap_or(0)
        );
    }

    common::section("most recent errors");
    let errors = match client.query(&[
        ("tenant", &tenant),
        ("kind", "log"),
        ("level", "error"),
        ("range", "1h"),
        ("limit", "8"),
    ]) {
        Ok(value) => value,
        Err(err) => common::fatal(&format!("query failed: {err}")),
    };
    let points = errors["points"].as_array().cloned().unwrap_or_default();
    for value in points.iter().take(8) {
        println!(
            "{}  {:<8} {:<24} {}",
            rfc3339(value["ts"].as_i64().unwrap_or(0)),
            value["level"].as_str().unwrap_or("?"),
            value["attrs"]["service"].as_str().unwrap_or("?"),
            value["message"].as_str().unwrap_or("")
        );
    }
    println!(
        "\n{} error logs matched (showing {})",
        errors["matched"].as_u64().unwrap_or(0),
        points.len()
    );
}

fn pick_level(index: usize) -> &'static str {
    let mut bucket = index % 100;
    for (level, weight) in LEVELS {
        if bucket < weight {
            return level;
        }
        bucket -= weight;
    }
    "info"
}
