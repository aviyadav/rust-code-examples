# ccb3sum — a from-scratch BLAKE3 in Rust

Below is a complete, working project: a library (ccb3) implementing BLAKE3 from the spec, plus a b3sum-compatible CLI (ccb3sum) covering Steps 0–9 and every "Going Further" item (--check, --raw, threads, SIMD, mmap, benchmarks, streaming library API), with tests for each feature.

```txt
ccb3sum/
├── Cargo.toml
├── README.md
├── .gitignore
├── src/
│   ├── lib.rs            # library facade + one-shot helper
│   ├── consts.rs         # IV, flags, message permutation
│   ├── compress.rs       # Step 1: G, round, 7-round compression
│   ├── chunk.rs          # Step 2: chunk state (16 blocks)
│   ├── hasher.rs         # Steps 2–4, 7, 8: CV stack, tree, XOF, modes
│   ├── tree.rs           # Step 3 + Going Further: slice tree, rayon, SIMD groups
│   ├── simd.rs           # Going Further: 4-way SSE2 / 8-way AVX2 lanes
│   ├── io.rs             # Step 6 + Going Further: streaming reads / mmap
│   ├── hex.rs            # lowercase hex encode/decode
│   ├── reference.rs      # slow spec-literal implementation (differential tests)
│   └── bin/
│       ├── ccb3sum/{main.rs,cli.rs,check.rs}
│       └── make_input.rs # Step Zero test-input generator
├── tests/                # one file per step / per extra feature
└── scripts/              # fetch vectors, make_input, bench, big-file/memory test
```

# ccb3sum — build your own BLAKE3

A from-scratch BLAKE3 implementation in Rust (`ccb3` library) plus a
`b3sum`-compatible command line tool (`ccb3sum`). Correctness first, then
threads, SIMD and mmap.

## Build & run

```bash
cargo build --release
export PATH="$PWD/target/release:$PATH"

printf "" | ccb3sum
# af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262  -

make_input 1025 > input_1025.bin
ccb3sum input_1025.bin
ccb3sum -l 131 input_1025.bin
printf 'whats the Elvish word for friend' | ccb3sum --keyed input_1025.bin
ccb3sum --derive-key "BLAKE3 2019-12-27 16:29:52 test vectors context" input_1025.bin
ccb3sum input_1025.bin > sums.txt && ccb3sum --check sums.txt
```

Optional extras: `cargo install b3sum` (cross-checking), and
`scripts/fetch_test_vectors.sh` to download the official `test_vectors.json`.

## CLI

```
-l, --length N     output bytes (default 32, XOF)
    --no-names     digest only
    --raw          raw bytes, single input only
    --keyed        32-byte key read from stdin (input must be a file)
    --derive-key CONTEXT
    --check        verify "digest  name" lists (--quiet, --status)
-j, --jobs N       worker threads
    --no-mmap      stream reads instead of mmap
    --no-simd      disable 4/8-way SIMD chunk hashing
-h, --help  -V, --version
```

Exit status: `0` OK, `1` I/O or verification failure, `2` usage error.
Unreadable files are reported on stderr and the remaining files are still hashed.

## How it works

| Piece | Where |
|---|---|
| G / round / 7-round compression, little-endian words, wrapping adds | `src/compress.rs` |
| Chunk = 16 blocks, `CHUNK_START`/`CHUNK_END`, zero-padded short final block with its real length | `src/chunk.rs` |
| CV stack, parent nodes (`PARENT`, counter 0, block len 64), `ROOT` only at the root, XOF output counter | `src/hasher.rs` |
| Tree over a slice: left side = largest power-of-two chunk count leaving ≥1 chunk on the right | `src/tree.rs` |
| Keyed hash (`KEYED_HASH`, key as IV), derive key (`DERIVE_KEY_CONTEXT` → context key → `DERIVE_KEY_MATERIAL`) | `Mode` in `src/hasher.rs` |
| 4-lane SSE2 / 8-lane AVX2 compression, one chunk per lane, runtime detected | `src/simd.rs` |
| rayon subtree parallelism, mmap, bounded-memory streaming reads | `src/tree.rs`, `src/io.rs` |
| Slow spec-literal oracle used by tests | `src/reference.rs` |

## Library (streaming interface)

```rust
use ccb3::{Hasher, Mode};

let mut h = Hasher::new();          // or new_keyed(&key) / new_derive_key(ctx)
h.update(b"hello ");
h.update(b"world");
let digest = h.finalize_digest();   // [u8; 32]
let mut xof = [0u8; 131];
h.finalize().fill(&mut xof);        // extended output, same prefix
// Hasher also implements std::io::Write, so io::copy works.
```

## Tests

```bash
cargo test --release                      # unit + integration, all steps & extras
scripts/fetch_test_vectors.sh && cargo test --release   # adds official JSON vectors
cargo test --release -- --ignored         # 2 GB test (needs disk space)
scripts/bench.sh 512                      # benchmark + mmap comparison
scripts/big_file_test.sh                  # 2 GB correctness + peak RSS
```

Three independent oracles are used: the published vectors in the challenge,
the official `blake3` crate (dev-dependency only), and `src/reference.rs`.
`b3sum` is used as well when it is installed.

| Step / extra | Tests |
|---|---|
| 0 setup / `make_input` | `tests/make_input_cli.rs` |
| 1 compression, ≤64 bytes | `src/compress.rs` unit tests, `tests/step1_single_block.rs` |
| 2 one chunk, boundaries | `src/chunk.rs` unit tests, `tests/step2_chunk.rs` |
| 3 tree of chunks | `src/tree.rs` unit tests, `tests/step3_tree.rs` |
| 4 extended output | `tests/step4_xof.rs` |
| 5 CLI format, stdin, `-`, `--no-names` | `src/bin/ccb3sum/cli.rs` tests, `tests/step5_cli.rs` |
| 6 errors, big files, memory | `tests/step6_errors_and_big_files.rs`, `scripts/big_file_test.sh` |
| 7 keyed hashing | `tests/step7_keyed.rs` |
| 8 key derivation | `tests/step8_derive_key.rs` |
| 9 official vectors, 3 modes × 131 bytes | `tests/step9_official_vectors.rs` |
| `--check` | `src/bin/ccb3sum/check.rs` tests, `tests/going_check.rs` |
| `--raw` | `tests/going_raw.rs` |
| threads / SIMD / mmap | `src/simd.rs` tests, `tests/going_parallel_simd_mmap.rs` |
| streaming library | `src/hasher.rs` tests, `tests/going_library_streaming.rs` |
| benchmarks | `scripts/bench.sh` |

## Notes

* mmap assumes the file is not concurrently rewritten (same caveat as `b3sum`);
  if mapping fails the tool silently falls back to streaming reads.
* `--check` accepts the `digest  name` and `digest *name` forms, CRLF line
  endings and blank lines; digest length is taken from each line, so extended
  output lists verify correctly. GNU `\`-escaped file names are not supported.
* Build without accelerations: `cargo build --release --no-default-features`.


### Quick start

```bash
cargo build --release
cargo test --release            # every step + every "going further" feature
scripts/fetch_test_vectors.sh   # optional: official vectors
cargo test --release
scripts/bench.sh 512            # threads vs SIMD vs mmap vs b3sum/sha256sum/md5sum
```

### To test the 

```txt
printf "a" | ccb3sum
printf "hello world" | ccb3sum
make_input 63 > input_63.bin && ccb3sum input_63.bin
make_input 64 > input_64.bin && ccb3sum input_64.bin
```

Make the bare names work

```bash
# a) current shell only (Linux/macOS)
export PATH="$PWD/target/release:$PATH"

# b) install into ~/.cargo/bin (usually already on PATH)
cargo install --path .

# c) copy somewhere permanent
cp target/release/ccb3sum target/release/make_input ~/.local/bin/
```

**Check**

```bash
ccb3sum --version
make_input 4 | xxd     # 00000000: 0001 0203
```

```posershell
[IO.File]::WriteAllBytes("a.txt", [byte[]][char[]]"a")
ccb3sum --no-names a.txt
```

Other cases:

```bash
printf "a" | ccb3sum --no-names
# 17762fddd969a453925d65717ac3eea21320b66b54342fde15128d6caf21215f

printf "hello world" | ccb3sum --no-names
# d74981efa70a0c880b8d8c1985d075dbcbf679b99a5f9914e5aaf96b831a9e24

make_input 63 > input_63.bin && ccb3sum --no-names input_63.bin
# e9bc37a594daad83be9470df7f7b3798297c3d834ce80ba85d6e207627b7db7b

make_input 64 > input_64.bin && ccb3sum --no-names input_64.bin
# 4eed7141ea4a5cd4b788606bd23f46e212af9cacebacdc7d1f4c6dc7f2511b98

printf "" | ccb3sum --no-names
# af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262
```

Usage without --no-names

```bash
printf "a" | ccb3sum
# 17762fdd…21215f  -
ccb3sum input_63.bin
# e9bc37a5…b7db7b  input_63.bin
```

#### Without touching PATH

```bash
cargo run --release -q --bin make_input -- 63 > input_63.bin
cargo run --release -q --bin ccb3sum -- --no-names input_63.bin
printf "a" | cargo run --release -q --bin ccb3sum -- --no-names
```

#### Side-by-side with the official tool, if installed:

```bash
for n in 63 64 65 127 128 129 1023 1024 1025 2048 3072 102400; do
  make_input "$n" > "in_$n.bin"
  a=$(ccb3sum --no-names "in_$n.bin")
  b=$(b3sum   --no-names "in_$n.bin")
  [ "$a" = "$b" ] && echo "$n OK" || echo "$n MISMATCH: $a vs $b"
done
```
