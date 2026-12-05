#!/usr/bin/env bash
# make_input 1025 > input_1025.bin
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
bin="$root/target/release/make_input"
[ -x "$bin" ] || (cd "$root" && cargo build --release --bin make_input >&2)
exec "$bin" "$@"
