//! Example 2: distributed tracing.
//!
//! Emits 20 traces, each with a root span and three child spans, then reads one
//! trace back and prints its waterfall.
//!
//!   cargo run --release --example 02_tracing_spans

mod common;

use std::time::Duration;

use telemetryd::cli::Args;
use telemetryd::client::{Client, ClientConfig};
use telemetryd::model::Point;
use telemetryd::timeutil::{now_nanos, rfc3339};

fn main() {
    let args = Args::parse(std::env::args().skip(1));
    let url = common::base_url(&args);
    let tenant = common::tenant(&args);
    common::banner("02 tracing spans", &url);

    let client = match Client::new(ClientConfig {
        base_url: url.clone(),
        tenant: tenant.clone(),
        api_key: common::api_key(&args),
        batch_size: 50,
        flush_interval: Duration::from_millis(100),
        ..ClientConfig::default()
    }) {
        Ok(client) => client,
        Err(err) => common::fatal(&err),
    };

    let mut first_trace = String::new();
    for request in 0..20u64 {
        let trace_id = format!("{:032x}", 0xABC_0000_u64 + request);
        if request == 0 {
            first_trace = trace_id.clone();
        }
        let root_start = now_nanos() - 5_000_000;
        let children = [
            ("auth.verify", 1_200_000i64),
            ("cart.load", 2_400_000),
            ("payment.charge", 8_500_000),
        ];
        let mut cursor = root_start + 200_000;

        let root_id = format!("{:016x}", request * 4 + 1);
        let root_duration: i64 = children.iter().map(|(_, d)| *d).sum::<i64>() + 400_000;

        let mut root = Point::span("GET /checkout", &trace_id, &root_id);
        root.tenant = tenant.clone();
        root.ts = root_start;
        root.duration_ns = root_duration;
        root.status = "ok".into();
        root.attrs.insert("service".into(), "edge".into());
        root.attrs.insert("http.status_code".into(), "200".into());
        if client.enqueue(root).is_err() {
            common::fatal("local buffer full; retry with a bigger buffer")
        }

        for (index, (name, duration)) in children.iter().enumerate() {
            let mut child = Point::span(
                *name,
                &trace_id,
                format!("{:016x}", request * 4 + index as u64 + 2),
            );
            child.parent_span_id = root_id.clone();
            child.tenant = tenant.clone();
            child.ts = cursor;
            child.duration_ns = *duration;
            child.status = if *name == "payment.charge" && request % 10 == 0 {
                "error".into()
            } else {
                "ok".into()
            };
            child.attrs.insert(
                "service".into(),
                name.split('.').next().unwrap_or("svc").into(),
            );
            cursor += duration + 100_000;
            if client.enqueue(child).is_err() {
                common::fatal("local buffer full; retry with a bigger buffer")
            }
        }
    }

    if let Err(err) = client.flush(Duration::from_secs(10)) {
        common::fatal(&format!("flush failed: {err}"));
    }

    common::section(&format!("trace {first_trace}"));
    let response = match client.query(&[
        ("tenant", &tenant),
        ("kind", "span"),
        ("trace_id", &first_trace),
        ("range", "1h"),
        ("limit", "100"),
    ]) {
        Ok(value) => value,
        Err(err) => common::fatal(&format!("query failed: {err}")),
    };

    let mut spans: Vec<Point> = response["points"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|value| serde_json::from_value(value).ok())
        .collect();
    spans.sort_by_key(|span| span.ts);

    let base = spans.first().map(|span| span.ts).unwrap_or(0);
    for span in &spans {
        let indent = if span.parent_span_id.is_empty() {
            ""
        } else {
            "  └ "
        };
        println!(
            "{indent}{:<20} {:>8.3} ms  status={}  start=+{:.3} ms",
            span.name,
            span.duration_ns as f64 / 1e6,
            span.status,
            (span.ts - base) as f64 / 1e6
        );
    }
    println!(
        "\n{} spans in trace, {} matched",
        spans.len(),
        response["matched"].as_u64().unwrap_or(0)
    );

    common::section("sample timestamps");
    if let Some(span) = spans.first() {
        println!("first span at {}", rfc3339(span.ts));
    }
}
