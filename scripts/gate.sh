#!/usr/bin/env bash
set -euo pipefail

echo "==> fmt"
cargo fmt --all -- --check
echo "==> clippy"
cargo clippy --workspace --all-targets -- -D warnings
echo "==> runtime"
cargo build -p zyl-runtime --features crt-main
echo "==> test"
cargo test --workspace
echo "gate: ok"
