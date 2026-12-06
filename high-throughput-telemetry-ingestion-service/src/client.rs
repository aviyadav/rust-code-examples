//! Blocking client SDK with a bounded local buffer, background batching and
//! retry with backoff.
//!
//! `enqueue` never blocks: when the local buffer is full the point is dropped
//! and counted, mirroring how agents should behave at the edge. `flush` is a
//! two-part operation - drain the local buffer, then ask the server to persist
//! everything it has accepted - which makes examples and tests deterministic.

pub mod transport;
mod worker;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use serde::Serialize;

use crate::model::Point;
use transport::{build_query, Transport};

/// Client tuning.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub base_url: String,
    pub tenant: String,
    pub api_key: Option<String>,
    /// Points per HTTP request.
    pub batch_size: usize,
    /// Maximum time a point waits before the batch is sent.
    pub flush_interval: Duration,
    /// Capacity of the in-process buffer; `enqueue` drops beyond this.
    pub buffer_size: usize,
    pub timeout: Duration,
    /// Retries per request for 429/5xx/transport failures.
    pub retries: u32,
}

impl Default for ClientConfig {
    fn default() -> Self {
        ClientConfig {
            base_url: "http://127.0.0.1:8080".to_string(),
            tenant: String::new(),
            api_key: None,
            batch_size: 500,
            flush_interval: Duration::from_millis(200),
            buffer_size: 20_000,
            timeout: Duration::from_secs(10),
            retries: 3,
        }
    }
}

#[derive(Default)]
pub(crate) struct Counters {
    pub enqueued: AtomicU64,
    pub sent: AtomicU64,
    pub accepted: AtomicU64,
    pub rejected: AtomicU64,
    pub retries: AtomicU64,
    pub dropped: AtomicU64,
    pub failed_batches: AtomicU64,
    pub requests: AtomicU64,
}

/// Snapshot of client-side counters.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ClientStats {
    pub enqueued: u64,
    pub sent: u64,
    pub accepted: u64,
    pub rejected: u64,
    pub retries: u64,
    pub dropped: u64,
    pub failed_batches: u64,
    pub requests: u64,
}

#[allow(clippy::large_enum_variant)]
pub(crate) enum Msg {
    Point(Point),
    Flush(SyncSender<Result<(), String>>),
}

/// Why a point was not buffered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnqueueError {
    /// The local buffer is full; the point was dropped.
    Full,
    /// The client has been closed.
    Closed,
}

/// A client handle. Cloning is not supported: share it behind `Arc`.
pub struct Client {
    cfg: ClientConfig,
    tx: Option<SyncSender<Msg>>,
    worker: Option<JoinHandle<()>>,
    counters: Arc<Counters>,
    read: Transport,
}

impl Client {
    pub fn new(cfg: ClientConfig) -> Result<Client, String> {
        if cfg.base_url.trim().is_empty() {
            return Err("client: base_url is required".into());
        }
        if cfg.batch_size == 0 {
            return Err("client: batch_size must be > 0".into());
        }
        let capacity = cfg.buffer_size.max(1);
        let (tx, rx) = sync_channel::<Msg>(capacity);

        let counters = Arc::new(Counters::default());
        let transport = Transport::new(&cfg.base_url, cfg.api_key.as_deref(), cfg.timeout);
        let worker = worker::spawn(rx, transport, cfg.clone(), Arc::clone(&counters))?;
        let read = Transport::new(&cfg.base_url, cfg.api_key.as_deref(), cfg.timeout);

        Ok(Client {
            cfg,
            tx: Some(tx),
            worker: Some(worker),
            counters,
            read,
        })
    }

    pub fn config(&self) -> &ClientConfig {
        &self.cfg
    }

    /// Buffer one point. Returns [`EnqueueError::Full`] instead of blocking.
    pub fn enqueue(&self, point: Point) -> Result<(), EnqueueError> {
        let tx = self.tx.as_ref().ok_or(EnqueueError::Closed)?;
        match tx.try_send(Msg::Point(point)) {
            Ok(()) => {
                self.counters.enqueued.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            Err(std::sync::mpsc::TrySendError::Full(_)) => {
                self.counters.dropped.fetch_add(1, Ordering::Relaxed);
                Err(EnqueueError::Full)
            }
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => Err(EnqueueError::Closed),
        }
    }

    /// Buffer many points, returning how many were dropped.
    pub fn enqueue_many<I: IntoIterator<Item = Point>>(&self, points: I) -> u64 {
        let mut dropped = 0;
        for point in points {
            if self.enqueue(point).is_err() {
                dropped += 1;
            }
        }
        dropped
    }

    /// Drain the local buffer, then force a server-side flush so every point
    /// accepted so far is durable when this returns.
    pub fn flush(&self, timeout: Duration) -> Result<(), String> {
        let tx = self.tx.as_ref().ok_or("client is closed")?;
        let (ack_tx, ack_rx) = sync_channel(1);
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match tx.try_send(Msg::Flush(ack_tx.clone())) {
                Ok(()) => break,
                Err(std::sync::mpsc::TrySendError::Full(_)) => {
                    if std::time::Instant::now() >= deadline {
                        return Err("flush timed out waiting for buffer space".into());
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(std::sync::mpsc::TrySendError::Disconnected(_)) => {
                    return Err("client is closed".into())
                }
            }
        }
        match ack_rx.recv_timeout(timeout) {
            Ok(Ok(())) => {}
            Ok(Err(err)) => return Err(err),
            Err(_) => return Err("flush timed out".into()),
        }

        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        let path = format!(
            "/v1/flush?timeout_ms={}",
            remaining.as_millis().clamp(100, 120_000)
        );
        let outcome = self.read.post(&path, "{}").map_err(|e| e.message)?;
        if outcome.is_success() {
            Ok(())
        } else {
            Err(format!(
                "server flush failed with {}: {}",
                outcome.status, outcome.body
            ))
        }
    }

    /// Run a query against the service and return the decoded JSON body.
    pub fn query(&self, params: &[(&str, &str)]) -> Result<serde_json::Value, String> {
        let path = format!("/v1/query?{}", build_query(params));
        let outcome = self.read.get(&path).map_err(|e| e.message)?;
        if !outcome.is_success() {
            return Err(format!(
                "query failed with {}: {}",
                outcome.status, outcome.body
            ));
        }
        outcome.json()
    }

    /// Server counters, useful for verifying that nothing was lost.
    pub fn server_stats(&self) -> Result<serde_json::Value, String> {
        let outcome = self.read.get("/v1/stats").map_err(|e| e.message)?;
        if !outcome.is_success() {
            return Err(format!("stats failed with {}", outcome.status));
        }
        outcome.json()
    }

    pub fn stats(&self) -> ClientStats {
        let c = &self.counters;
        ClientStats {
            enqueued: c.enqueued.load(Ordering::Relaxed),
            sent: c.sent.load(Ordering::Relaxed),
            accepted: c.accepted.load(Ordering::Relaxed),
            rejected: c.rejected.load(Ordering::Relaxed),
            retries: c.retries.load(Ordering::Relaxed),
            dropped: c.dropped.load(Ordering::Relaxed),
            failed_batches: c.failed_batches.load(Ordering::Relaxed),
            requests: c.requests.load(Ordering::Relaxed),
        }
    }

    /// Stop the worker after flushing whatever is buffered.
    pub fn close(&mut self) {
        drop(self.tx.take());
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.tx.is_some() {
            self.close();
        }
    }
}

/// Helper for building the client used by examples: `--url`/`--tenant` aware.
pub fn client_for(base_url: &str, tenant: &str, api_key: Option<String>) -> Result<Client, String> {
    Client::new(ClientConfig {
        base_url: base_url.to_string(),
        tenant: tenant.to_string(),
        api_key,
        ..ClientConfig::default()
    })
}
