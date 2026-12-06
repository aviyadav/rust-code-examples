//! The ingest pipeline: bounded ingress queue -> WAL writer thread -> batcher
//! thread -> block store.
//!
//! The first thread is the durability point: it encodes the batch for the WAL
//! and appends it before handing the points to the batcher. The second thread
//! accumulates points until a size or time threshold and writes blocks.
//!
//! Flush requests travel through the same queue as data, so a flush call is a
//! barrier: everything accepted before it is on disk when it returns.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::codec;
use crate::metrics::Metrics;
use crate::model::Point;
use crate::queue::{BoundedQueue, PushError};
use crate::store::Store;
use crate::wal::Wal;

/// Pipeline tuning.
#[derive(Debug, Clone)]
pub struct PipelineConfig {
    pub queue_capacity: usize,
    pub submit_timeout: Duration,
    pub max_batch_points: usize,
    pub flush_interval: Duration,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        PipelineConfig {
            queue_capacity: 32_768,
            submit_timeout: Duration::from_millis(50),
            max_batch_points: 8_192,
            flush_interval: Duration::from_millis(200),
        }
    }
}

/// Why an ingest was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitError {
    /// The queue stayed full for `submit_timeout`; the caller should retry.
    Busy,
    /// The pipeline is shutting down.
    Closed,
}

/// Result of a flush barrier.
#[derive(Debug, Clone, Default, Serialize)]
pub struct FlushReport {
    pub points: u64,
    pub blocks: u64,
    pub took_ms: f64,
}

enum Msg {
    Points(Vec<Point>),
    Flush(SyncSender<Result<FlushReport, String>>),
}

enum Work {
    Batch { points: Vec<Point>, seq: u64 },
    Flush(SyncSender<Result<FlushReport, String>>),
}

/// Handle to the running pipeline.
pub struct Pipeline {
    cfg: PipelineConfig,
    ingress: Arc<BoundedQueue<Msg>>,
    work: Arc<BoundedQueue<Work>>,
    metrics: Arc<Metrics>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Pipeline {
    pub fn new(
        cfg: PipelineConfig,
        store: Arc<Store>,
        wal: Option<Arc<Wal>>,
        metrics: Arc<Metrics>,
    ) -> Pipeline {
        let ingress = Arc::new(BoundedQueue::new(cfg.queue_capacity));
        let work = Arc::new(BoundedQueue::new(cfg.queue_capacity));
        metrics
            .pipeline_queue_capacity
            .store(cfg.queue_capacity as u64, Ordering::Relaxed);

        let writer = {
            let ingress = Arc::clone(&ingress);
            let work = Arc::clone(&work);
            let wal = wal.clone();
            let metrics = Arc::clone(&metrics);
            std::thread::Builder::new()
                .name("ingest-wal".into())
                .spawn(move || writer_loop(ingress, work, wal, metrics))
                .expect("spawn wal writer")
        };

        let flusher = {
            let work = Arc::clone(&work);
            let flusher = Flusher {
                store,
                wal,
                metrics: Arc::clone(&metrics),
                cfg: cfg.clone(),
            };
            std::thread::Builder::new()
                .name("ingest-flush".into())
                .spawn(move || flusher.run(work))
                .expect("spawn flusher")
        };

        Pipeline {
            cfg,
            ingress,
            work,
            metrics,
            threads: Mutex::new(vec![writer, flusher]),
        }
    }

    /// Number of batches waiting for the writer thread.
    pub fn queue_depth(&self) -> usize {
        self.ingress.len()
    }

    /// Queue a validated batch. Blocks for at most `submit_timeout`.
    pub fn submit(&self, points: Vec<Point>) -> Result<(), SubmitError> {
        if points.is_empty() {
            return Ok(());
        }
        let result = self
            .ingress
            .push_timeout(Msg::Points(points), self.cfg.submit_timeout);
        self.metrics
            .pipeline_queue_depth
            .store(self.ingress.len() as u64, Ordering::Relaxed);
        match result {
            Ok(()) => Ok(()),
            Err(PushError::Full) => {
                self.metrics
                    .ingest_rejected_busy
                    .fetch_add(1, Ordering::Relaxed);
                Err(SubmitError::Busy)
            }
            Err(PushError::Closed) => Err(SubmitError::Closed),
        }
    }

    /// Wait until everything accepted before this call is durable in a block.
    pub fn flush(&self, timeout: Duration) -> Result<FlushReport, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.ingress
            .push_timeout(Msg::Flush(tx), timeout)
            .map_err(|e| format!("flush rejected: {e:?}"))?;
        match rx.recv_timeout(timeout) {
            Ok(result) => result,
            Err(_) => Err("flush timed out".to_string()),
        }
    }

    /// Drain both stages and stop, flushing whatever is pending.
    pub fn shutdown(&self) {
        self.ingress.close();
        let writer = {
            let mut threads = self.threads.lock().unwrap_or_else(|e| e.into_inner());
            if threads.is_empty() {
                return;
            }
            threads.remove(0)
        };
        let _ = writer.join();
        self.work.close();
        let flusher = {
            let mut threads = self.threads.lock().unwrap_or_else(|e| e.into_inner());
            if threads.is_empty() {
                return;
            }
            threads.remove(0)
        };
        let _ = flusher.join();
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        // Shutdown is idempotent: the thread handles are gone after the first
        // call, so this only matters when a caller forgot to stop explicitly.
        self.ingress.close();
        self.work.close();
    }
}

fn writer_loop(
    ingress: Arc<BoundedQueue<Msg>>,
    work: Arc<BoundedQueue<Work>>,
    wal: Option<Arc<Wal>>,
    metrics: Arc<Metrics>,
) {
    while let Some(msg) = ingress.pop() {
        match msg {
            Msg::Points(points) => {
                let seq = match &wal {
                    Some(wal) => {
                        let encoded = codec::encode(&points, false);
                        match wal.append(&encoded) {
                            Ok(seq) => seq,
                            Err(err) => {
                                metrics.wal_errors.fetch_add(1, Ordering::Relaxed);
                                eprintln!("telemetryd: wal append failed: {err}");
                                0
                            }
                        }
                    }
                    None => 0,
                };
                if work.push(Work::Batch { points, seq }).is_err() {
                    return;
                }
            }
            Msg::Flush(ack) => {
                if work.push(Work::Flush(ack)).is_err() {
                    return;
                }
            }
        }
        metrics
            .pipeline_queue_depth
            .store(ingress.len() as u64, Ordering::Relaxed);
    }
    // No more work will arrive: let the flusher drain and exit.
    work.close();
}

struct Flusher {
    store: Arc<Store>,
    wal: Option<Arc<Wal>>,
    metrics: Arc<Metrics>,
    cfg: PipelineConfig,
}

impl Flusher {
    fn run(self, work: Arc<BoundedQueue<Work>>) {
        let mut pending: Vec<Point> = Vec::with_capacity(self.cfg.max_batch_points);
        let mut max_seq = 0u64;
        let mut last_flush = Instant::now();

        loop {
            let wait = if pending.is_empty() {
                Duration::from_millis(50)
            } else {
                self.cfg
                    .flush_interval
                    .saturating_sub(last_flush.elapsed())
                    .max(Duration::from_millis(1))
            };

            match work.pop_timeout(wait) {
                Some(Work::Batch { points, seq }) => {
                    pending.extend(points);
                    max_seq = max_seq.max(seq);
                    if pending.len() >= self.cfg.max_batch_points {
                        let _ = self.flush_pending(&mut pending, max_seq);
                        last_flush = Instant::now();
                    }
                }
                Some(Work::Flush(ack)) => {
                    let report = self.flush_pending(&mut pending, max_seq);
                    let _ = ack.send(report);
                    last_flush = Instant::now();
                }
                None => {
                    if !pending.is_empty() {
                        let _ = self.flush_pending(&mut pending, max_seq);
                        last_flush = Instant::now();
                    }
                    if work.is_closed() {
                        break;
                    }
                }
            }
        }

        if !pending.is_empty() {
            let _ = self.flush_pending(&mut pending, max_seq);
        }
        let _ = self.store.flush_index();
    }

    /// Persist `pending`, then move the WAL checkpoint forward so the records
    /// just written can be reclaimed.
    fn flush_pending(&self, pending: &mut Vec<Point>, max_seq: u64) -> Result<FlushReport, String> {
        if pending.is_empty() {
            return Ok(FlushReport::default());
        }
        let points = std::mem::take(pending);
        let count = points.len() as u64;
        let started = Instant::now();
        match self.store.write_batch(points) {
            Ok(outcome) => {
                self.metrics
                    .pipeline_batches
                    .fetch_add(1, Ordering::Relaxed);
                self.metrics
                    .pipeline_flush_points
                    .fetch_add(count, Ordering::Relaxed);
                if max_seq > 0 {
                    if let Some(wal) = &self.wal {
                        if let Err(err) = wal.checkpoint(max_seq) {
                            eprintln!("telemetryd: wal checkpoint failed: {err}");
                        }
                    }
                }
                let _ = self.store.flush_index();
                Ok(FlushReport {
                    points: count,
                    blocks: outcome.blocks as u64,
                    took_ms: started.elapsed().as_secs_f64() * 1000.0,
                })
            }
            Err(err) => {
                // The WAL is intentionally left un-checkpointed so a restart
                // replays these points instead of losing them.
                self.metrics.flush_errors.fetch_add(1, Ordering::Relaxed);
                Err(format!("write blocks: {err}"))
            }
        }
    }
}
