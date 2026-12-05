//! The BLAKE3 compression function: 7 rounds of the G mixing function.

use crate::consts::{IV, MSG_PERMUTATION};

/// The G mixing function. All additions wrap at 32 bits.
#[inline(always)]
pub fn g(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, mx: u32, my: u32) {
    s[a] = s[a].wrapping_add(s[b]).wrapping_add(mx);
    s[d] = (s[d] ^ s[a]).rotate_right(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_right(12);
    s[a] = s[a].wrapping_add(s[b]).wrapping_add(my);
    s[d] = (s[d] ^ s[a]).rotate_right(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_right(7);
}

/// One round: four column Gs, then four diagonal Gs.
#[inline(always)]
pub fn round(s: &mut [u32; 16], m: &[u32; 16]) {
    g(s, 0, 4, 8, 12, m[0], m[1]);
    g(s, 1, 5, 9, 13, m[2], m[3]);
    g(s, 2, 6, 10, 14, m[4], m[5]);
    g(s, 3, 7, 11, 15, m[6], m[7]);

    g(s, 0, 5, 10, 15, m[8], m[9]);
    g(s, 1, 6, 11, 12, m[10], m[11]);
    g(s, 2, 7, 8, 13, m[12], m[13]);
    g(s, 3, 4, 9, 14, m[14], m[15]);
}

/// Shuffle the message words into the order used by the next round.
#[inline(always)]
pub fn permute(m: &mut [u32; 16]) {
    let old = *m;
    for i in 0..16 {
        m[i] = old[MSG_PERMUTATION[i]];
    }
}

/// Compress one block. Returns the full 16-word state (the first 8 words are the
/// new chaining value; all 16 are needed for extended output).
pub fn compress(
    cv: &[u32; 8],
    block: &[u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
) -> [u32; 16] {
    let mut s = [
        cv[0],
        cv[1],
        cv[2],
        cv[3],
        cv[4],
        cv[5],
        cv[6],
        cv[7],
        IV[0],
        IV[1],
        IV[2],
        IV[3],
        counter as u32,
        (counter >> 32) as u32,
        block_len,
        flags,
    ];
    let mut m = *block;
    for r in 0..7 {
        round(&mut s, &m);
        if r < 6 {
            permute(&mut m);
        }
    }
    for i in 0..8 {
        s[i] ^= s[i + 8];
        s[i + 8] ^= cv[i];
    }
    s
}

/// Read a 64-byte block as sixteen little-endian u32 words.
pub fn words_from_block(block: &[u8; 64]) -> [u32; 16] {
    let mut w = [0u32; 16];
    for (i, four) in block.chunks_exact(4).enumerate() {
        w[i] = u32::from_le_bytes([four[0], four[1], four[2], four[3]]);
    }
    w
}

/// Read a 32-byte key as eight little-endian u32 words.
pub fn key_words(key: &[u8; 32]) -> [u32; 8] {
    let mut w = [0u32; 8];
    for (i, four) in key.chunks_exact(4).enumerate() {
        w[i] = u32::from_le_bytes([four[0], four[1], four[2], four[3]]);
    }
    w
}

/// Zero-pad a short final block, keeping its real length elsewhere.
pub fn pad_block(bytes: &[u8]) -> [u8; 64] {
    assert!(bytes.len() <= 64);
    let mut b = [0u8; 64];
    b[..bytes.len()].copy_from_slice(bytes);
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reference::compress_ref;

    #[test]
    fn permutation_is_a_bijection() {
        let mut seen = [false; 16];
        for &i in MSG_PERMUTATION.iter() {
            assert!(!seen[i], "index {i} repeated");
            seen[i] = true;
        }
        assert!(seen.iter().all(|&s| s));
    }

    #[test]
    fn first_permutation_matches_the_paper() {
        let mut m: [u32; 16] = std::array::from_fn(|i| i as u32);
        permute(&mut m);
        assert_eq!(m, [2, 6, 3, 10, 7, 0, 4, 13, 1, 11, 12, 5, 9, 14, 15, 8]);
    }

    #[test]
    fn words_are_little_endian() {
        let mut b = [0u8; 64];
        b[0] = 0x01;
        b[1] = 0x02;
        b[2] = 0x03;
        b[3] = 0x04;
        b[60] = 0xff;
        let w = words_from_block(&b);
        assert_eq!(w[0], 0x0403_0201);
        assert_eq!(w[15], 0x0000_00ff);
    }

    #[test]
    fn padding_keeps_bytes_and_zeroes_the_rest() {
        let p = pad_block(&[1, 2, 3]);
        assert_eq!(&p[..3], &[1, 2, 3]);
        assert!(p[3..].iter().all(|&b| b == 0));
    }

    #[test]
    fn arithmetic_wraps_and_matches_reference() {
        // Inputs chosen to overflow every addition and to exercise the counter split.
        let cv = [u32::MAX; 8];
        let block = [u32::MAX; 16];
        let got = compress(&cv, &block, u64::MAX, 64, 0x7f);
        assert_eq!(got, compress_ref(&cv, &block, u64::MAX, 64, 0x7f));
    }

    #[test]
    fn matches_reference_on_pseudorandom_inputs() {
        let mut x = 0x1234_5678u32;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x
        };
        for _ in 0..200 {
            let cv: [u32; 8] = std::array::from_fn(|_| next());
            let block: [u32; 16] = std::array::from_fn(|_| next());
            let counter = ((next() as u64) << 32) | next() as u64;
            let block_len = next() % 65;
            let flags = next() & 0x7f;
            assert_eq!(
                compress(&cv, &block, counter, block_len, flags),
                compress_ref(&cv, &block, counter, block_len, flags)
            );
        }
    }
}
