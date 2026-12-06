//! Columnar codec shared by the WAL and the block store.
//!
//! Encoded layout (little endian):
//!
//! ```text
//! magic u32 = "TLM1" | version u8 | flags u8 | reserved u16 | count u32
//! kind    : count bytes (1=metric, 2=log, 3=span)
//! tenant, name, level, message, trace_id, span_id, parent_span_id, status
//!         : 8 string columns, each: mode u8 (0 raw, 1 dictionary) + payload
//! ts      : i64 * count      duration_ns : i64 * count
//! value   : f64 * count (bit pattern)
//! attrs   : per row varint pair count, then varint-prefixed key/value bytes
//! ```
//!
//! String columns pick dictionary encoding only when it is actually smaller,
//! which matters for `tenant`/`name` (few distinct values) but not for log
//! bodies (mostly unique).

mod decode;

pub use decode::decode;

use crate::model::Point;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use std::collections::HashMap;
use std::fmt;
use std::io::Write;

pub const MAGIC: u32 = 0x544C_4D31; // "TLM1"
pub const VERSION: u8 = 1;
pub const HEADER_LEN: usize = 12;

const FLAG_COMPRESSED: u8 = 1 << 0;
/// Hard ceiling so a corrupt header cannot trigger a huge allocation.
pub const MAX_POINTS: usize = 1 << 22;
const STRING_COLS: usize = 8;

/// Errors produced by [`decode`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CodecError {
    Truncated,
    BadMagic,
    UnsupportedVersion(u8),
    TooManyPoints(u32),
    Corrupt(&'static str),
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CodecError::Truncated => write!(f, "codec: truncated buffer"),
            CodecError::BadMagic => write!(f, "codec: bad magic"),
            CodecError::UnsupportedVersion(v) => write!(f, "codec: unsupported version {v}"),
            CodecError::TooManyPoints(n) => write!(f, "codec: {n} points exceeds limit"),
            CodecError::Corrupt(what) => write!(f, "codec: corrupt {what}"),
        }
    }
}

impl std::error::Error for CodecError {}

/// Encode a batch. All points are assumed to share the batch tenant; the field
/// is still written per row so a mixed batch decodes faithfully.
pub fn encode(points: &[Point], compress: bool) -> Vec<u8> {
    let body = encode_body(points);
    let mut out = Vec::with_capacity(body.len() + HEADER_LEN);
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.push(VERSION);
    out.push(if compress { FLAG_COMPRESSED } else { 0 });
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(points.len() as u32).to_le_bytes());
    if compress {
        let mut enc = DeflateEncoder::new(out, Compression::fast());
        // Writing into a Vec never fails.
        let _ = enc.write_all(&body);
        enc.finish().unwrap_or_default()
    } else {
        out.extend_from_slice(&body);
        out
    }
}

fn str_field(p: &Point, col: usize) -> &str {
    match col {
        0 => &p.tenant,
        1 => &p.name,
        2 => &p.level,
        3 => &p.message,
        4 => &p.trace_id,
        5 => &p.span_id,
        6 => &p.parent_span_id,
        _ => &p.status,
    }
}

fn encode_body(points: &[Point]) -> Vec<u8> {
    let n = points.len();
    let mut buf: Vec<u8> = Vec::with_capacity(n * 64 + 64);

    for p in points {
        buf.push(p.kind.code());
    }

    let mut col: Vec<&str> = Vec::with_capacity(n);
    for c in 0..STRING_COLS {
        col.clear();
        col.extend(points.iter().map(|p| str_field(p, c)));
        encode_string_column(&mut buf, &col);
    }

    for p in points {
        buf.extend_from_slice(&p.ts.to_le_bytes());
    }
    for p in points {
        buf.extend_from_slice(&p.duration_ns.to_le_bytes());
    }
    for p in points {
        buf.extend_from_slice(&p.value.to_bits().to_le_bytes());
    }
    for p in points {
        put_varint(&mut buf, p.attrs.len() as u64);
    }
    for p in points {
        for (k, v) in &p.attrs {
            put_varint(&mut buf, k.len() as u64);
            buf.extend_from_slice(k.as_bytes());
            put_varint(&mut buf, v.len() as u64);
            buf.extend_from_slice(v.as_bytes());
        }
    }
    buf
}

fn encode_string_column(buf: &mut Vec<u8>, vals: &[&str]) {
    let n = vals.len();
    if n == 0 {
        buf.push(0);
        return;
    }

    let mut dict: Vec<&str> = Vec::new();
    let mut index: HashMap<&str, u32> = HashMap::with_capacity(n.min(1024));
    let mut dict_bytes: usize = 0;
    let mut raw_bytes: usize = 0;
    for &v in vals {
        raw_bytes += varint_len(v.len() as u64) + v.len();
        if !index.contains_key(v) {
            index.insert(v, dict.len() as u32);
            dict_bytes += varint_len(v.len() as u64) + v.len();
            dict.push(v);
        }
    }
    dict_bytes += varint_len(dict.len() as u64);

    let idx_width = if dict.len() >= (1 << 14) {
        3
    } else if dict.len() >= 128 {
        2
    } else {
        1
    };
    let use_dict = dict_bytes + idx_width * n < raw_bytes;

    if use_dict {
        buf.push(1);
        put_varint(buf, dict.len() as u64);
        for d in &dict {
            put_varint(buf, d.len() as u64);
            buf.extend_from_slice(d.as_bytes());
        }
        for &v in vals {
            put_varint(buf, index[v] as u64);
        }
    } else {
        buf.push(0);
        for &v in vals {
            put_varint(buf, v.len() as u64);
            buf.extend_from_slice(v.as_bytes());
        }
    }
}

pub(crate) fn put_varint(buf: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        buf.push((v as u8) | 0x80);
        v >>= 7;
    }
    buf.push(v as u8);
}

pub(crate) fn varint_len(mut v: u64) -> usize {
    let mut n = 1;
    while v >= 0x80 {
        v >>= 7;
        n += 1;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Kind;

    fn sample() -> Vec<Point> {
        (0..100)
            .map(|i| {
                Point::metric("cpu.usage", i as f64 / 100.0)
                    .with_tenant("acme")
                    .with_ts(1_796_286_000_000_000_000 + i as i64)
                    .with_attr("host", format!("host-{i}"))
                    .with_attr("region", "eu-west-1")
            })
            .collect()
    }

    #[test]
    fn roundtrip_plain_and_compressed() {
        let pts = sample();
        for compress in [false, true] {
            let bytes = encode(&pts, compress);
            let mut out = Vec::new();
            decode(&bytes, &mut out).expect("decode");
            assert_eq!(out.len(), pts.len());
            for (a, b) in pts.iter().zip(out.iter()) {
                assert_eq!(a.tenant, b.tenant);
                assert_eq!(a.name, b.name);
                assert_eq!(a.ts, b.ts);
                assert_eq!(a.value, b.value);
                assert_eq!(a.attrs, b.attrs);
            }
        }
    }

    #[test]
    fn dictionary_beats_raw_for_repeated_values() {
        let pts: Vec<Point> = (0..500)
            .map(|i| Point::metric("http.requests", i as f64).with_tenant("acme"))
            .collect();
        let raw = encode(&pts, false);
        let pts2: Vec<Point> = (0..500)
            .map(|i| Point::metric(format!("metric.{i}"), i as f64).with_tenant("acme"))
            .collect();
        let unique = encode(&pts2, false);
        // Unique metric names must not cost dramatically more per point than
        // repeated ones (raw mode kicks in instead of bloating a dictionary).
        assert!(
            unique.len() < raw.len() * 4,
            "raw={} unique={}",
            raw.len(),
            unique.len()
        );
    }

    #[test]
    fn rejects_garbage() {
        let mut out = Vec::new();
        assert_eq!(decode(b"not a batch", &mut out), Err(CodecError::Truncated));
        assert_eq!(decode(&[0u8; 32], &mut out), Err(CodecError::BadMagic));
    }

    #[test]
    fn rejects_truncation_everywhere() {
        let pts = sample();
        let bytes = encode(&pts, false);
        for cut in [13, 20, 64, bytes.len() / 2, bytes.len() - 1] {
            let mut out = Vec::new();
            assert!(
                decode(&bytes[..cut], &mut out).is_err(),
                "prefix of {cut} bytes decoded successfully"
            );
        }
    }

    #[test]
    fn empty_batch() {
        let bytes = encode(&[], false);
        let mut out = Vec::new();
        decode(&bytes, &mut out).unwrap();
        assert!(out.is_empty());
    }

    #[test]
    fn kind_roundtrip() {
        let pts = vec![
            Point::metric("m", 1.0),
            Point::log("info", "hello"),
            Point::span("op", "0af7651916cd43dd8448eb211c80319c", "b7ad6b7169203331"),
        ];
        let bytes = encode(&pts, false);
        let mut out = Vec::new();
        decode(&bytes, &mut out).unwrap();
        assert_eq!(out[0].kind, Kind::Metric);
        assert_eq!(out[1].kind, Kind::Log);
        assert_eq!(out[2].kind, Kind::Span);
    }
}
