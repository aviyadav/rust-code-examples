#!/usr/bin/env bash
# Usage: scripts/bench.sh [SIZE_MB]
set -euo pipefail
size_mb="${1:-512}"
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
cargo build --release --bins >&2
tmp="$(mktemp -d)"; trap 'rm -rf "$tmp"' EXIT
file="$tmp/bench.bin"
echo "generating ${size_mb} MiB of input..."
head -c "$((size_mb * 1024 * 1024))" /dev/zero > "$file"

ccb3="./target/release/ccb3sum"
echo "verifying digests agree..."
ours="$($ccb3 --no-names "$file")"
if command -v b3sum >/dev/null; then
  theirs="$(b3sum --no-names "$file")"
  [ "$ours" = "$theirs" ] || { echo "MISMATCH vs b3sum"; exit 1; }
fi
echo "digest: $ours"

timeit() {
  local label="$1"; shift
  local best=999999 t
  for _ in 1 2 3; do
    t=$( { TIMEFORMAT='%3R'; time "$@" >/dev/null 2>/dev/null; } 2>&1 )
    best=$(awk -v a="$best" -v b="$t" 'BEGIN{print (b<a)?b:a}')
  done
  printf '%-40s %8s s\n' "$label" "$best"
}

echo
printf '%-40s %8s\n' "tool / configuration" "best of 3"
timeit "ccb3sum (mmap, threads, SIMD)"   "$ccb3" --no-names "$file"
timeit "ccb3sum --no-mmap"               "$ccb3" --no-names --no-mmap "$file"
timeit "ccb3sum --jobs 1"                "$ccb3" --no-names --jobs 1 "$file"
timeit "ccb3sum --jobs 1 --no-simd"      "$ccb3" --no-names --jobs 1 --no-simd "$file"
timeit "ccb3sum --no-mmap --no-simd -j1" "$ccb3" --no-names --no-mmap --no-simd --jobs 1 "$file"
command -v b3sum     >/dev/null && timeit "b3sum (official)"  b3sum --no-names "$file"
command -v sha256sum >/dev/null && timeit "sha256sum"         sha256sum "$file"
command -v md5sum    >/dev/null && timeit "md5sum"            md5sum "$file"
