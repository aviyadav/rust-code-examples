//! `ccb3` — a from-scratch BLAKE3 implementation with a streaming interface.
//!
//! * [`Hasher`] is the incremental API (`update` / `finalize`).
//! * [`Output`] gives extended output (XOF) of any length.
//! * [`Mode`] selects plain hashing, keyed hashing or key derivation.
//! * [`io`] hashes files and readers, with mmap, threads and SIMD.
//! * [`reference`] is a slow, spec-literal implementation used for testing.
//!
//! ```
//! use ccb3::{Hasher, Mode};
//!
//! // One-shot.
//! let d = ccb3::hash(&Mode::Hash, b"", 32);
//! assert_eq!(
//!     ccb3::hex::encode(&d),
//!     "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
//! );
//!
//! // Streaming, then 131 bytes of extended output.
//! let mut h = Hasher::new();
//! h.update(b"hello ");
//! h.update(b"world");
//! let mut out = [0u8; 131];
//! h.finalize().fill(&mut out);
//! assert_eq!(&out[..32], &h.finalize_digest());
//! ```

#![deny(unsafe_op_in_unsafe_fn)]

pub mod chunk;
pub mod compress;
pub mod consts;
pub mod hasher;
pub mod hex;
pub mod io;
pub mod reference;
pub mod simd;
pub mod tree;

pub use consts::{BLOCK_LEN, CHUNK_LEN, KEY_LEN, OUT_LEN};
pub use hasher::{Hasher, Mode, Output};
pub use simd::Dispatch;

/// One-shot hash of a slice in the given mode, producing `len` output bytes.
pub fn hash(mode: &Mode, input: &[u8], len: usize) -> Vec<u8> {
    let mut h = mode.hasher();
    h.update_with(input, &Dispatch::detect(true));
    h.finalize().root_bytes(len)
}
