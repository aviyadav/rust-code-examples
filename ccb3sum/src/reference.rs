//! A deliberately simple, slow, spec-literal implementation.
//!
//! It shares no code with the optimised path beyond the published constants, so
//! comparing the two is a genuine differential test. It is also handy for
//! explaining the algorithm: read this file first.

use crate::consts::*;

fn mix(v: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize, x: u32, y: u32) {
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(12);
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
    v[d] = (v[d] ^ v[a]).rotate_right(8);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(7);
}

pub fn compress_ref(
    cv: &[u32; 8],
    block: &[u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
) -> [u32; 16] {
    let mut v = [0u32; 16];
    v[..8].copy_from_slice(cv);
    v[8..12].copy_from_slice(&IV[..4]);
    v[12] = (counter & 0xffff_ffff) as u32;
    v[13] = (counter >> 32) as u32;
    v[14] = block_len;
    v[15] = flags;

    let mut m = *block;
    for r in 0..7 {
        mix(&mut v, 0, 4, 8, 12, m[0], m[1]);
        mix(&mut v, 1, 5, 9, 13, m[2], m[3]);
        mix(&mut v, 2, 6, 10, 14, m[4], m[5]);
        mix(&mut v, 3, 7, 11, 15, m[6], m[7]);
        mix(&mut v, 0, 5, 10, 15, m[8], m[9]);
        mix(&mut v, 1, 6, 11, 12, m[10], m[11]);
        mix(&mut v, 2, 7, 8, 13, m[12], m[13]);
        mix(&mut v, 3, 4, 9, 14, m[14], m[15]);
        if r != 6 {
            let mut p = [0u32; 16];
            for i in 0..16 {
                p[i] = m[MSG_PERMUTATION[i]];
            }
            m = p;
        }
    }
    let mut out = [0u32; 16];
    for i in 0..8 {
        out[i] = v[i] ^ v[i + 8];
        out[i + 8] = v[i + 8] ^ cv[i];
    }
    out
}

struct Node {
    cv: [u32; 8],
    block: [u32; 16],
    counter: u64,
    block_len: u32,
    flags: u32,
}

fn node_cv(n: &Node) -> [u32; 8] {
    let out = compress_ref(&n.cv, &n.block, n.counter, n.block_len, n.flags);
    let mut cv = [0u32; 8];
    cv.copy_from_slice(&out[..8]);
    cv
}

fn chunk_node(data: &[u8], counter: u64, key: [u32; 8], flags: u32) -> Node {
    let empty: &[u8] = &[];
    let blocks: Vec<&[u8]> = if data.is_empty() {
        vec![empty]
    } else {
        data.chunks(BLOCK_LEN).collect()
    };
    let n = blocks.len();
    let mut cv = key;
    for (i, b) in blocks.iter().enumerate() {
        let mut padded = [0u8; BLOCK_LEN];
        padded[..b.len()].copy_from_slice(b);
        let mut words = [0u32; 16];
        for j in 0..16 {
            words[j] = u32::from_le_bytes([
                padded[4 * j],
                padded[4 * j + 1],
                padded[4 * j + 2],
                padded[4 * j + 3],
            ]);
        }
        let mut f = flags;
        if i == 0 {
            f |= CHUNK_START;
        }
        if i == n - 1 {
            f |= CHUNK_END;
        }
        if i == n - 1 {
            return Node {
                cv,
                block: words,
                counter,
                block_len: b.len() as u32,
                flags: f,
            };
        }
        let out = compress_ref(&cv, &words, counter, b.len() as u32, f);
        cv.copy_from_slice(&out[..8]);
    }
    unreachable!()
}

fn tree_node(data: &[u8], counter: u64, key: [u32; 8], flags: u32) -> Node {
    if data.len() <= CHUNK_LEN {
        return chunk_node(data, counter, key, flags);
    }
    let chunks = (data.len() + CHUNK_LEN - 1) / CHUNK_LEN;
    let mut left_chunks = 1usize;
    while left_chunks * 2 < chunks {
        left_chunks *= 2;
    }
    let split = left_chunks * CHUNK_LEN;
    let l = tree_node(&data[..split], counter, key, flags);
    let r = tree_node(&data[split..], counter + left_chunks as u64, key, flags);
    let mut block = [0u32; 16];
    block[..8].copy_from_slice(&node_cv(&l));
    block[8..].copy_from_slice(&node_cv(&r));
    Node {
        cv: key,
        block,
        counter: 0,
        block_len: BLOCK_LEN as u32,
        flags: flags | PARENT,
    }
}

/// Hash `input` and return `out_len` bytes of (possibly extended) output.
pub fn hash(input: &[u8], key: [u32; 8], flags: u32, out_len: usize) -> Vec<u8> {
    let root = tree_node(input, 0, key, flags);
    let mut out = Vec::with_capacity(out_len);
    let mut counter = 0u64;
    while out.len() < out_len {
        let words = compress_ref(
            &root.cv,
            &root.block,
            counter,
            root.block_len,
            root.flags | ROOT,
        );
        for w in words.iter() {
            for byte in w.to_le_bytes() {
                if out.len() < out_len {
                    out.push(byte);
                }
            }
        }
        counter += 1;
    }
    out
}
