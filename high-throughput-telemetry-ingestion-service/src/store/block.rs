//! Immutable block files: a fixed header describing the payload plus one
//! columnar batch produced by [`crate::codec`].
//!
//! Header layout (little endian, 32 bytes):
//!
//! ```text
//! magic u32 = "TLMB" | version u8 | flags u8 | reserved u16
//! count u32 | min_ts i64 | max_ts i64 | payload_len u32
//! ```

use std::fs::File;
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;

use crate::codec;
use crate::model::Point;

pub const MAGIC: u32 = 0x544C_4D42; // "TLMB"
pub const VERSION: u8 = 1;
pub const HEADER_LEN: usize = 32;
pub const FLAG_COMPRESSED: u8 = 1;

/// Metadata stored in a block header and mirrored into the index.
#[derive(Debug, Clone, Copy, Default)]
pub struct BlockMeta {
    pub count: u32,
    pub min_ts: i64,
    pub max_ts: i64,
    pub payload_len: u32,
    pub compressed: bool,
}

fn encode_header(meta: BlockMeta, out: &mut Vec<u8>) {
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.push(VERSION);
    out.push(if meta.compressed { FLAG_COMPRESSED } else { 0 });
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&meta.count.to_le_bytes());
    out.extend_from_slice(&meta.min_ts.to_le_bytes());
    out.extend_from_slice(&meta.max_ts.to_le_bytes());
    out.extend_from_slice(&meta.payload_len.to_le_bytes());
}

fn decode_header(buf: &[u8]) -> io::Result<BlockMeta> {
    if buf.len() < HEADER_LEN {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "block: short header",
        ));
    }
    let magic = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
    if magic != MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "block: bad magic",
        ));
    }
    if buf[4] != VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("block: unsupported version {}", buf[4]),
        ));
    }
    Ok(BlockMeta {
        count: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
        min_ts: i64::from_le_bytes(buf[12..20].try_into().unwrap()),
        max_ts: i64::from_le_bytes(buf[20..28].try_into().unwrap()),
        payload_len: u32::from_le_bytes([buf[28], buf[29], buf[30], buf[31]]),
        compressed: buf[5] & FLAG_COMPRESSED != 0,
    })
}

/// Write a block atomically: the sibling `.tmp` file is renamed into place so
/// a reader never observes a partially written block.
pub fn write_block(
    path: &Path,
    points: &[Point],
    compress: bool,
    sync: bool,
) -> io::Result<BlockMeta> {
    let payload = codec::encode(points, compress);
    let mut min_ts = i64::MAX;
    let mut max_ts = i64::MIN;
    for p in points {
        min_ts = min_ts.min(p.ts);
        max_ts = max_ts.max(p.ts);
    }
    if points.is_empty() {
        min_ts = 0;
        max_ts = 0;
    }
    let meta = BlockMeta {
        count: points.len() as u32,
        min_ts,
        max_ts,
        payload_len: payload.len() as u32,
        compressed: compress,
    };

    let mut header = Vec::with_capacity(HEADER_LEN);
    encode_header(meta, &mut header);

    let tmp = path.with_extension("tmp");
    {
        let file = File::create(&tmp)?;
        let mut writer = BufWriter::with_capacity(64 * 1024, file);
        writer.write_all(&header)?;
        writer.write_all(&payload)?;
        writer.flush()?;
        if sync {
            writer.get_ref().sync_all()?;
        }
    }
    std::fs::rename(&tmp, path)?;
    Ok(meta)
}

/// Read only the header, used by index self-healing at startup.
pub fn read_header(path: &Path) -> io::Result<BlockMeta> {
    let mut file = File::open(path)?;
    let mut buf = [0u8; HEADER_LEN];
    file.read_exact(&mut buf)?;
    decode_header(&buf)
}

/// Decode a whole block, appending its points to `out`.
pub fn read_block_into(path: &Path, out: &mut Vec<Point>) -> io::Result<BlockMeta> {
    let mut file = File::open(path)?;
    let mut buf = Vec::with_capacity(64 * 1024);
    file.read_to_end(&mut buf)?;
    let meta = decode_header(&buf)?;
    let end = HEADER_LEN + meta.payload_len as usize;
    if buf.len() < end {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "block: payload shorter than header says",
        ));
    }
    codec::decode(&buf[HEADER_LEN..end], out)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    Ok(meta)
}

/// Convenience wrapper returning a fresh vector.
pub fn read_block(path: &Path) -> io::Result<(BlockMeta, Vec<Point>)> {
    let mut points = Vec::new();
    let meta = read_block_into(path, &mut points)?;
    Ok((meta, points))
}
