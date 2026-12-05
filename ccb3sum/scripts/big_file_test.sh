#!/usr/bin/env bash
# 2 GB correctness + bounded-memory check.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
cargo build --release --bins >&2
tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
head -c 2000000000 /dev/zero > "$tmp/big.bin"

echo "ccb3sum (streaming, no mmap):"
if command -v /usr/bin/time >/dev/null; then
  /usr/bin/time -v ./target/release/ccb3sum --no-mmap "$tmp/big.bin" 2> "$tmp/time.txt" || true
  grep -E "Maximum resident set size" "$tmp/time.txt" || /usr/bin/time -l ./target/release/ccb3sum --no-mmap "$tmp/big.bin"
else
  ./target/release/ccb3sum --no-mmap "$tmp/big.bin"
fi

a="$(./target/release/ccb3sum --no-names --no-mmap "$tmp/big.bin")"
b="$(./target/release/ccb3sum --no-names "$tmp/big.bin")"
[ "$a" = "$b" ] || { echo "mmap/streaming mismatch"; exit 1; }
if command -v b3sum >/dev/null; then
  c="$(b3sum --no-names "$tmp/big.bin")"
  [ "$a" = "$c" ] || { echo "mismatch vs b3sum"; exit 1; }
fi
echo "2 GB digest OK: $a"
