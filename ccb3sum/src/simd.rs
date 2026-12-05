//! Wide compression: one SIMD lane per chunk, so 4 (SSE2) or 8 (AVX2) chunks
//! are compressed at the same time. This is BLAKE3's "degree-N" parallelism.
//!
//! Every hardware entry point is guarded by runtime feature detection, and the
//! generic code is also instantiated with a portable lane type so it can be
//! tested on any machine.
//!
//! Soundness: the `Lane` methods are `unsafe` and `#[inline(always)]`. They are
//! only ever monomorphised into the `#[target_feature]` wrappers below (or into
//! the portable/scalar paths, which use no intrinsics), so the required CPU
//! features are always enabled at the point where the instructions are emitted.

use crate::chunk::ChunkState;
use crate::compress::words_from_block;
use crate::consts::{BLOCK_LEN, CHUNK_END, CHUNK_LEN, CHUNK_START, IV, MSG_PERMUTATION};

/// One "column" of the state, holding `WIDTH` independent lanes.
///
/// # Safety
/// For hardware lanes, the corresponding CPU feature must be available and
/// enabled at the call site (see the `#[target_feature]` wrappers below).
/// `load`/`store` require slices of at least `WIDTH` elements.
pub trait Lane: Copy {
    const WIDTH: usize;
    unsafe fn splat(x: u32) -> Self;
    unsafe fn load(vals: &[u32]) -> Self;
    unsafe fn store(self, out: &mut [u32]);
    unsafe fn add(self, other: Self) -> Self;
    unsafe fn xor(self, other: Self) -> Self;
    unsafe fn rot<const N: u32>(self) -> Self;
}

/// Single-lane "wide" code: the portable fallback, and a test oracle.
#[derive(Clone, Copy)]
pub struct ScalarLane(pub u32);

impl Lane for ScalarLane {
    const WIDTH: usize = 1;
    #[inline(always)]
    unsafe fn splat(x: u32) -> Self {
        ScalarLane(x)
    }
    #[inline(always)]
    unsafe fn load(v: &[u32]) -> Self {
        ScalarLane(v[0])
    }
    #[inline(always)]
    unsafe fn store(self, out: &mut [u32]) {
        out[0] = self.0;
    }
    #[inline(always)]
    unsafe fn add(self, o: Self) -> Self {
        ScalarLane(self.0.wrapping_add(o.0))
    }
    #[inline(always)]
    unsafe fn xor(self, o: Self) -> Self {
        ScalarLane(self.0 ^ o.0)
    }
    #[inline(always)]
    unsafe fn rot<const N: u32>(self) -> Self {
        ScalarLane(self.0.rotate_right(N))
    }
}

/// Four lanes written portably; LLVM usually auto-vectorises this.
#[derive(Clone, Copy)]
pub struct PortableLane(pub [u32; 4]);

impl Lane for PortableLane {
    const WIDTH: usize = 4;
    #[inline(always)]
    unsafe fn splat(x: u32) -> Self {
        PortableLane([x; 4])
    }
    #[inline(always)]
    unsafe fn load(v: &[u32]) -> Self {
        PortableLane([v[0], v[1], v[2], v[3]])
    }
    #[inline(always)]
    unsafe fn store(self, out: &mut [u32]) {
        out[..4].copy_from_slice(&self.0);
    }
    #[inline(always)]
    unsafe fn add(self, o: Self) -> Self {
        PortableLane(std::array::from_fn(|i| self.0[i].wrapping_add(o.0[i])))
    }
    #[inline(always)]
    unsafe fn xor(self, o: Self) -> Self {
        PortableLane(std::array::from_fn(|i| self.0[i] ^ o.0[i]))
    }
    #[inline(always)]
    unsafe fn rot<const N: u32>(self) -> Self {
        PortableLane(std::array::from_fn(|i| self.0[i].rotate_right(N)))
    }
}

#[inline(always)]
unsafe fn g_wide<L: Lane>(s: &mut [L; 16], a: usize, b: usize, c: usize, d: usize, mx: L, my: L) {
    unsafe {
        s[a] = s[a].add(s[b]).add(mx);
        s[d] = s[d].xor(s[a]).rot::<16>();
        s[c] = s[c].add(s[d]);
        s[b] = s[b].xor(s[c]).rot::<12>();
        s[a] = s[a].add(s[b]).add(my);
        s[d] = s[d].xor(s[a]).rot::<8>();
        s[c] = s[c].add(s[d]);
        s[b] = s[b].xor(s[c]).rot::<7>();
    }
}

#[inline(always)]
unsafe fn round_wide<L: Lane>(s: &mut [L; 16], m: &[L; 16]) {
    unsafe {
        g_wide::<L>(s, 0, 4, 8, 12, m[0], m[1]);
        g_wide::<L>(s, 1, 5, 9, 13, m[2], m[3]);
        g_wide::<L>(s, 2, 6, 10, 14, m[4], m[5]);
        g_wide::<L>(s, 3, 7, 11, 15, m[6], m[7]);
        g_wide::<L>(s, 0, 5, 10, 15, m[8], m[9]);
        g_wide::<L>(s, 1, 6, 11, 12, m[10], m[11]);
        g_wide::<L>(s, 2, 7, 8, 13, m[12], m[13]);
        g_wide::<L>(s, 3, 4, 9, 14, m[14], m[15]);
    }
}

/// Compress `WIDTH` independent blocks. `block_len` and `flags` are shared by
/// all lanes (true when hashing whole chunks); counters are per lane.
#[inline(always)]
unsafe fn compress_wide<L: Lane>(
    cvs: &[[u32; 8]],
    blocks: &[[u32; 16]],
    counters: &[u64],
    block_len: u32,
    flags: u32,
    out: &mut [[u32; 16]],
) {
    unsafe {
        let w = L::WIDTH;
        debug_assert!(cvs.len() >= w && blocks.len() >= w && counters.len() >= w && out.len() >= w);
        let mut tmp = [0u32; 8];

        let mut cv_cols = [L::splat(0); 8];
        for i in 0..8 {
            for l in 0..w {
                tmp[l] = cvs[l][i];
            }
            cv_cols[i] = L::load(&tmp[..w]);
        }

        let mut s = [L::splat(0); 16];
        s[..8].copy_from_slice(&cv_cols);
        for i in 0..4 {
            s[8 + i] = L::splat(IV[i]);
        }
        for l in 0..w {
            tmp[l] = counters[l] as u32;
        }
        s[12] = L::load(&tmp[..w]);
        for l in 0..w {
            tmp[l] = (counters[l] >> 32) as u32;
        }
        s[13] = L::load(&tmp[..w]);
        s[14] = L::splat(block_len);
        s[15] = L::splat(flags);

        let mut m = [L::splat(0); 16];
        for i in 0..16 {
            for l in 0..w {
                tmp[l] = blocks[l][i];
            }
            m[i] = L::load(&tmp[..w]);
        }

        for r in 0..7 {
            round_wide::<L>(&mut s, &m);
            if r < 6 {
                let old = m;
                for i in 0..16 {
                    m[i] = old[MSG_PERMUTATION[i]];
                }
            }
        }
        for i in 0..8 {
            s[i] = s[i].xor(s[i + 8]);
            s[i + 8] = s[i + 8].xor(cv_cols[i]);
        }
        for i in 0..16 {
            s[i].store(&mut tmp[..w]);
            for l in 0..w {
                out[l][i] = tmp[l];
            }
        }
    }
}

/// Hash exactly `WIDTH` *full* (1024-byte) chunks, one per lane.
#[inline(always)]
unsafe fn hash_full_chunks_wide<L: Lane>(
    input: &[u8],
    base: u64,
    key: [u32; 8],
    flags: u32,
    out: &mut [[u32; 8]],
) {
    unsafe {
        let w = L::WIDTH;
        debug_assert_eq!(input.len(), w * CHUNK_LEN);
        debug_assert_eq!(out.len(), w);

        let mut cvs = [[0u32; 8]; 8];
        let mut counters = [0u64; 8];
        for l in 0..w {
            cvs[l] = key;
            counters[l] = base + l as u64;
        }
        let mut blocks = [[0u32; 16]; 8];
        let mut full = [[0u32; 16]; 8];

        for b in 0..16 {
            for l in 0..w {
                let start = l * CHUNK_LEN + b * BLOCK_LEN;
                let mut blk = [0u8; BLOCK_LEN];
                blk.copy_from_slice(&input[start..start + BLOCK_LEN]);
                blocks[l] = words_from_block(&blk);
            }
            let mut f = flags;
            if b == 0 {
                f |= CHUNK_START;
            }
            if b == 15 {
                f |= CHUNK_END;
            }
            compress_wide::<L>(
                &cvs[..w],
                &blocks[..w],
                &counters[..w],
                BLOCK_LEN as u32,
                f,
                &mut full[..w],
            );
            for l in 0..w {
                cvs[l].copy_from_slice(&full[l][..8]);
            }
        }
        for l in 0..w {
            out[l] = cvs[l];
        }
    }
}

#[cfg(all(target_arch = "x86_64", feature = "simd"))]
mod x86 {
    use super::Lane;
    use core::arch::x86_64::*;

    #[derive(Clone, Copy)]
    pub struct Sse2Lane(pub __m128i);

    impl Lane for Sse2Lane {
        const WIDTH: usize = 4;
        #[inline(always)]
        unsafe fn splat(x: u32) -> Self {
            unsafe { Sse2Lane(_mm_set1_epi32(x as i32)) }
        }
        #[inline(always)]
        unsafe fn load(v: &[u32]) -> Self {
            unsafe {
                Sse2Lane(_mm_set_epi32(
                    v[3] as i32,
                    v[2] as i32,
                    v[1] as i32,
                    v[0] as i32,
                ))
            }
        }
        #[inline(always)]
        unsafe fn store(self, out: &mut [u32]) {
            unsafe { _mm_storeu_si128(out.as_mut_ptr() as *mut __m128i, self.0) }
        }
        #[inline(always)]
        unsafe fn add(self, o: Self) -> Self {
            unsafe { Sse2Lane(_mm_add_epi32(self.0, o.0)) }
        }
        #[inline(always)]
        unsafe fn xor(self, o: Self) -> Self {
            unsafe { Sse2Lane(_mm_xor_si128(self.0, o.0)) }
        }
        #[inline(always)]
        unsafe fn rot<const N: u32>(self) -> Self {
            unsafe {
                // Variable-count shifts keep the intrinsic signatures unambiguous;
                // the counts are constants after inlining, so codegen emits psrl/psll.
                let hi = _mm_cvtsi32_si128(N as i32);
                let lo = _mm_cvtsi32_si128((32 - N) as i32);
                Sse2Lane(_mm_or_si128(
                    _mm_srl_epi32(self.0, hi),
                    _mm_sll_epi32(self.0, lo),
                ))
            }
        }
    }

    #[derive(Clone, Copy)]
    pub struct Avx2Lane(pub __m256i);

    impl Lane for Avx2Lane {
        const WIDTH: usize = 8;
        #[inline(always)]
        unsafe fn splat(x: u32) -> Self {
            unsafe { Avx2Lane(_mm256_set1_epi32(x as i32)) }
        }
        #[inline(always)]
        unsafe fn load(v: &[u32]) -> Self {
            unsafe {
                Avx2Lane(_mm256_set_epi32(
                    v[7] as i32,
                    v[6] as i32,
                    v[5] as i32,
                    v[4] as i32,
                    v[3] as i32,
                    v[2] as i32,
                    v[1] as i32,
                    v[0] as i32,
                ))
            }
        }
        #[inline(always)]
        unsafe fn store(self, out: &mut [u32]) {
            unsafe { _mm256_storeu_si256(out.as_mut_ptr() as *mut __m256i, self.0) }
        }
        #[inline(always)]
        unsafe fn add(self, o: Self) -> Self {
            unsafe { Avx2Lane(_mm256_add_epi32(self.0, o.0)) }
        }
        #[inline(always)]
        unsafe fn xor(self, o: Self) -> Self {
            unsafe { Avx2Lane(_mm256_xor_si256(self.0, o.0)) }
        }
        #[inline(always)]
        unsafe fn rot<const N: u32>(self) -> Self {
            unsafe {
                let hi = _mm_cvtsi32_si128(N as i32);
                let lo = _mm_cvtsi32_si128((32 - N) as i32);
                Avx2Lane(_mm256_or_si256(
                    _mm256_srl_epi32(self.0, hi),
                    _mm256_sll_epi32(self.0, lo),
                ))
            }
        }
    }

    /// # Safety
    /// The CPU must support SSE2 (checked by the caller), and `input` must hold
    /// exactly four full chunks with `out.len() == 4`.
    #[target_feature(enable = "sse2")]
    pub unsafe fn hash_chunks_sse2(
        input: &[u8],
        base: u64,
        key: [u32; 8],
        flags: u32,
        out: &mut [[u32; 8]],
    ) {
        unsafe { super::hash_full_chunks_wide::<Sse2Lane>(input, base, key, flags, out) }
    }

    /// # Safety
    /// The CPU must support AVX2 (checked by the caller), and `input` must hold
    /// exactly eight full chunks with `out.len() == 8`.
    #[target_feature(enable = "avx2")]
    pub unsafe fn hash_chunks_avx2(
        input: &[u8],
        base: u64,
        key: [u32; 8],
        flags: u32,
        out: &mut [[u32; 8]],
    ) {
        unsafe { super::hash_full_chunks_wide::<Avx2Lane>(input, base, key, flags, out) }
    }
}

/// Hash whole chunks with plain scalar code (oracle / fallback).
pub fn hash_full_chunks_scalar(
    input: &[u8],
    base: u64,
    key: [u32; 8],
    flags: u32,
    out: &mut [[u32; 8]],
) {
    assert_eq!(input.len(), out.len() * CHUNK_LEN);
    for (i, o) in out.iter_mut().enumerate() {
        let mut cs = ChunkState::new(key, base + i as u64, flags);
        cs.update(&input[i * CHUNK_LEN..(i + 1) * CHUNK_LEN]);
        *o = cs.output().chaining_value();
    }
}

/// Hash whole chunks four at a time using the portable lane type.
pub fn hash_full_chunks_portable(
    input: &[u8],
    base: u64,
    key: [u32; 8],
    flags: u32,
    out: &mut [[u32; 8]],
) {
    assert_eq!(input.len(), out.len() * CHUNK_LEN);
    let mut i = 0;
    while i + 4 <= out.len() {
        // SAFETY: portable lanes use no intrinsics; the slices are exactly 4 chunks.
        unsafe {
            hash_full_chunks_wide::<PortableLane>(
                &input[i * CHUNK_LEN..(i + 4) * CHUNK_LEN],
                base + i as u64,
                key,
                flags,
                &mut out[i..i + 4],
            );
        }
        i += 4;
    }
    if i < out.len() {
        hash_full_chunks_scalar(
            &input[i * CHUNK_LEN..],
            base + i as u64,
            key,
            flags,
            &mut out[i..],
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
enum Kind {
    Portable,
    Sse2,
    Avx2,
}

/// Which implementation to use, decided once per process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dispatch {
    width: usize,
    kind: Kind,
}

impl Dispatch {
    /// Pick the widest supported implementation, unless `allow_simd` is false.
    pub fn detect(allow_simd: bool) -> Self {
        if allow_simd {
            #[cfg(all(target_arch = "x86_64", feature = "simd"))]
            {
                if std::is_x86_feature_detected!("avx2") {
                    return Dispatch {
                        width: 8,
                        kind: Kind::Avx2,
                    };
                }
                if std::is_x86_feature_detected!("sse2") {
                    return Dispatch {
                        width: 4,
                        kind: Kind::Sse2,
                    };
                }
            }
        }
        Dispatch {
            width: 1,
            kind: Kind::Portable,
        }
    }

    pub fn scalar() -> Self {
        Dispatch {
            width: 1,
            kind: Kind::Portable,
        }
    }

    /// Chunks compressed per call (1, 4 or 8).
    pub fn width(&self) -> usize {
        self.width
    }

    pub fn name(&self) -> &'static str {
        match self.kind {
            Kind::Portable => "portable",
            Kind::Sse2 => "sse2",
            Kind::Avx2 => "avx2",
        }
    }

    /// Hash `out.len()` full chunks starting at chunk counter `base`.
    pub fn hash_full_chunks(
        &self,
        input: &[u8],
        base: u64,
        key: [u32; 8],
        flags: u32,
        out: &mut [[u32; 8]],
    ) {
        assert_eq!(
            input.len(),
            out.len() * CHUNK_LEN,
            "input must be whole chunks"
        );
        let mut done = 0;
        while done < out.len() {
            let off = done * CHUNK_LEN;
            #[cfg(all(target_arch = "x86_64", feature = "simd"))]
            {
                let rem = out.len() - done;
                if self.kind == Kind::Avx2 && rem >= 8 {
                    // SAFETY: `kind == Avx2` is only set after runtime detection,
                    // and the slices cover exactly eight whole chunks.
                    unsafe {
                        x86::hash_chunks_avx2(
                            &input[off..off + 8 * CHUNK_LEN],
                            base + done as u64,
                            key,
                            flags,
                            &mut out[done..done + 8],
                        );
                    }
                    done += 8;
                    continue;
                }
                if self.kind != Kind::Portable && rem >= 4 {
                    // SAFETY: SSE2 is implied by both detected kinds; four whole chunks.
                    unsafe {
                        x86::hash_chunks_sse2(
                            &input[off..off + 4 * CHUNK_LEN],
                            base + done as u64,
                            key,
                            flags,
                            &mut out[done..done + 4],
                        );
                    }
                    done += 4;
                    continue;
                }
            }
            let mut cs = ChunkState::new(key, base + done as u64, flags);
            cs.update(&input[off..off + CHUNK_LEN]);
            out[done] = cs.output().chaining_value();
            done += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::consts::{DERIVE_KEY_MATERIAL, KEYED_HASH};

    fn pattern(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i % 251) as u8).collect()
    }

    #[test]
    fn wide_lanes_match_scalar_for_every_group_size_and_mode() {
        for chunks in 1..=8usize {
            let data = pattern(chunks * CHUNK_LEN);
            for (key, flags) in [
                (IV, 0u32),
                ([0x1234_5678; 8], KEYED_HASH),
                ([0xdead_beef; 8], DERIVE_KEY_MATERIAL),
            ] {
                let base = 7u64; // non-zero chunk counter must reach the lanes
                let mut expect = vec![[0u32; 8]; chunks];
                hash_full_chunks_scalar(&data, base, key, flags, &mut expect);

                let mut got = vec![[0u32; 8]; chunks];
                Dispatch::detect(true).hash_full_chunks(&data, base, key, flags, &mut got);
                assert_eq!(got, expect, "dispatch chunks={chunks} flags={flags}");

                let mut got = vec![[0u32; 8]; chunks];
                hash_full_chunks_portable(&data, base, key, flags, &mut got);
                assert_eq!(got, expect, "portable chunks={chunks}");

                let mut got = vec![[0u32; 8]; chunks];
                Dispatch::scalar().hash_full_chunks(&data, base, key, flags, &mut got);
                assert_eq!(got, expect, "scalar dispatch chunks={chunks}");

                if chunks == 4 {
                    let mut g = vec![[0u32; 8]; 4];
                    // SAFETY: portable lanes, exactly four full chunks.
                    unsafe {
                        hash_full_chunks_wide::<PortableLane>(&data, base, key, flags, &mut g)
                    };
                    assert_eq!(g, expect, "portable lane");
                }

                #[cfg(all(target_arch = "x86_64", feature = "simd"))]
                {
                    if chunks == 4 && std::is_x86_feature_detected!("sse2") {
                        let mut g = vec![[0u32; 8]; 4];
                        // SAFETY: SSE2 detected above; four full chunks.
                        unsafe { x86::hash_chunks_sse2(&data, base, key, flags, &mut g) };
                        assert_eq!(g, expect, "sse2");
                    }
                    if chunks == 8 && std::is_x86_feature_detected!("avx2") {
                        let mut g = vec![[0u32; 8]; 8];
                        // SAFETY: AVX2 detected above; eight full chunks.
                        unsafe { x86::hash_chunks_avx2(&data, base, key, flags, &mut g) };
                        assert_eq!(g, expect, "avx2");
                    }
                }
            }
        }
    }

    #[test]
    fn dispatch_width_is_sane() {
        let d = Dispatch::detect(true);
        assert!([1usize, 4, 8].contains(&d.width()));
        assert_eq!(Dispatch::detect(false).width(), 1);
        assert_eq!(Dispatch::detect(false).name(), "portable");
    }

    #[test]
    fn streaming_simd_path_matches_scalar_hasher() {
        for len in [8 * CHUNK_LEN, 8 * CHUNK_LEN + 1, 100 * CHUNK_LEN + 37] {
            let data = pattern(len);
            let mut a = crate::Hasher::new();
            a.update(&data);
            let mut b = crate::Hasher::new();
            b.update_with(&data, &Dispatch::detect(true));
            assert_eq!(a.finalize_bytes(131), b.finalize_bytes(131), "len {len}");
        }
    }
}
