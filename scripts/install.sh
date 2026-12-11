# Install a release archive into a prefix (default: ./zyl-dist).
# Usage: ./scripts/install.sh <archive.tar.gz> [prefix]
# Set ZYL_TRUSTED_KEY to a pinned Ed25519 public key to require a valid
# <archive>.sig; verification uses a `zyl` already on PATH.
set -euo pipefail

archive="${1:?usage: install.sh <archive.tar.gz> [prefix]}"
prefix="${2:-zyl-dist}"

if [ -n "${ZYL_TRUSTED_KEY:-}" ]; then
  sig="$archive.sig"
  [ -f "$sig" ] || { echo "missing $sig (ZYL_TRUSTED_KEY is set)" >&2; exit 1; }
  command -v zyl >/dev/null || {
    echo "set ZYL_TRUSTED_KEY but no trusted zyl is on PATH" >&2
    exit 1
  }
  zyl release verify "$archive" --sig "$sig" --public-key "$ZYL_TRUSTED_KEY"
else
  echo "warning: installing without a pinned signature; set ZYL_TRUSTED_KEY" >&2
fi

mkdir -p "$prefix"
tar -xzf "$archive" -C "$prefix"
echo "installed zyl to $prefix/bin/zyl"
echo "add $prefix/bin to PATH to use it"
