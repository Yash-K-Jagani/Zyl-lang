#!/usr/bin/env bash
set -euo pipefail
CHECK=""
FEEDBACK=""
for arg in "$@"; do
  if [ "$arg" = "--check" ]; then CHECK="--check"; fi
  if [ "$arg" = "--feedback-only" ]; then FEEDBACK="--feedback-only"; fi
done
cargo build -q -p zyl-driver -p zyl-bench
export ZYL_BIN="$(pwd)/target/debug/zyl"
cargo run -q -p zyl-bench -- $CHECK $FEEDBACK --write-results
