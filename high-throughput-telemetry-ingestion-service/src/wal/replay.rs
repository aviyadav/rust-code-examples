//! Segment discovery and crash recovery for the write-ahead log.
//!
//! Recovery walks segments in order and feeds every record at or above a
//! checkpoint sequence to a callback. A torn record in the final segment is
//! truncated (that is what an interrupted write looks like); damage anywhere
//! else means the file was corrupted and is reported as an error.

use std::fs::{self, File};
use std::io::{self, BufReader, Read};
use std::path::Path;

use super::{parse_segment_id, HEADER_LEN, MAX_RECORD};
use crate::checksum::crc32c;

/// Result of one recovery pass.
#[derive(Debug, Clone, Default)]
pub struct ReplayStats {
    /// Records seen in the log, including ones skipped below `from_seq`.
    pub records: u64,
    /// Records handed to the callback.
    pub replayed: u64,
    /// Payload bytes handed to the callback.
    pub bytes: u64,
    /// Highest sequence number found.
    pub last_seq: u64,
    /// True when an incomplete record had to be removed from the tail.
    pub torn_tail: bool,
    /// Bytes removed from the tail during repair.
    pub truncated_bytes: u64,
}

/// Return every segment file in `dir`, ordered by id, with sequence ranges.
pub fn list_segments(dir: &Path) -> io::Result<Vec<super::SegmentInfo>> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(id) = parse_segment_id(&name) else {
            continue;
        };
        let path = entry.path();
        let size = entry.metadata()?.len();
        let (first_seq, last_seq) = scan_bounds(&path, size)?;
        out.push(super::SegmentInfo {
            id,
            path,
            first_seq,
            last_seq,
            size,
        });
    }
    out.sort_by_key(|s| s.id);
    Ok(out)
}

/// Walk record headers to learn a segment's sequence range without copying
/// payloads.
fn scan_bounds(path: &Path, size: u64) -> io::Result<(u64, u64)> {
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut header = [0u8; HEADER_LEN];
    let (mut first, mut last) = (0u64, 0u64);
    let mut offset = 0u64;
    loop {
        match reader.read_exact(&mut header) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        }
        let seq = u64::from_le_bytes(header[0..8].try_into().unwrap());
        let len = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
        if len == 0 || len > MAX_RECORD {
            break;
        }
        offset += (HEADER_LEN + len) as u64;
        if offset > size {
            break;
        }
        if first == 0 {
            first = seq;
        }
        last = seq;
        reader.seek_relative(len as i64)?;
    }
    Ok((first, last))
}

/// Replay records with `seq >= from_seq` into `on_record`.
pub fn replay<F>(dir: &Path, from_seq: u64, mut on_record: F) -> io::Result<ReplayStats>
where
    F: FnMut(u64, &[u8]) -> io::Result<()>,
{
    let segments = list_segments(dir)?;
    let mut stats = ReplayStats::default();
    let last_index = segments.len().saturating_sub(1);

    for (index, segment) in segments.iter().enumerate() {
        let is_last = index == last_index;
        replay_segment(segment, is_last, from_seq, &mut on_record, &mut stats)?;
    }
    Ok(stats)
}

fn replay_segment<F>(
    segment: &super::SegmentInfo,
    is_last: bool,
    from_seq: u64,
    on_record: &mut F,
    stats: &mut ReplayStats,
) -> io::Result<()>
where
    F: FnMut(u64, &[u8]) -> io::Result<()>,
{
    let file = File::open(&segment.path)?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut header = [0u8; HEADER_LEN];
    let mut offset: u64 = 0;

    loop {
        let mut filled = 0;
        while filled < HEADER_LEN {
            match reader.read(&mut header[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        if filled == 0 {
            return Ok(());
        }
        if filled < HEADER_LEN {
            return repair_tail(segment, is_last, offset, stats);
        }

        let seq = u64::from_le_bytes(header[0..8].try_into().unwrap());
        let len = u32::from_le_bytes(header[8..12].try_into().unwrap()) as usize;
        let want_crc = u32::from_le_bytes(header[12..16].try_into().unwrap());
        if len == 0 || len > MAX_RECORD {
            return repair_tail(segment, is_last, offset, stats);
        }

        let mut payload = vec![0u8; len];
        if let Err(e) = reader.read_exact(&mut payload) {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                return repair_tail(segment, is_last, offset, stats);
            }
            return Err(e);
        }
        if crc32c(&payload) != want_crc {
            return repair_tail(segment, is_last, offset, stats);
        }

        offset += (HEADER_LEN + len) as u64;
        stats.records += 1;
        stats.last_seq = stats.last_seq.max(seq);
        if seq >= from_seq {
            stats.replayed += 1;
            stats.bytes += len as u64;
            on_record(seq, &payload)?;
        }
    }
}

/// A bad record is only acceptable at the very end of the log.
fn repair_tail(
    segment: &super::SegmentInfo,
    is_last: bool,
    offset: u64,
    stats: &mut ReplayStats,
) -> io::Result<()> {
    if !is_last {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "wal: corrupt record in {} at offset {offset} (not the active segment)",
                segment.path.display()
            ),
        ));
    }
    let file = fs::OpenOptions::new().write(true).open(&segment.path)?;
    let original = file.metadata()?.len();
    file.set_len(offset)?;
    file.sync_all()?;
    stats.torn_tail = true;
    stats.truncated_bytes = original.saturating_sub(offset);
    Ok(())
}
