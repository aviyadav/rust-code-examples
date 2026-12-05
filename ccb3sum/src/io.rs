//! File and stream hashing: memory mapping when possible, bounded-memory
//! streaming otherwise.

use crate::consts::CHUNK_LEN;
use crate::hasher::Mode;
use crate::simd::Dispatch;
#[cfg(feature = "mmap")]
use crate::tree;
use crate::tree::TreeOptions;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// Files at least this large are memory-mapped (when enabled).
pub const MMAP_MIN_LEN: u64 = 16 * 1024;

#[derive(Clone, Debug)]
pub struct HashOptions {
    /// Output length in bytes (32 by default).
    pub length: usize,
    pub dispatch: Dispatch,
    pub parallel: bool,
    pub mmap: bool,
    /// Read buffer for the streaming path; rounded to a multiple of 1024.
    pub buffer_size: usize,
    pub parallel_threshold: usize,
}

impl Default for HashOptions {
    fn default() -> Self {
        HashOptions {
            length: crate::consts::OUT_LEN,
            dispatch: Dispatch::detect(true),
            parallel: cfg!(feature = "parallel"),
            mmap: cfg!(feature = "mmap"),
            buffer_size: 256 * 1024,
            parallel_threshold: 128 * 1024,
        }
    }
}

impl HashOptions {
    #[cfg_attr(not(feature = "mmap"), allow(dead_code))]
    fn tree_options(&self) -> TreeOptions {
        TreeOptions {
            dispatch: self.dispatch,
            parallel: self.parallel,
            threshold: self.parallel_threshold,
        }
    }
}

fn fill_buf<R: Read>(r: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match r.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// Hash a reader in bounded memory, using SIMD on whole chunk groups.
pub fn hash_reader<R: Read>(mut reader: R, mode: &Mode, opts: &HashOptions) -> io::Result<Vec<u8>> {
    let mut hasher = mode.hasher();
    let size = opts.buffer_size.max(CHUNK_LEN);
    let size = size - (size % CHUNK_LEN);
    let mut buf = vec![0u8; size];
    loop {
        let n = fill_buf(&mut reader, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update_with(&buf[..n], &opts.dispatch);
    }
    Ok(hasher.finalize().root_bytes(opts.length))
}

pub fn hash_stdin(mode: &Mode, opts: &HashOptions) -> io::Result<Vec<u8>> {
    hash_reader(io::stdin().lock(), mode, opts)
}

/// Hash a file: mmap for large regular files, streaming reads otherwise.
pub fn hash_file(path: &Path, mode: &Mode, opts: &HashOptions) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    let meta = file.metadata()?;

    #[cfg(feature = "mmap")]
    {
        if opts.mmap && meta.is_file() && meta.len() >= MMAP_MIN_LEN {
            // SAFETY: as with b3sum, we assume the file is not concurrently
            // truncated or rewritten while mapped. If mapping fails we simply
            // fall back to streaming reads below.
            if let Ok(map) = unsafe { memmap2::Mmap::map(&file) } {
                let (key, flags) = mode.key_and_flags();
                let out = tree::hash_slice(&map, key, flags, &opts.tree_options());
                return Ok(out.root_bytes(opts.length));
            }
        }
    }
    #[cfg(not(feature = "mmap"))]
    {
        let _ = &meta;
    }

    hash_reader(file, mode, opts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reference;

    #[test]
    fn reader_and_slice_agree_including_empty_input() {
        for len in [0usize, 1, 64, 1024, 1025, 100_000] {
            let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let opts = HashOptions {
                buffer_size: 4096,
                ..Default::default()
            };
            let got = hash_reader(&data[..], &Mode::Hash, &opts).unwrap();
            assert_eq!(
                got,
                reference::hash(&data, crate::consts::IV, 0, 32),
                "len {len}"
            );
        }
    }

    #[test]
    fn tiny_buffers_still_correct() {
        let data: Vec<u8> = (0..5000).map(|i| (i % 251) as u8).collect();
        for buffer_size in [1usize, 64, 1023, 1024, 1025] {
            let opts = HashOptions {
                buffer_size,
                ..Default::default()
            };
            assert_eq!(
                hash_reader(&data[..], &Mode::Hash, &opts).unwrap(),
                reference::hash(&data, crate::consts::IV, 0, 32),
                "buffer {buffer_size}"
            );
        }
    }
}
