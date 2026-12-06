//! Write-ahead log: an append-only sequence of CRC-checked records grouped
//! into rotated segment files.
//!
//! Record layout (little endian): `[seq u64][len u32][crc32c u32][payload]`.
//! The sequence number lives in the record so recovery can resume numbering
//! without trusting file names or a separate manifest.
//!
//! `sync_mode` controls the durability/throughput trade-off:
//! * `none`     - never fsync; fastest, survives process crashes only.
//! * `interval` - fsync every `sync_interval_ms`; default, bounds data loss.
//! * `always`   - fsync before `append` returns; slowest, survives power loss.

mod replay;

pub use replay::{list_segments, replay, ReplayStats};

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::checksum::crc32c;
use crate::metrics::Metrics;

/// Bytes of framing per record.
pub const HEADER_LEN: usize = 16;
/// Hard ceiling for a single record so a corrupt length cannot drive a huge
/// allocation during replay.
pub const MAX_RECORD: usize = 64 << 20;

/// How aggressively appended data is fsynced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncMode {
    None,
    Interval,
    Always,
}

impl SyncMode {
    pub fn parse(s: &str) -> Result<SyncMode, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "interval" => Ok(SyncMode::Interval),
            "none" => Ok(SyncMode::None),
            "always" => Ok(SyncMode::Always),
            other => Err(format!("wal.sync_mode: unknown mode {other:?}")),
        }
    }
}

/// One segment file and its sequence range.
#[derive(Debug, Clone)]
pub struct SegmentInfo {
    pub id: u64,
    pub path: PathBuf,
    pub first_seq: u64,
    pub last_seq: u64,
    pub size: u64,
}

/// Static WAL configuration.
#[derive(Debug, Clone)]
pub struct WalConfig {
    pub dir: PathBuf,
    pub segment_bytes: u64,
    pub sync_mode: SyncMode,
    pub sync_interval: Duration,
    /// First sequence number to assign when the log is empty. Recovery passes
    /// `checkpoint.flushed_seq + 1` so numbering stays monotonic across
    /// restarts even after segments were reclaimed.
    pub start_seq: u64,
}

impl WalConfig {
    pub fn new(dir: impl Into<PathBuf>) -> WalConfig {
        WalConfig {
            dir: dir.into(),
            segment_bytes: 64 << 20,
            sync_mode: SyncMode::Interval,
            sync_interval: Duration::from_millis(50),
            start_seq: 1,
        }
    }
}

struct Inner {
    writer: Option<BufWriter<File>>,
    segment_id: u64,
    segment_size: u64,
    total_size: u64,
    seq: u64,
    segments: Vec<SegmentInfo>,
    closed: bool,
}

/// The append-only log. Safe to share across threads.
pub struct Wal {
    cfg: WalConfig,
    inner: Mutex<Inner>,
    stop: Arc<(Mutex<bool>, Condvar)>,
    sync_thread: Mutex<Option<JoinHandle<()>>>,
    metrics: Arc<Metrics>,
}

impl Wal {
    /// Open (or create) the log directory. Call [`replay`] first when the log
    /// may contain records that were never flushed to blocks.
    pub fn open(cfg: WalConfig, metrics: Arc<Metrics>) -> io::Result<Arc<Wal>> {
        fs::create_dir_all(&cfg.dir)?;
        let mut segments = list_segments(&cfg.dir)?;
        segments.sort_by_key(|s| s.id);

        let (segment_id, seq) = match segments.last() {
            Some(last) => (
                last.id,
                last.last_seq.max(cfg.start_seq.saturating_sub(1)) + 1,
            ),
            None => (1, cfg.start_seq.max(1)),
        };
        let (file, size) = open_segment_file(&cfg.dir, segment_id, segments.last().is_some())?;

        if let Some(last) = segments.last_mut() {
            if last.id == segment_id {
                last.size = size;
            }
        } else {
            segments.push(SegmentInfo {
                id: segment_id,
                path: segment_path(&cfg.dir, segment_id),
                first_seq: 0,
                last_seq: 0,
                size,
            });
        }

        let total_size = segments.iter().map(|s| s.size).sum();
        let wal = Arc::new(Wal {
            cfg,
            inner: Mutex::new(Inner {
                writer: Some(BufWriter::with_capacity(256 << 10, file)),
                segment_id,
                segment_size: size,
                total_size,
                seq,
                segments,
                closed: false,
            }),
            stop: Arc::new((Mutex::new(false), Condvar::new())),
            sync_thread: Mutex::new(None),
            metrics,
        });
        wal.publish_gauges();
        wal.start_sync_thread();
        Ok(wal)
    }

    fn start_sync_thread(self: &Arc<Self>) {
        if self.cfg.sync_mode != SyncMode::Interval || self.cfg.sync_interval.is_zero() {
            return;
        }
        let wal = Arc::clone(self);
        let stop = Arc::clone(&self.stop);
        let handle = std::thread::Builder::new()
            .name("wal-sync".into())
            .spawn(move || {
                let (lock, cvar) = &*stop;
                let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if *guard {
                        return;
                    }
                    let (next, _) = cvar
                        .wait_timeout(guard, wal.cfg.sync_interval)
                        .unwrap_or_else(|e| e.into_inner());
                    guard = next;
                    if *guard {
                        return;
                    }
                    drop(guard);
                    let _ = wal.sync();
                    guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                }
            })
            .ok();
        if let Ok(mut slot) = self.sync_thread.lock() {
            *slot = handle;
        }
    }

    /// Append one encoded batch and return its sequence number.
    pub fn append(&self, payload: &[u8]) -> io::Result<u64> {
        if payload.len() > MAX_RECORD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("wal: record of {} bytes exceeds limit", payload.len()),
            ));
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "wal: closed"));
        }

        let needed = (HEADER_LEN + payload.len()) as u64;
        if inner.segment_size > 0 && inner.segment_size + needed > self.cfg.segment_bytes {
            self.rotate(&mut inner)?;
        }

        let seq = inner.seq;
        inner.seq += 1;

        let mut header = [0u8; HEADER_LEN];
        header[0..8].copy_from_slice(&seq.to_le_bytes());
        header[8..12].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        header[12..16].copy_from_slice(&crc32c(payload).to_le_bytes());

        {
            let writer = inner
                .writer
                .as_mut()
                .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "wal: no writer"))?;
            writer.write_all(&header)?;
            writer.write_all(payload)?;
        }

        inner.segment_size += needed;
        inner.total_size += needed;
        let segment_size = inner.segment_size;
        if let Some(last) = inner.segments.last_mut() {
            if last.first_seq == 0 {
                last.first_seq = seq;
            }
            last.last_seq = seq;
            last.size = segment_size;
        }

        self.metrics.wal_appends.fetch_add(1, Ordering::Relaxed);
        self.metrics.wal_bytes.fetch_add(needed, Ordering::Relaxed);

        if self.cfg.sync_mode == SyncMode::Always {
            self.sync_locked(&mut inner)?;
        }
        let total = inner.total_size;
        drop(inner);
        self.metrics.wal_size.store(total, Ordering::Relaxed);
        Ok(seq)
    }

    fn rotate(&self, inner: &mut Inner) -> io::Result<()> {
        self.sync_locked(inner)?;
        if let Some(writer) = inner.writer.take() {
            let file = writer.into_inner().map_err(|e| e.into_error())?;
            drop(file);
        }
        let next = inner.segment_id + 1;
        let (file, size) = open_segment_file(&self.cfg.dir, next, false)?;
        inner.writer = Some(BufWriter::with_capacity(256 << 10, file));
        inner.segment_id = next;
        inner.segment_size = size;
        inner.segments.push(SegmentInfo {
            id: next,
            path: segment_path(&self.cfg.dir, next),
            first_seq: 0,
            last_seq: 0,
            size,
        });
        Ok(())
    }

    /// Flush buffered bytes and fsync the active segment.
    pub fn sync(&self) -> io::Result<()> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed {
            return Ok(());
        }
        self.sync_locked(&mut inner)
    }

    fn sync_locked(&self, inner: &mut Inner) -> io::Result<()> {
        let Some(writer) = inner.writer.as_mut() else {
            return Ok(());
        };
        let start = Instant::now();
        writer.flush()?;
        writer.get_ref().sync_data()?;
        self.metrics.wal_syncs.fetch_add(1, Ordering::Relaxed);
        self.metrics.wal_sync_latency.observe(start.elapsed());
        Ok(())
    }

    /// Current sequence the next append will use.
    pub fn next_seq(&self) -> u64 {
        self.inner.lock().map(|i| i.seq).unwrap_or(0)
    }

    /// Highest sequence observed, or 0 for a fresh log.
    pub fn last_seq(&self) -> u64 {
        self.inner
            .lock()
            .map(|i| i.seq.saturating_sub(1))
            .unwrap_or(0)
    }

    pub fn segments(&self) -> Vec<SegmentInfo> {
        self.inner
            .lock()
            .map(|i| i.segments.clone())
            .unwrap_or_default()
    }

    /// Delete whole segments whose records are all at or below `up_to_seq`.
    /// The active segment is retained. Returns (segments removed, bytes freed).
    pub fn checkpoint(&self, up_to_seq: u64) -> io::Result<(usize, u64)> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed {
            return Ok((0, 0));
        }
        let active = inner.segment_id;
        let mut removed = 0usize;
        let mut freed = 0u64;
        let mut kept = Vec::with_capacity(inner.segments.len());
        for seg in inner.segments.drain(..) {
            let complete = seg.id != active && seg.last_seq > 0 && seg.last_seq <= up_to_seq;
            if complete {
                match fs::remove_file(&seg.path) {
                    Ok(()) => {
                        removed += 1;
                        freed += seg.size;
                        continue;
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        removed += 1;
                        freed += seg.size;
                        continue;
                    }
                    Err(_) => {}
                }
            }
            kept.push(seg);
        }
        inner.segments = kept;
        inner.total_size = inner.total_size.saturating_sub(freed);
        self.metrics
            .wal_truncated
            .fetch_add(removed as u64, Ordering::Relaxed);
        let total = inner.total_size;
        drop(inner);
        // Persist the resume point before the caller treats the flush as done,
        // so a restart never re-ingests records that are already in blocks.
        write_checkpoint(&self.cfg.dir, up_to_seq)?;
        self.metrics.wal_size.store(total, Ordering::Relaxed);
        self.publish_gauges();
        Ok((removed, freed))
    }

    /// Flush, fsync and close. Idempotent.
    pub fn close(&self) -> io::Result<()> {
        {
            let (lock, cvar) = &*self.stop;
            if let Ok(mut flag) = lock.lock() {
                *flag = true;
                cvar.notify_all();
            }
        }
        if let Some(handle) = self.sync_thread.lock().ok().and_then(|mut h| h.take()) {
            let _ = handle.join();
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed {
            return Ok(());
        }
        self.sync_locked(&mut inner)?;
        if let Some(writer) = inner.writer.take() {
            let file = writer.into_inner().map_err(|e| e.into_error())?;
            file.sync_all()?;
        }
        inner.closed = true;
        Ok(())
    }

    fn publish_gauges(&self) {
        if let Ok(inner) = self.inner.lock() {
            self.metrics
                .wal_size
                .store(inner.total_size, Ordering::Relaxed);
            self.metrics
                .wal_segments
                .store(inner.segments.len() as u64, Ordering::Relaxed);
        }
    }
}

impl Drop for Wal {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.stop;
        if let Ok(mut flag) = lock.lock() {
            *flag = true;
            cvar.notify_all();
        }
    }
}

fn open_segment_file(dir: &Path, id: u64, append: bool) -> io::Result<(File, u64)> {
    let path = segment_path(dir, id);
    let mut opts = OpenOptions::new();
    opts.create(true).write(true);
    if append {
        opts.append(true);
    } else {
        opts.truncate(true);
    }
    let file = opts.open(&path)?;
    let size = file.metadata()?.len();
    Ok((file, size))
}

pub(crate) fn segment_path(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("wal-{id:016x}.log"))
}

pub(crate) fn parse_segment_id(name: &str) -> Option<u64> {
    let hex = name.strip_prefix("wal-")?.strip_suffix(".log")?;
    u64::from_str_radix(hex, 16).ok()
}

/// File inside the WAL directory holding the highest flushed sequence number.
pub const CHECKPOINT_FILE: &str = "checkpoint.seq";

/// Highest sequence number known to be persisted in blocks. Zero means the log
/// has never been checkpointed.
pub fn read_checkpoint(dir: &Path) -> io::Result<u64> {
    match fs::read_to_string(dir.join(CHECKPOINT_FILE)) {
        Ok(raw) => Ok(raw.trim().parse().unwrap_or(0)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(e),
    }
}

fn write_checkpoint(dir: &Path, seq: u64) -> io::Result<()> {
    let path = dir.join(CHECKPOINT_FILE);
    let tmp = dir.join(format!("{CHECKPOINT_FILE}.tmp"));
    fs::write(&tmp, format!("{seq}\n"))?;
    fs::rename(&tmp, &path)
}

/// A `Periodic` helper used by tests to wait for background flushes.
pub fn wait_until<F: FnMut() -> bool>(timeout: Duration, mut cond: F) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if cond() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "telemetryd-wal-{}-{}-{}",
            tag,
            std::process::id(),
            Instant::now().elapsed().as_nanos()
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn append_and_replay_roundtrip() {
        let dir = temp_dir("roundtrip");
        let cfg = WalConfig {
            sync_mode: SyncMode::None,
            ..WalConfig::new(&dir)
        };
        let metrics = Arc::new(Metrics::new());
        let wal = Wal::open(cfg.clone(), Arc::clone(&metrics)).unwrap();
        for i in 0..10 {
            wal.append(format!("payload-{i}").as_bytes()).unwrap();
        }
        wal.close().unwrap();

        let mut seen = Vec::new();
        let stats = replay(&dir, 1, |seq, payload| {
            seen.push((seq, String::from_utf8(payload.to_vec()).unwrap()));
            Ok(())
        })
        .unwrap();
        assert_eq!(stats.records, 10);
        assert_eq!(seen.len(), 10);
        assert_eq!(seen[9].0, 10);
        assert_eq!(seen[0].1, "payload-0");
        assert_eq!(stats.last_seq, 10);
        assert!(!stats.torn_tail);
    }

    #[test]
    fn rotation_creates_multiple_segments() {
        let dir = temp_dir("rotate");
        let cfg = WalConfig {
            segment_bytes: 200,
            sync_mode: SyncMode::None,
            ..WalConfig::new(&dir)
        };
        let wal = Wal::open(cfg, Arc::new(Metrics::new())).unwrap();
        for _ in 0..20 {
            wal.append(&[7u8; 64]).unwrap();
        }
        wal.close().unwrap();
        let segs = list_segments(&dir).unwrap();
        assert!(segs.len() > 1, "expected rotation, got {segs:?}");
        let mut count = 0;
        replay(&dir, 1, |_, _| {
            count += 1;
            Ok(())
        })
        .unwrap();
        assert_eq!(count, 20);
    }

    #[test]
    fn torn_tail_is_truncated() {
        let dir = temp_dir("torn");
        let cfg = WalConfig {
            sync_mode: SyncMode::None,
            ..WalConfig::new(&dir)
        };
        let wal = Wal::open(cfg, Arc::new(Metrics::new())).unwrap();
        wal.append(b"first").unwrap();
        wal.close().unwrap();

        // Simulate a crash mid-write: append a partial record.
        let seg = list_segments(&dir).unwrap().pop().unwrap();
        let mut f = OpenOptions::new().append(true).open(&seg.path).unwrap();
        f.write_all(&[9u8; 5]).unwrap();
        drop(f);

        let mut payloads = Vec::new();
        let stats = replay(&dir, 1, |_, p| {
            payloads.push(p.to_vec());
            Ok(())
        })
        .unwrap();
        assert!(stats.torn_tail);
        assert_eq!(payloads, vec![b"first".to_vec()]);
        // A second replay must see a clean log again.
        let stats = replay(&dir, 1, |_, _| Ok(())).unwrap();
        assert!(!stats.torn_tail);
        assert_eq!(stats.records, 1);
    }

    #[test]
    fn checkpoint_reclaims_old_segments() {
        let dir = temp_dir("checkpoint");
        let cfg = WalConfig {
            segment_bytes: 120,
            sync_mode: SyncMode::None,
            ..WalConfig::new(&dir)
        };
        let wal = Wal::open(cfg, Arc::new(Metrics::new())).unwrap();
        for _ in 0..10 {
            wal.append(&[1u8; 40]).unwrap();
        }
        let before = wal.segments().len();
        assert!(before > 2);
        let (removed, _) = wal.checkpoint(8).unwrap();
        assert!(removed > 0);
        assert!(wal.segments().len() < before);
        wal.close().unwrap();
    }
}
