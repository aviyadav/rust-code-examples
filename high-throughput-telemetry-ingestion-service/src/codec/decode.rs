//! Decoder for the columnar batch format. Every read is bounds checked and
//! allocation sizes are capped, so a corrupt or hostile buffer yields an error
//! instead of a panic or an OOM.

use std::collections::BTreeMap;
use std::io::Read;

use flate2::read::DeflateDecoder;

use super::{CodecError, FLAG_COMPRESSED, HEADER_LEN, MAGIC, MAX_POINTS, STRING_COLS, VERSION};
use crate::model::{Kind, Point};

/// Upper bound on inflate output: legitimate payloads never exceed ~64x their
/// compressed size, and this keeps a crafted buffer from expanding forever.
const INFLATE_LIMIT_FACTOR: u64 = 64;

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    fn byte(&mut self) -> Result<u8, CodecError> {
        if self.pos >= self.buf.len() {
            return Err(CodecError::Truncated);
        }
        let b = self.buf[self.pos];
        self.pos += 1;
        Ok(b)
    }

    fn varint(&mut self) -> Result<u64, CodecError> {
        let mut value: u64 = 0;
        let mut shift = 0;
        loop {
            let b = self.byte()?;
            value |= ((b & 0x7F) as u64) << shift;
            if b & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
            if shift >= 64 {
                return Err(CodecError::Corrupt("varint overflow"));
            }
        }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], CodecError> {
        if n > self.remaining() {
            return Err(CodecError::Truncated);
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn u64le(&mut self) -> Result<u64, CodecError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn text(&mut self) -> Result<&'a str, CodecError> {
        let n = self.varint()? as usize;
        let raw = self.take(n)?;
        std::str::from_utf8(raw).map_err(|_| CodecError::Corrupt("invalid utf-8"))
    }
}

/// Decode a batch and append its points to `out`.
pub fn decode(src: &[u8], out: &mut Vec<Point>) -> Result<(), CodecError> {
    if src.len() < HEADER_LEN {
        return Err(CodecError::Truncated);
    }
    let magic = u32::from_le_bytes([src[0], src[1], src[2], src[3]]);
    if magic != MAGIC {
        return Err(CodecError::BadMagic);
    }
    if src[4] != VERSION {
        return Err(CodecError::UnsupportedVersion(src[4]));
    }
    let flags = src[5];
    let count = u32::from_le_bytes([src[8], src[9], src[10], src[11]]) as usize;
    if count > MAX_POINTS {
        return Err(CodecError::TooManyPoints(count as u32));
    }

    let body = &src[HEADER_LEN..];
    let inflated: Vec<u8> = if flags & FLAG_COMPRESSED != 0 {
        let limit = (src.len() as u64).saturating_mul(INFLATE_LIMIT_FACTOR) + (64 * 1024);
        let mut decoder = DeflateDecoder::new(body).take(limit);
        let mut buffer = Vec::with_capacity(count * 64 + 64);
        decoder
            .read_to_end(&mut buffer)
            .map_err(|_| CodecError::Corrupt("deflate stream"))?;
        buffer
    } else {
        Vec::new()
    };
    let data: &[u8] = if flags & FLAG_COMPRESSED != 0 {
        &inflated
    } else {
        body
    };

    let mut r = Reader::new(data);
    let mut batch: Vec<Point> = Vec::with_capacity(count);
    for _ in 0..count {
        batch.push(Point::new(Kind::Metric, ""));
    }

    // Kind codes.
    for p in batch.iter_mut() {
        let code = r.byte()?;
        p.kind = Kind::from_code(code).ok_or(CodecError::Corrupt("kind code"))?;
    }

    // Eight dictionary-or-raw string columns.
    for col in 0..STRING_COLS {
        decode_string_column(&mut r, &mut batch, col)?;
    }

    for p in batch.iter_mut() {
        p.ts = r.u64le()? as i64;
    }
    for p in batch.iter_mut() {
        p.duration_ns = r.u64le()? as i64;
    }
    for p in batch.iter_mut() {
        p.value = f64::from_bits(r.u64le()?);
    }

    // Attribute counts first, then the key/value pairs, matching the encoder.
    let mut counts = Vec::with_capacity(count);
    for _ in 0..count {
        let n = r.varint()?;
        if n > (1 << 16) {
            return Err(CodecError::Corrupt("attribute count"));
        }
        counts.push(n as usize);
    }
    for (p, &n) in batch.iter_mut().zip(counts.iter()) {
        if n == 0 {
            continue;
        }
        let mut attrs = BTreeMap::new();
        for _ in 0..n {
            let k = r.text()?;
            let v = r.text()?;
            attrs.insert(k.to_string(), v.to_string());
        }
        p.attrs = attrs;
    }

    out.extend(batch);
    Ok(())
}

fn decode_string_column(
    r: &mut Reader<'_>,
    batch: &mut [Point],
    col: usize,
) -> Result<(), CodecError> {
    match r.byte()? {
        0 => {
            for p in batch.iter_mut() {
                let v = r.text()?;
                set_field(p, col, v);
            }
        }
        1 => {
            let n = r.varint()? as usize;
            if n > r.remaining() {
                return Err(CodecError::Corrupt("dictionary size"));
            }
            let mut dict: Vec<&str> = Vec::with_capacity(n);
            for _ in 0..n {
                dict.push(r.text()?);
            }
            for p in batch.iter_mut() {
                let idx = r.varint()? as usize;
                let v = *dict
                    .get(idx)
                    .ok_or(CodecError::Corrupt("dictionary index"))?;
                set_field(p, col, v);
            }
        }
        _ => return Err(CodecError::Corrupt("string column mode")),
    }
    Ok(())
}

fn set_field(p: &mut Point, col: usize, v: &str) {
    match col {
        0 => p.tenant = v.to_string(),
        1 => p.name = v.to_string(),
        2 => p.level = v.to_string(),
        3 => p.message = v.to_string(),
        4 => p.trace_id = v.to_string(),
        5 => p.span_id = v.to_string(),
        6 => p.parent_span_id = v.to_string(),
        _ => p.status = v.to_string(),
    }
}
