#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
url="https://raw.githubusercontent.com/BLAKE3-team/BLAKE3/master/test_vectors/test_vectors.json"
curl -fsSL "$url" -o "$root/tests/test_vectors.json"
echo "wrote $root/tests/test_vectors.json"
