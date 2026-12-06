//! Block store: immutable files partitioned by tenant, signal kind and hour,
//! plus an append-only JSONL index that makes queries cheap.
//!
//! The index is a cache, never the source of truth. On startup every `.tlm`
//! file that is missing from the index is re-registered from its header, so a
//! crash between "block renamed into place" and "index line written" costs
//! nothing but a rescan.

pub mod block;

mod write;

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::metrics::Metrics;

pub use write::WriteOutcome;

/// One block file and the summary needed to skip it during a query.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct IndexEntry {
    /// Path relative to the store root, using `/` separators.
    pub path: String,
    pub tenant: String,
    pub kind: String,
    pub min_ts: i64,
    pub max_ts: i64,
    pub count: u64,
    pub bytes: u64,
}

/// Store configuration.
#[derive(Debug, Clone)]
pub struct StoreConfig {
    pub root: PathBuf,
    pub compress: bool,
    pub max_points_per_block: usize,
    pub retention_hours: u64,
    /// fsync index lines and block files. Off by default: the WAL is the
    /// durability boundary, the store is rebuilt from it after a crash.
    pub fsync: bool,
}

impl StoreConfig {
    pub fn new(root: impl Into<PathBuf>) -> StoreConfig {
        StoreConfig {
            root: root.into(),
            compress: true,
            max_points_per_block: 1 << 16,
            retention_hours: 72,
            fsync: false,
        }
    }
}

struct State {
    entries: Vec<IndexEntry>,
    known: HashSet<String>,
    index: Option<BufWriter<File>>,
    appended: u64,
}

/// A block store. Cheap to share across threads.
pub struct Store {
    cfg: StoreConfig,
    state: Mutex<State>,
    metrics: Arc<Metrics>,
    part_seq: AtomicU64,
}

/// Aggregate store statistics for `/v1/stats`.
#[derive(Debug, Clone, Serialize)]
pub struct StoreStats {
    pub root: String,
    pub blocks: u64,
    pub bytes: u64,
    pub points: u64,
    pub index_entries: usize,
}

impl Store {
    pub fn open(cfg: StoreConfig, metrics: Arc<Metrics>) -> io::Result<Arc<Store>> {
        fs::create_dir_all(&cfg.root)?;
        let index_path = cfg.root.join("index.jsonl");

        let mut entries = load_index(&index_path)?;
        // Drop entries whose file disappeared (manual cleanup, partial copy).
        entries.retain(|e| cfg.root.join(&e.path).is_file());

        let mut known: HashSet<String> = entries.iter().map(|e| e.path.clone()).collect();
        let mut recovered = 0usize;
        for rel in walk_blocks(&cfg.root)? {
            if known.contains(&rel) {
                continue;
            }
            if let Some(entry) = entry_from_file(&cfg.root, &rel) {
                known.insert(rel.clone());
                entries.push(entry);
                recovered += 1;
            }
        }

        let index = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&index_path)?;
        let store = Arc::new(Store {
            cfg,
            state: Mutex::new(State {
                entries,
                known,
                index: Some(BufWriter::new(index)),
                appended: 0,
            }),
            metrics,
            part_seq: AtomicU64::new(1),
        });

        if recovered > 0 {
            store.rewrite_index()?;
        }
        store.refresh_gauges();
        Ok(store)
    }

    pub(crate) fn metrics(&self) -> &Metrics {
        &self.metrics
    }

    pub fn root(&self) -> &Path {
        &self.cfg.root
    }

    pub fn config(&self) -> &StoreConfig {
        &self.cfg
    }

    /// Snapshot of the index; queries filter this in memory.
    pub fn entries(&self) -> Vec<IndexEntry> {
        match self.state.lock() {
            Ok(st) => st.entries.clone(),
            Err(poisoned) => poisoned.into_inner().entries.clone(),
        }
    }

    /// Flush buffered index lines and compact the file if it has grown stale.
    pub fn flush_index(&self) -> io::Result<()> {
        let mut st = match self.state.lock() {
            Ok(st) => st,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(index) = st.index.as_mut() {
            index.flush()?;
            if self.cfg.fsync {
                index.get_ref().sync_data()?;
            }
        }
        let appended = st.appended;
        let live = st.entries.len() as u64;
        if appended > live * 2 + 1024 {
            drop(st);
            self.rewrite_index()?;
        }
        Ok(())
    }

    fn rewrite_index(&self) -> io::Result<()> {
        let mut st = match self.state.lock() {
            Ok(st) => st,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(index) = st.index.take() {
            let _ = index.into_inner();
        }
        let path = self.cfg.root.join("index.jsonl");
        let tmp = self.cfg.root.join("index.jsonl.tmp");
        {
            let file = File::create(&tmp)?;
            let mut writer = BufWriter::new(file);
            for entry in &st.entries {
                serde_json::to_writer(&mut writer, entry).map_err(io::Error::other)?;
                writer.write_all(b"\n")?;
            }
            writer.flush()?;
            if self.cfg.fsync {
                writer.get_ref().sync_all()?;
            }
        }
        fs::rename(&tmp, &path)?;
        st.index = Some(BufWriter::new(OpenOptions::new().append(true).open(&path)?));
        st.appended = 0;
        Ok(())
    }

    /// Delete blocks that are entirely older than the retention window.
    pub fn enforce_retention(&self, now_ns: i64) -> io::Result<usize> {
        if self.cfg.retention_hours == 0 {
            return Ok(0);
        }
        let cutoff = now_ns.saturating_sub((self.cfg.retention_hours as i64) * 3_600_000_000_000);
        let doomed: Vec<IndexEntry> = {
            let st = match self.state.lock() {
                Ok(st) => st,
                Err(poisoned) => poisoned.into_inner(),
            };
            st.entries
                .iter()
                .filter(|e| e.max_ts < cutoff)
                .cloned()
                .collect()
        };
        if doomed.is_empty() {
            return Ok(0);
        }
        for entry in &doomed {
            let _ = fs::remove_file(self.cfg.root.join(&entry.path));
        }
        {
            let mut st = match self.state.lock() {
                Ok(st) => st,
                Err(poisoned) => poisoned.into_inner(),
            };
            st.entries.retain(|e| e.max_ts >= cutoff);
            for entry in &doomed {
                st.known.remove(&entry.path);
            }
        }
        self.rewrite_index()?;
        self.refresh_gauges();
        Ok(doomed.len())
    }

    pub fn stats(&self) -> StoreStats {
        let st = match self.state.lock() {
            Ok(st) => st,
            Err(poisoned) => poisoned.into_inner(),
        };
        StoreStats {
            root: self.cfg.root.display().to_string(),
            blocks: st.entries.len() as u64,
            bytes: st.entries.iter().map(|e| e.bytes).sum(),
            points: st.entries.iter().map(|e| e.count).sum(),
            index_entries: st.entries.len(),
        }
    }

    fn refresh_gauges(&self) {
        let stats = self.stats();
        self.metrics
            .store_blocks
            .store(stats.blocks, Ordering::Relaxed);
        self.metrics
            .store_bytes
            .store(stats.bytes, Ordering::Relaxed);
        self.metrics
            .store_points
            .store(stats.points, Ordering::Relaxed);
    }

    /// Add one entry to the in-memory index and append its JSONL line.
    fn register(&self, entry: IndexEntry) -> io::Result<()> {
        let mut st = match self.state.lock() {
            Ok(st) => st,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(index) = st.index.as_mut() {
            serde_json::to_writer(&mut *index, &entry).map_err(io::Error::other)?;
            index.write_all(b"\n")?;
            index.flush()?;
            if self.cfg.fsync {
                index.get_ref().sync_data()?;
            }
        }
        st.known.insert(entry.path.clone());
        st.entries.push(entry);
        st.appended += 1;
        Ok(())
    }

    pub fn retention(&self) -> Duration {
        Duration::from_secs(self.cfg.retention_hours.saturating_mul(3600))
    }
}

/// Read the JSONL index, tolerating truncated trailing lines.
fn load_index(path: &Path) -> io::Result<Vec<IndexEntry>> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<IndexEntry>(line) {
            Ok(entry) if seen.insert(entry.path.clone()) => entries.push(entry),
            _ => continue,
        }
    }
    Ok(entries)
}

/// Recursively collect block files relative to `root`, using `/` separators.
fn walk_blocks(root: &Path) -> io::Result<Vec<String>> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<String>) -> io::Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                walk(&path, root, out)?;
            } else if path.extension().map(|e| e == "tlm").unwrap_or(false) {
                if let Ok(rel) = path.strip_prefix(root) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, root, &mut out)?;
    out.sort();
    Ok(out)
}

/// Rebuild an index entry from a file and its partition path.
fn entry_from_file(root: &Path, rel: &str) -> Option<IndexEntry> {
    let (tenant, kind) = parse_partition(rel)?;
    let path = root.join(rel);
    let meta = block::read_header(&path).ok()?;
    let bytes = fs::metadata(&path).ok()?.len();
    Some(IndexEntry {
        path: rel.to_string(),
        tenant,
        kind,
        min_ts: meta.min_ts,
        max_ts: meta.max_ts,
        count: meta.count as u64,
        bytes,
    })
}

fn parse_partition(rel: &str) -> Option<(String, String)> {
    let mut tenant = None;
    let mut kind = None;
    for part in rel.split('/') {
        if let Some(v) = part.strip_prefix("tenant=") {
            tenant = Some(v.to_string());
        } else if let Some(v) = part.strip_prefix("kind=") {
            kind = Some(v.to_string());
        }
    }
    Some((tenant?, kind?))
}

/// Filesystem-safe partition component.
pub fn safe_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out == "." || out == ".." {
        return "_".to_string();
    }
    out
}
