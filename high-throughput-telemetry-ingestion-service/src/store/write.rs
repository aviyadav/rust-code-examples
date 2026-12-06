//! Batch partitioning and block emission. Points move into per-partition
//! vectors so no record is cloned on the write path.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
use std::time::Instant;

use serde::Serialize;

use super::{block, safe_component, IndexEntry, Store};
use crate::model::Point;
use crate::timeutil::hour_bucket;

/// What a single flush produced.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct WriteOutcome {
    pub blocks: usize,
    pub points: usize,
    pub bytes: u64,
}

impl Store {
    /// Partition `points` by (tenant, kind, hour), split into block-sized
    /// chunks, write them, and register each block in the index.
    pub fn write_batch(&self, points: Vec<Point>) -> std::io::Result<WriteOutcome> {
        if points.is_empty() {
            return Ok(WriteOutcome::default());
        }
        let started = Instant::now();

        let mut partitions: BTreeMap<(String, &'static str, String), Vec<Point>> = BTreeMap::new();
        for point in points {
            let key = (
                point.tenant.clone(),
                point.kind.as_str(),
                hour_bucket(point.ts),
            );
            partitions.entry(key).or_default().push(point);
        }

        let max_points = self.config().max_points_per_block.max(1);
        let compress = self.config().compress;
        let fsync = self.config().fsync;
        let mut outcome = WriteOutcome::default();

        for ((tenant, kind, hour), group) in partitions {
            let dir = format!(
                "tenant={}/kind={}/hour={}",
                safe_component(&tenant),
                kind,
                hour
            );
            std::fs::create_dir_all(self.root().join(&dir))?;

            for chunk in group.chunks(max_points) {
                let seq = self.part_seq.fetch_add(1, Ordering::Relaxed);
                let min_ts = chunk.iter().map(|p| p.ts).min().unwrap_or(0);
                let rel = format!("{dir}/part-{seq:08}-{min_ts}.tlm");
                let path = self.root().join(&rel);

                let meta = block::write_block(&path, chunk, compress, fsync)?;
                let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);

                self.register(IndexEntry {
                    path: rel,
                    tenant: tenant.clone(),
                    kind: kind.to_string(),
                    min_ts: meta.min_ts,
                    max_ts: meta.max_ts,
                    count: meta.count as u64,
                    bytes,
                })?;

                outcome.blocks += 1;
                outcome.points += meta.count as usize;
                outcome.bytes += bytes;
            }
        }

        let m = self.metrics();
        m.store_blocks
            .fetch_add(outcome.blocks as u64, Ordering::Relaxed);
        m.store_bytes.fetch_add(outcome.bytes, Ordering::Relaxed);
        m.store_points
            .fetch_add(outcome.points as u64, Ordering::Relaxed);
        m.flush_latency.observe(started.elapsed());
        Ok(outcome)
    }
}
