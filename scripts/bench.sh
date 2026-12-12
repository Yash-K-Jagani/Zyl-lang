#!/usr/bin/env bash
set -euo pipefail
CHECK=""
FEEDBACK=""
UNCHECKED=""
for arg in "$@"; do
  if [ "$arg" = "--check" ]; then CHECK="--check"; fi
  if [ "$arg" = "--feedback-only" ]; then FEEDBACK="--feedback-only"; fi
  if [ "$arg" = "--unchecked" ]; then UNCHECKED="--unchecked"; fi
done
# Benchmarks are -O3 programs, so they link an optimized runtime. The gate
# builds the debug runtime for tests; without this the release programs
# would silently link that one and the comparison would be against an
# unoptimized runtime.
cargo build -q -p zyl-runtime --release --features crt-main
cargo build -q -p zyl-driver -p zyl-bench
export ZYL_BIN="$(pwd)/target/debug/zyl"
export ZYL_RUNTIME_DIR="$(pwd)/target/release"
cargo run -q -p zyl-bench -- $CHECK $FEEDBACK $UNCHECKED --write-results
