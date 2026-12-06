//! Service wiring: configuration -> metrics, block store, WAL, pipeline,
//! recovery and the maintenance loop. The HTTP layer only talks to this type,
//! which keeps transport concerns out of the storage path.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::codec;
use crate::config::Config;
use crate::metrics::Metrics;
use crate::model::{Limits, Point};
use crate::pipeline::{FlushReport, Pipeline, PipelineConfig};
use crate::query::{self, Query, QueryResult};
use crate::ratelimit::RateLimiter;
use crate::store::{Store, StoreConfig};
use crate::timeutil::now_nanos;
use crate::wal::{self, SyncMode, Wal, WalConfig};

/// What recovery found when the service started.
#[derive(Debug, Clone, Default)]
pub struct RecoveryReport {
    /// Highest sequence number already persisted before this start.
    pub resumed_from: u64,
    /// WAL records replayed into blocks.
    pub records: u64,
    /// Points written during replay.
    pub points: u64,
    /// True when an interrupted write was truncated from the tail.
    pub torn_tail: bool,
}

/// Resolved identity for an ingest request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Auth {
    /// Authentication is disabled; the tenant comes from the payload.
    Open,
    /// The request authenticated as this tenant.
    Tenant(String),
}

/// The running service.
pub struct Service {
    pub config: Config,
    pub metrics: Arc<Metrics>,
    pub store: Arc<Store>,
    pub wal: Option<Arc<Wal>>,
    pub pipeline: Pipeline,
    pub limits: Limits,
    pub recovery: RecoveryReport,
    rate: Option<RateLimiter>,
    stop: Arc<AtomicBool>,
    maintenance: Mutex<Option<JoinHandle<()>>>,
}

impl Service {
    /// Open storage, replay unflushed WAL records, then start the pipeline.
    pub fn start(config: Config) -> Result<Arc<Service>, String> {
        let metrics = Arc::new(Metrics::new());
        let started = Instant::now();

        let store = Store::open(
            StoreConfig {
                root: config.blocks_dir(),
                compress: config.storage.compress,
                max_points_per_block: config.storage.max_points_per_block,
                retention_hours: config.storage.retention_hours,
                fsync: config.storage.fsync,
            },
            Arc::clone(&metrics),
        )
        .map_err(|e| format!("open block store: {e}"))?;

        let mut recovery = RecoveryReport::default();
        let mut start_seq = 1u64;

        if config.wal.enabled {
            let dir = config.wal_dir();
            std::fs::create_dir_all(&dir).map_err(|e| format!("create wal dir: {e}"))?;
            let resume = wal::read_checkpoint(&dir).map_err(|e| format!("read checkpoint: {e}"))?;
            recovery.resumed_from = resume;

            let mut buffer: Vec<Point> = Vec::with_capacity(65_536);
            let mut written: u64 = 0;
            let stats = wal::replay(&dir, resume + 1, |_seq, payload| {
                codec::decode(payload, &mut buffer)
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
                if buffer.len() >= 65_536 {
                    written += buffer.len() as u64;
                    store
                        .write_batch(std::mem::take(&mut buffer))
                        .map_err(|e| io::Error::other(e.to_string()))?;
                }
                Ok(())
            })
            .map_err(|e| format!("replay wal: {e}"))?;

            if !buffer.is_empty() {
                written += buffer.len() as u64;
                store
                    .write_batch(buffer)
                    .map_err(|e| format!("write recovered blocks: {e}"))?;
            }

            recovery.records = stats.replayed;
            recovery.points = written;
            recovery.torn_tail = stats.torn_tail;
            metrics
                .wal_recovered
                .store(stats.replayed, Ordering::Relaxed);
            start_seq = stats.last_seq.max(resume) + 1;
        }

        let wal = if config.wal.enabled {
            let mode = SyncMode::parse(&config.wal.sync_mode)
                .map_err(|e| format!("wal.sync_mode: {e}"))?;
            let wal = Wal::open(
                WalConfig {
                    dir: config.wal_dir(),
                    segment_bytes: config.wal.segment_bytes,
                    sync_mode: mode,
                    sync_interval: config.wal_sync_interval(),
                    start_seq,
                },
                Arc::clone(&metrics),
            )
            .map_err(|e| format!("open wal: {e}"))?;
            // Records replayed above are now in blocks: reclaim them.
            if recovery.records > 0 {
                let _ = wal.checkpoint(recovery.resumed_from.max(start_seq - 1));
            }
            Some(wal)
        } else {
            None
        };

        let pipeline = Pipeline::new(
            PipelineConfig {
                queue_capacity: config.pipeline.queue_size,
                submit_timeout: config.submit_timeout(),
                max_batch_points: config.pipeline.max_batch_points,
                flush_interval: config.flush_interval(),
            },
            Arc::clone(&store),
            wal.clone(),
            Arc::clone(&metrics),
        );

        let rate = RateLimiter::new(config.rate_limit.events_per_second, config.rate_limit.burst);

        let service = Arc::new(Service {
            limits: config.model_limits(),
            config,
            metrics,
            store,
            wal,
            pipeline,
            recovery,
            rate,
            stop: Arc::new(AtomicBool::new(false)),
            maintenance: Mutex::new(None),
        });

        service.start_maintenance();
        eprintln!(
            "telemetryd: ready in {:.1} ms (recovered {} records / {} points, resumed_from={})",
            started.elapsed().as_secs_f64() * 1000.0,
            service.recovery.records,
            service.recovery.points,
            service.recovery.resumed_from
        );
        Ok(service)
    }

    fn start_maintenance(self: &Arc<Self>) {
        let service = Arc::clone(self);
        let handle = std::thread::Builder::new()
            .name("maintenance".into())
            .spawn(move || {
                while !service.stop.load(Ordering::Relaxed) {
                    for _ in 0..600 {
                        if service.stop.load(Ordering::Relaxed) {
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(500));
                    }
                    let removed = match service.store.enforce_retention(now_nanos()) {
                        Ok(n) => n,
                        Err(err) => {
                            eprintln!("telemetryd: retention pass failed: {err}");
                            0
                        }
                    };
                    if removed > 0 {
                        eprintln!("telemetryd: retention removed {removed} block(s)");
                    }
                    let _ = service.store.flush_index();
                }
            })
            .ok();
        if let Ok(mut slot) = self.maintenance.lock() {
            *slot = handle;
        }
    }

    /// Queue a validated batch for durability and storage.
    pub fn submit(&self, points: Vec<Point>) -> Result<(), crate::pipeline::SubmitError> {
        self.pipeline.submit(points)
    }

    /// Barrier: everything accepted before this call is in a block when it
    /// returns successfully.
    pub fn flush(&self, timeout: Duration) -> Result<FlushReport, String> {
        self.pipeline.flush(timeout)
    }

    pub fn query(&self, q: &Query) -> io::Result<QueryResult> {
        query::execute(&self.store, q, self.config.query.max_points)
    }

    /// Resolve the caller's identity. `None` means the key was rejected.
    pub fn authenticate(&self, key: Option<&str>) -> Option<Auth> {
        if self.config.auth.api_keys.is_empty() {
            return Some(Auth::Open);
        }
        let key = key?;
        self.config
            .tenant_for_key(key)
            .map(|tenant| Auth::Tenant(tenant.to_string()))
    }

    /// Returns the retry delay in seconds when the tenant is over its limit.
    pub fn rate_check(&self, tenant: &str, events: u64) -> Result<(), u64> {
        match &self.rate {
            Some(limiter) if !limiter.allow(tenant, events) => {
                Err(limiter.retry_after_secs(tenant))
            }
            _ => Ok(()),
        }
    }

    /// Flush, stop the pipeline, and close the WAL. Safe to call twice.
    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.flush(Duration::from_secs(10));
        self.pipeline.shutdown();
        let _ = self.store.flush_index();
        if let Some(wal) = &self.wal {
            if let Err(err) = wal.close() {
                eprintln!("telemetryd: closing wal: {err}");
            }
        }
        let handle = self
            .maintenance
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        if let Some(handle) = handle {
            let _ = handle.join();
        }
    }
}
