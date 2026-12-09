#!/usr/bin/env bash
set -euo pipefail
CHECK=""
for arg in "$@"; do
  if [ "$arg" = "--check" ]; then CHECK="--check"; fi
done
cargo build -q -p zyl-driver -p zyl-bench
export ZYL_BIN="$(pwd)/target/debug/zyl"
cargo run -q -p zyl-bench -- $CHECK --write-results
