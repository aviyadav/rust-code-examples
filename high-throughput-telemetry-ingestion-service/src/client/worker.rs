//! Background batching worker for the client SDK.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::transport::Transport;
use super::{ClientConfig, Counters, Msg};
use crate::model::Point;

pub(crate) fn spawn(
    rx: Receiver<Msg>,
    transport: Transport,
    cfg: ClientConfig,
    counters: Arc<Counters>,
) -> Result<JoinHandle<()>, String> {
    std::thread::Builder::new()
        .name("telemetryd-client".into())
        .spawn(move || run(rx, transport, cfg, counters))
        .map_err(|e| format!("spawn client worker: {e}"))
}

fn run(rx: Receiver<Msg>, transport: Transport, cfg: ClientConfig, counters: Arc<Counters>) {
    let mut batch: Vec<Point> = Vec::with_capacity(cfg.batch_size);
    let mut last_flush = Instant::now();

    loop {
        let wait = if batch.is_empty() {
            Duration::from_millis(100)
        } else {
            cfg.flush_interval
                .saturating_sub(last_flush.elapsed())
                .max(Duration::from_millis(1))
        };

        match rx.recv_timeout(wait) {
            Ok(Msg::Point(point)) => {
                batch.push(point);
                if batch.len() >= cfg.batch_size {
                    let _ = send_batch(&transport, &cfg, &counters, &mut batch);
                    last_flush = Instant::now();
                }
            }
            Ok(Msg::Flush(ack)) => {
                let result = send_batch(&transport, &cfg, &counters, &mut batch);
                let _ = ack.send(result);
                last_flush = Instant::now();
            }
            Err(RecvTimeoutError::Timeout) => {
                if !batch.is_empty() {
                    let _ = send_batch(&transport, &cfg, &counters, &mut batch);
                    last_flush = Instant::now();
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                if !batch.is_empty() {
                    let _ = send_batch(&transport, &cfg, &counters, &mut batch);
                }
                return;
            }
        }
    }
}

fn send_batch(
    transport: &Transport,
    cfg: &ClientConfig,
    counters: &Counters,
    batch: &mut Vec<Point>,
) -> Result<(), String> {
    if batch.is_empty() {
        return Ok(());
    }
    let len = batch.len() as u64;
    let body = serde_json::json!({
        "tenant": cfg.tenant,
        "points": &*batch,
    })
    .to_string();

    let mut attempt: u32 = 0;
    loop {
        counters.requests.fetch_add(1, Ordering::Relaxed);
        match transport.post("/v1/ingest", &body) {
            Ok(outcome) if outcome.is_success() => {
                let parsed = outcome.json().ok();
                let accepted = parsed
                    .as_ref()
                    .and_then(|v| v.get("accepted"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(len);
                let rejected = parsed
                    .as_ref()
                    .and_then(|v| v.get("rejected"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                counters.sent.fetch_add(len, Ordering::Relaxed);
                counters.accepted.fetch_add(accepted, Ordering::Relaxed);
                counters.rejected.fetch_add(rejected, Ordering::Relaxed);
                batch.clear();
                return Ok(());
            }
            Ok(outcome) if outcome.is_retryable() && attempt < cfg.retries => {
                counters.retries.fetch_add(1, Ordering::Relaxed);
                attempt += 1;
                let wait = outcome
                    .retry_after
                    .map(Duration::from_secs)
                    .unwrap_or_else(|| backoff(attempt));
                std::thread::sleep(wait);
            }
            Ok(outcome) => {
                // 4xx other than 429: the payload is wrong, retrying cannot help.
                counters.failed_batches.fetch_add(1, Ordering::Relaxed);
                counters.sent.fetch_add(len, Ordering::Relaxed);
                return Err(format!(
                    "server returned {}: {}",
                    outcome.status,
                    truncate(&outcome.body, 200)
                ));
            }
            Err(err) if attempt < cfg.retries => {
                counters.retries.fetch_add(1, Ordering::Relaxed);
                attempt += 1;
                std::thread::sleep(backoff(attempt));
                let _ = err;
            }
            Err(err) => {
                counters.failed_batches.fetch_add(1, Ordering::Relaxed);
                return Err(err.message);
            }
        }
    }
}

fn backoff(attempt: u32) -> Duration {
    let millis = 25u64 << attempt.min(6);
    Duration::from_millis(millis.min(2_000))
}

fn truncate(value: &str, max: usize) -> String {
    if value.len() <= max {
        return value.to_string();
    }
    let mut end = max;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}...", &value[..end])
}
