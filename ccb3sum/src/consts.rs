//! Constants taken straight from the BLAKE3 specification.

/// Bytes in one message block.
pub const BLOCK_LEN: usize = 64;
/// Bytes in one chunk (16 blocks).
pub const CHUNK_LEN: usize = 1024;
/// Bytes in a key.
pub const KEY_LEN: usize = 32;
/// Bytes in the default digest.
pub const OUT_LEN: usize = 32;
/// Maximum CV-stack depth: 2^54 chunks * 1024 bytes = 2^64 bytes of input.
pub const MAX_DEPTH: usize = 54;

pub const CHUNK_START: u32 = 1 << 0;
pub const CHUNK_END: u32 = 1 << 1;
pub const PARENT: u32 = 1 << 2;
pub const ROOT: u32 = 1 << 3;
pub const KEYED_HASH: u32 = 1 << 4;
pub const DERIVE_KEY_CONTEXT: u32 = 1 << 5;
pub const DERIVE_KEY_MATERIAL: u32 = 1 << 6;

/// The SHA-256 initialisation vector, reused by BLAKE3.
pub const IV: [u32; 8] = [
    0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A, 0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
];

/// Message-word shuffle applied between rounds.
pub const MSG_PERMUTATION: [usize; 16] = [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_are_single_distinct_bits() {
        let all = [
            CHUNK_START,
            CHUNK_END,
            PARENT,
            ROOT,
            KEYED_HASH,
            DERIVE_KEY_CONTEXT,
            DERIVE_KEY_MATERIAL,
        ];
        let mut or = 0u32;
        for f in all {
            assert_eq!(f.count_ones(), 1);
            assert_eq!(or & f, 0, "flag reused");
            or |= f;
        }
        assert_eq!(or, 0b111_1111);
    }

    #[test]
    fn iv_matches_sha256() {
        // First IV word is the fractional part of sqrt(2), a well known constant.
        assert_eq!(IV[0], 0x6A09E667);
        assert_eq!(IV[7], 0x5BE0CD19);
    }
}
