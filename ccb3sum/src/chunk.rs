//! Incremental hashing of a single chunk (up to 1024 bytes = 16 blocks).

use crate::compress::{compress, pad_block, words_from_block};
use crate::consts::{BLOCK_LEN, CHUNK_END, CHUNK_START};
use crate::hasher::Output;

pub struct ChunkState {
    cv: [u32; 8],
    pub(crate) chunk_counter: u64,
    block: [u8; BLOCK_LEN],
    block_len: usize,
    blocks_compressed: u64,
    flags: u32,
}

impl ChunkState {
    pub fn new(key: [u32; 8], chunk_counter: u64, flags: u32) -> Self {
        ChunkState {
            cv: key,
            chunk_counter,
            block: [0; BLOCK_LEN],
            block_len: 0,
            blocks_compressed: 0,
            flags,
        }
    }

    /// Bytes absorbed into this chunk so far.
    pub fn len(&self) -> usize {
        BLOCK_LEN * self.blocks_compressed as usize + self.block_len
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn counter(&self) -> u64 {
        self.chunk_counter
    }

    fn start_flag(&self) -> u32 {
        if self.blocks_compressed == 0 {
            CHUNK_START
        } else {
            0
        }
    }

    /// Absorb bytes. Never feed more than `CHUNK_LEN - len()` at a time if you
    /// want the chunk boundary to be respected (the hasher enforces this).
    pub fn update(&mut self, mut input: &[u8]) {
        while !input.is_empty() {
            if self.block_len == BLOCK_LEN {
                // The buffered block is full and more data follows: compress it.
                let words = words_from_block(&self.block);
                let out = compress(
                    &self.cv,
                    &words,
                    self.chunk_counter,
                    BLOCK_LEN as u32,
                    self.flags | self.start_flag(),
                );
                self.cv.copy_from_slice(&out[..8]);
                self.blocks_compressed += 1;
                self.block = [0; BLOCK_LEN];
                self.block_len = 0;
            }
            let want = BLOCK_LEN - self.block_len;
            let take = want.min(input.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&input[..take]);
            self.block_len += take;
            input = &input[take..];
        }
    }

    /// The final compression of this chunk, as an [`Output`] (not yet root).
    pub fn output(&self) -> Output {
        Output::from_parts(
            self.cv,
            words_from_block(&pad_block(&self.block[..self.block_len])),
            self.chunk_counter,
            self.block_len as u32,
            self.flags | self.start_flag() | CHUNK_END,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consts::CHUNK_LEN;
    use crate::consts::IV;
    use crate::hex;

    fn chunk_digest(data: &[u8]) -> String {
        let mut c = ChunkState::new(IV, 0, 0);
        c.update(data);
        hex::encode(&c.output().root_bytes(32))
    }

    #[test]
    fn empty_chunk() {
        assert_eq!(
            chunk_digest(b""),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
    }

    #[test]
    fn block_boundaries() {
        let pat: Vec<u8> = (0..1024).map(|i| (i % 251) as u8).collect();
        for len in [1usize, 63, 64, 65, 127, 128, 129, 1023, 1024] {
            let mut c = ChunkState::new(IV, 0, 0);
            c.update(&pat[..len]);
            assert_eq!(c.len(), len);
            let expect = crate::reference::hash(&pat[..len], IV, 0, 32);
            assert_eq!(c.output().root_bytes(32).to_vec(), expect, "len {len}");
        }
    }

    #[test]
    fn full_chunk_holds_last_block_uncompressed() {
        let mut c = ChunkState::new(IV, 0, 0);
        c.update(&[7u8; CHUNK_LEN]);
        assert_eq!(c.len(), CHUNK_LEN);
        // 15 blocks compressed, the 16th still buffered so CHUNK_END can be set.
        assert_eq!(c.blocks_compressed, 15);
        assert_eq!(c.block_len, 64);
    }

    #[test]
    fn byte_at_a_time_equals_one_shot() {
        let pat: Vec<u8> = (0..1024).map(|i| (i % 251) as u8).collect();
        for counter in [0u64, 3, 1 << 33] {
            let mut one = ChunkState::new(IV, counter, 0);
            one.update(&pat);
            let mut drip = ChunkState::new(IV, counter, 0);
            for b in &pat {
                drip.update(&[*b]);
            }
            assert_eq!(
                drip.output().root_bytes(32),
                one.output().root_bytes(32),
                "counter {counter}"
            );
        }
    }
}
