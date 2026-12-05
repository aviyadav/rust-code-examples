//! Streaming hasher: chunk chaining, the parent tree, extended output and modes.

use crate::chunk::ChunkState;
use crate::compress::{compress, key_words};
use crate::consts::*;
use crate::simd::Dispatch;
use std::io;

/// A pending compression: everything needed to produce a chaining value or,
/// with the ROOT flag, any number of output bytes.
#[derive(Clone, Copy, Debug)]
pub struct Output {
    input_cv: [u32; 8],
    block: [u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
}

impl Output {
    pub fn from_parts(
        input_cv: [u32; 8],
        block: [u32; 16],
        counter: u64,
        block_len: u32,
        flags: u32,
    ) -> Self {
        Output {
            input_cv,
            block,
            counter,
            block_len,
            flags,
        }
    }

    /// Non-root chaining value (used when this node has a parent).
    pub fn chaining_value(&self) -> [u32; 8] {
        let s = compress(
            &self.input_cv,
            &self.block,
            self.counter,
            self.block_len,
            self.flags,
        );
        let mut cv = [0u32; 8];
        cv.copy_from_slice(&s[..8]);
        cv
    }

    /// One 64-byte root output block, indexed by the output counter (XOF).
    pub fn root_block(&self, output_counter: u64) -> [u8; 64] {
        let s = compress(
            &self.input_cv,
            &self.block,
            output_counter,
            self.block_len,
            self.flags | ROOT,
        );
        let mut out = [0u8; 64];
        for i in 0..16 {
            out[4 * i..4 * i + 4].copy_from_slice(&s[i].to_le_bytes());
        }
        out
    }

    /// Fill `out` with root output bytes (extended output / XOF).
    pub fn fill(&self, out: &mut [u8]) {
        let mut counter = 0u64;
        let mut off = 0;
        while off < out.len() {
            let block = self.root_block(counter);
            let take = 64.min(out.len() - off);
            out[off..off + take].copy_from_slice(&block[..take]);
            off += take;
            counter += 1;
        }
    }

    pub fn root_bytes(&self, len: usize) -> Vec<u8> {
        let mut v = vec![0u8; len];
        self.fill(&mut v);
        v
    }

    /// The standard 32-byte digest.
    pub fn digest(&self) -> [u8; 32] {
        let b = self.root_block(0);
        let mut d = [0u8; 32];
        d.copy_from_slice(&b[..32]);
        d
    }
}

fn parent_block(left: [u32; 8], right: [u32; 8]) -> [u32; 16] {
    let mut b = [0u32; 16];
    b[..8].copy_from_slice(&left);
    b[8..].copy_from_slice(&right);
    b
}

/// A parent node: counter 0, block length 64, PARENT flag.
pub fn parent_output(left: [u32; 8], right: [u32; 8], key: [u32; 8], flags: u32) -> Output {
    Output::from_parts(
        key,
        parent_block(left, right),
        0,
        BLOCK_LEN as u32,
        flags | PARENT,
    )
}

pub fn parent_cv(left: [u32; 8], right: [u32; 8], key: [u32; 8], flags: u32) -> [u32; 8] {
    parent_output(left, right, key, flags).chaining_value()
}

/// Which of BLAKE3's three modes to run in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    Hash,
    Keyed([u8; KEY_LEN]),
    DeriveKey(Vec<u8>),
}

impl Mode {
    pub fn hasher(&self) -> Hasher {
        let (key, flags) = self.key_and_flags();
        Hasher::from_parts(key, flags)
    }

    /// Initial chaining value plus the mode flag that goes on *every* compression.
    pub fn key_and_flags(&self) -> ([u32; 8], u32) {
        match self {
            Mode::Hash => (IV, 0),
            Mode::Keyed(k) => (key_words(k), KEYED_HASH),
            Mode::DeriveKey(ctx) => {
                let mut h = Hasher::from_parts(IV, DERIVE_KEY_CONTEXT);
                h.update(ctx);
                (key_words(&h.finalize().digest()), DERIVE_KEY_MATERIAL)
            }
        }
    }
}

/// Incremental BLAKE3 hasher with a streaming interface.
pub struct Hasher {
    key: [u32; 8],
    flags: u32,
    chunk: ChunkState,
    stack: [[u32; 8]; MAX_DEPTH],
    stack_len: usize,
}

impl Hasher {
    pub fn new() -> Self {
        Self::from_parts(IV, 0)
    }

    pub fn new_keyed(key: &[u8; KEY_LEN]) -> Self {
        Self::from_parts(key_words(key), KEYED_HASH)
    }

    pub fn new_derive_key(context: &[u8]) -> Self {
        Mode::DeriveKey(context.to_vec()).hasher()
    }

    /// Build a hasher from an explicit chaining value and mode flags.
    pub fn from_parts(key: [u32; 8], flags: u32) -> Self {
        Hasher {
            key,
            flags,
            chunk: ChunkState::new(key, 0, flags),
            stack: [[0; 8]; MAX_DEPTH],
            stack_len: 0,
        }
    }

    /// Start over, keeping the mode.
    pub fn reset(&mut self) {
        self.chunk = ChunkState::new(self.key, 0, self.flags);
        self.stack_len = 0;
    }

    /// Number of bytes absorbed so far.
    pub fn count(&self) -> u64 {
        self.chunk.counter() * CHUNK_LEN as u64 + self.chunk.len() as u64
    }

    fn push_cv(&mut self, cv: [u32; 8]) {
        self.stack[self.stack_len] = cv;
        self.stack_len += 1;
    }

    fn pop_cv(&mut self) -> [u32; 8] {
        self.stack_len -= 1;
        self.stack[self.stack_len]
    }

    /// Merge complete subtrees while the chunk count is even.
    fn add_chunk_cv(&mut self, mut new_cv: [u32; 8], mut total_chunks: u64) {
        while total_chunks & 1 == 0 {
            new_cv = parent_cv(self.pop_cv(), new_cv, self.key, self.flags);
            total_chunks >>= 1;
        }
        self.push_cv(new_cv);
    }

    /// Finish the current chunk, merge its CV into the tree, start the next one.
    /// Only call when more input is known to follow.
    fn flush_chunk(&mut self) {
        let cv = self.chunk.output().chaining_value();
        let total = self.chunk.counter() + 1;
        self.add_chunk_cv(cv, total);
        self.chunk = ChunkState::new(self.key, total, self.flags);
    }

    /// Absorb input (scalar path).
    pub fn update(&mut self, mut input: &[u8]) {
        while !input.is_empty() {
            if self.chunk.len() == CHUNK_LEN {
                self.flush_chunk();
            }
            let take = (CHUNK_LEN - self.chunk.len()).min(input.len());
            self.chunk.update(&input[..take]);
            input = &input[take..];
        }
    }

    /// Absorb input, hashing whole groups of chunks with SIMD when possible.
    pub fn update_with(&mut self, mut input: &[u8], dispatch: &Dispatch) {
        let width = dispatch.width();
        if width > 1 && !input.is_empty() {
            // 1. Reach a chunk boundary (this also keeps SIMD alive across reads).
            if self.chunk.len() == CHUNK_LEN {
                self.flush_chunk();
            } else if !self.chunk.is_empty() {
                let take = (CHUNK_LEN - self.chunk.len()).min(input.len());
                self.chunk.update(&input[..take]);
                input = &input[take..];
                if self.chunk.len() == CHUNK_LEN && !input.is_empty() {
                    self.flush_chunk();
                }
            }
            // 2. One SIMD lane per chunk. The very last chunk is deliberately left
            //    to the scalar path: finalize() hashes the pending chunk, so the
            //    hasher must never end with an empty one.
            while self.chunk.is_empty() && input.len() >= width * CHUNK_LEN {
                let n = if input.len() == width * CHUNK_LEN {
                    width - 1
                } else {
                    width
                };
                let group = n * CHUNK_LEN;
                let base = self.chunk.counter();
                let mut cvs = [[0u32; 8]; 8];
                dispatch.hash_full_chunks(
                    &input[..group],
                    base,
                    self.key,
                    self.flags,
                    &mut cvs[..n],
                );
                for (i, cv) in cvs[..n].iter().enumerate() {
                    self.add_chunk_cv(*cv, base + i as u64 + 1);
                }
                self.chunk = ChunkState::new(self.key, base + n as u64, self.flags);
                input = &input[group..];
            }
        }
        self.update(input);
    }

    /// The root node. Non-consuming: you may keep calling `update` afterwards.
    pub fn finalize(&self) -> Output {
        let mut output = self.chunk.output();
        let mut i = self.stack_len;
        while i > 0 {
            i -= 1;
            output = parent_output(self.stack[i], output.chaining_value(), self.key, self.flags);
        }
        output
    }

    /// Convenience: `len` bytes of extended output.
    pub fn finalize_bytes(&self, len: usize) -> Vec<u8> {
        self.finalize().root_bytes(len)
    }

    /// Convenience: the standard 32-byte digest.
    pub fn finalize_digest(&self) -> [u8; 32] {
        self.finalize().digest()
    }
}

impl Default for Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl io::Write for Hasher {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.update(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hex;
    use crate::reference;

    fn pattern(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn empty_and_short_doc_vectors() {
        assert_eq!(
            hex::encode(&Hasher::new().finalize_digest()),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
        let mut h = Hasher::new();
        h.update(b"a");
        assert_eq!(
            hex::encode(&h.finalize_digest()),
            "17762fddd969a453925d65717ac3eea21320b66b54342fde15128d6caf21215f"
        );
    }

    #[test]
    fn streaming_matches_reference_for_many_lengths_and_splits() {
        for len in [0usize, 1, 64, 65, 1024, 1025, 2048, 3072, 3073, 5120, 8193] {
            let data = pattern(len);
            let expect = reference::hash(&data, IV, 0, 131);
            for split in [1usize, 7, 64, 65, 1023, 1024, 4096] {
                let mut h = Hasher::new();
                for part in data.chunks(split) {
                    h.update(part);
                }
                assert_eq!(h.finalize_bytes(131), expect, "len {len} split {split}");
                assert_eq!(h.count(), len as u64);
            }
        }
    }

    #[test]
    fn xof_prefix_property() {
        let data = pattern(1025);
        let mut h = Hasher::new();
        h.update(&data);
        let long = h.finalize_bytes(4096);
        assert_eq!(&long[..32], &h.finalize_digest());
        for len in [0usize, 1, 31, 32, 33, 63, 64, 65, 131, 1000] {
            assert_eq!(&long[..len], &h.finalize_bytes(len)[..]);
        }
    }

    #[test]
    fn finalize_does_not_consume_state() {
        let mut h = Hasher::new();
        h.update(&pattern(1000));
        let mid = h.finalize_digest();
        h.update(&pattern(1024)[1000..]);
        let mut whole = Hasher::new();
        whole.update(&pattern(1024));
        assert_eq!(h.finalize_digest(), whole.finalize_digest());
        assert_ne!(mid, h.finalize_digest());
    }

    #[test]
    fn reset_restarts() {
        let mut h = Hasher::new();
        h.update(&pattern(5000));
        h.reset();
        assert_eq!(h.count(), 0);
        h.update(b"hello world");
        assert_eq!(
            hex::encode(&h.finalize_digest()),
            "d74981efa70a0c880b8d8c1985d075dbcbf679b99a5f9914e5aaf96b831a9e24"
        );
    }

    #[test]
    fn keyed_and_derive_key_set_their_flags() {
        let key = *b"whats the Elvish word for friend";
        let ctx = b"BLAKE3 2019-12-27 16:29:52 test vectors context";
        let data = pattern(1025);
        assert_eq!(
            hex::encode(&Mode::Keyed(key).hasher().finalize_bytes(32)),
            hex::encode(&reference::hash(b"", key_words(&key), KEYED_HASH, 32))
        );
        let mut keyed = Mode::Keyed(key).hasher();
        keyed.update(&data);
        assert_eq!(
            keyed.finalize_bytes(131),
            reference::hash(&data, key_words(&key), KEYED_HASH, 131)
        );
        let context_key = reference::hash(ctx, IV, DERIVE_KEY_CONTEXT, 32);
        let mut ck = [0u8; 32];
        ck.copy_from_slice(&context_key);
        let mut dk = Mode::DeriveKey(ctx.to_vec()).hasher();
        dk.update(&data);
        assert_eq!(
            dk.finalize_bytes(131),
            reference::hash(&data, key_words(&ck), DERIVE_KEY_MATERIAL, 131)
        );
    }

    #[test]
    fn write_impl_streams() {
        let data = pattern(10_000);
        let mut h = Hasher::new();
        std::io::copy(&mut &data[..], &mut h).unwrap();
        assert_eq!(h.finalize_bytes(64), reference::hash(&data, IV, 0, 64));
    }

    #[test]
    fn multiword_known_answers() {
        // Inputs with several nonzero message words. Single-word inputs ("", "a")
        // cannot detect a wrong message permutation.
        let mut h = Hasher::new();
        h.update(b"hello world");
        assert_eq!(
            hex::encode(&h.finalize_digest()),
            "d74981efa70a0c880b8d8c1985d075dbcbf679b99a5f9914e5aaf96b831a9e24"
        );
        for (len, expect) in [
            (
                63usize,
                "e9bc37a594daad83be9470df7f7b3798297c3d834ce80ba85d6e207627b7db7b",
            ),
            (
                64,
                "4eed7141ea4a5cd4b788606bd23f46e212af9cacebacdc7d1f4c6dc7f2511b98",
            ),
            (
                1024,
                "42214739f095a406f3fc83deb889744ac00df831c10daa55189b5d121c855af7",
            ),
            (
                1025,
                "d00278ae47eb27b34faecf67b4fe263f82d5412916c1ffd97c8cb7fb814b8444",
            ),
            (
                2048,
                "e776b6028c7cd22a4d0ba182a8bf62205d2ef576467e838ed6f2529b85fba24a",
            ),
        ] {
            let mut h = Hasher::new();
            h.update(&pattern(len));
            assert_eq!(hex::encode(&h.finalize_digest()), expect, "len {len}");
        }
    }
}
