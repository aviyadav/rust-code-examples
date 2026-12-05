//! Hashing a whole slice by building the chunk tree explicitly.
//!
//! The left subtree always holds the largest power-of-two number of chunks that
//! still leaves at least one chunk on the right. Subtrees are hashed on a rayon
//! worker pool, and leaves are grouped into SIMD batches.

use crate::chunk::ChunkState;
use crate::consts::CHUNK_LEN;
use crate::hasher::{Output, parent_cv, parent_output};
use crate::simd::Dispatch;

#[derive(Clone, Copy, Debug)]
pub struct TreeOptions {
    pub dispatch: Dispatch,
    pub parallel: bool,
    /// Subtrees at least this big are split across threads.
    pub threshold: usize,
}

impl Default for TreeOptions {
    fn default() -> Self {
        TreeOptions {
            dispatch: Dispatch::detect(true),
            parallel: cfg!(feature = "parallel"),
            threshold: 128 * 1024,
        }
    }
}

/// Configure the global rayon pool once (extra calls are ignored).
pub fn init_global_pool(jobs: usize) {
    #[cfg(feature = "parallel")]
    {
        let _ = rayon::ThreadPoolBuilder::new()
            .num_threads(jobs.max(1))
            .build_global();
    }
    #[cfg(not(feature = "parallel"))]
    {
        let _ = jobs;
    }
}

/// Largest power of two strictly below `n` (n >= 2).
fn left_split(n: usize) -> usize {
    debug_assert!(n >= 2);
    1usize << (usize::BITS - 1 - (n - 1).leading_zeros())
}

/// Root [`Output`] for a whole input slice.
pub fn hash_slice(input: &[u8], key: [u32; 8], flags: u32, opts: &TreeOptions) -> Output {
    subtree(input, key, flags, 0, opts)
}

fn subtree(input: &[u8], key: [u32; 8], flags: u32, base: u64, opts: &TreeOptions) -> Output {
    if input.len() <= CHUNK_LEN {
        let mut cs = ChunkState::new(key, base, flags);
        cs.update(input);
        return cs.output();
    }

    // A small group of *full* chunks: hash them in one SIMD batch, then combine.
    let width = opts.dispatch.width();
    if width > 1 && input.len() <= width * CHUNK_LEN && input.len() % CHUNK_LEN == 0 {
        let n = input.len() / CHUNK_LEN;
        let mut cvs = [[0u32; 8]; 8];
        opts.dispatch
            .hash_full_chunks(input, base, key, flags, &mut cvs[..n]);
        let split = left_split(n);
        return parent_output(
            cvs_subtree(&cvs[..split], key, flags),
            cvs_subtree(&cvs[split..n], key, flags),
            key,
            flags,
        );
    }

    let chunks = (input.len() + CHUNK_LEN - 1) / CHUNK_LEN;
    let left_chunks = left_split(chunks);
    let (l, r) = input.split_at(left_chunks * CHUNK_LEN);
    let right_base = base + left_chunks as u64;

    let go_parallel = opts.parallel && input.len() >= opts.threshold;
    let (lo, ro) = if go_parallel {
        #[cfg(feature = "parallel")]
        {
            rayon::join(
                || subtree(l, key, flags, base, opts),
                || subtree(r, key, flags, right_base, opts),
            )
        }
        #[cfg(not(feature = "parallel"))]
        {
            (
                subtree(l, key, flags, base, opts),
                subtree(r, key, flags, right_base, opts),
            )
        }
    } else {
        (
            subtree(l, key, flags, base, opts),
            subtree(r, key, flags, right_base, opts),
        )
    };
    parent_output(lo.chaining_value(), ro.chaining_value(), key, flags)
}

fn cvs_subtree(cvs: &[[u32; 8]], key: [u32; 8], flags: u32) -> [u32; 8] {
    if cvs.len() == 1 {
        return cvs[0];
    }
    let split = left_split(cvs.len());
    parent_cv(
        cvs_subtree(&cvs[..split], key, flags),
        cvs_subtree(&cvs[split..], key, flags),
        key,
        flags,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consts::IV;
    use crate::reference;

    fn pattern(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn split_rule() {
        assert_eq!(left_split(2), 1);
        assert_eq!(left_split(3), 2);
        assert_eq!(left_split(4), 2);
        assert_eq!(left_split(5), 4);
        assert_eq!(left_split(8), 4);
        assert_eq!(left_split(100), 64);
    }

    #[test]
    fn tree_shapes_match_reference_in_all_configurations() {
        let lengths = [
            0usize, 1, 1024, 1025, 2048, 2049, 3072, 3073, 4096, 4097, 5120, 5121, 6144, 7168,
            8192, 8193, 16384, 31744, 102400,
        ];
        for len in lengths {
            let data = pattern(len);
            let expect = reference::hash(&data, IV, 0, 131);
            for parallel in [false, true] {
                for dispatch in [Dispatch::scalar(), Dispatch::detect(true)] {
                    let opts = TreeOptions {
                        dispatch,
                        parallel,
                        threshold: 1024,
                    };
                    assert_eq!(
                        hash_slice(&data, IV, 0, &opts).root_bytes(131),
                        expect,
                        "len {len} parallel {parallel} width {}",
                        dispatch.width()
                    );
                }
            }
        }
    }

    #[test]
    fn slice_tree_matches_streaming_hasher() {
        for len in [1025usize, 3073, 102400, 262144 + 17] {
            let data = pattern(len);
            let mut h = crate::Hasher::new();
            h.update(&data);
            let opts = TreeOptions::default();
            assert_eq!(
                hash_slice(&data, IV, 0, &opts).root_bytes(131),
                h.finalize_bytes(131)
            );
        }
    }
}
