#!/usr/bin/env bash
# Package a signed release archive for the current version (Linux).
# Set ZYL_RELEASE_KEY to a 32-byte hex Ed25519 seed to produce
# <archive>.sig; without it the archive is packaged but unsigned.
set -euo pipefail

version="$(cargo metadata --no-deps --format-version 1 \
  | python3 -c 'import json,sys; pkgs=json.load(sys.stdin)["packages"]; print(next(p["version"] for p in pkgs if p["name"]=="zyl-driver"))')"
target="$(rustc -vV | sed -n 's/^host: //p')"
dist="target/release-dist-$target"
rm -rf "$dist"
mkdir -p "$dist/bin" "$dist/lib" "$dist/share/doc/zyl"

cargo build -q --release -p zyl-runtime --features crt-main
cargo build -q --release -p zyl-driver
install -m755 target/release/zyl "$dist/bin/zyl"
install -m644 target/release/libzyl_runtime.a "$dist/lib/"
# The zyl binary links LLVM-C dynamically; bundle the shared library
# the build copied next to the artifacts.
install -m755 target/release/libLLVM-C.so* "$dist/bin/" 2>/dev/null || true
install -m644 docs/book.md docs/DIAGNOSTICS.md docs/GRAMMAR.md "$dist/share/doc/zyl/"

archive="zyl-$version-$target.tar.gz"
tar -czf "$archive" -C "$dist" .
sha256sum "$archive" > SHA256SUMS

if [ -n "${ZYL_RELEASE_KEY:-}" ]; then
  ./target/release/zyl release sign "$archive" --key "$ZYL_RELEASE_KEY"
  sha256sum "$archive.sig" >> SHA256SUMS
  echo "signed $archive"
else
  echo "warning: unsigned archive (set ZYL_RELEASE_KEY to sign)" >&2
fi
cat SHA256SUMS
