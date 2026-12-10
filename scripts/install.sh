# Install a release archive into a prefix (default: ./zyl-dist).
# Usage: ./scripts/install.sh <archive.tar.gz> [prefix]
set -euo pipefail

archive="${1:?usage: install.sh <archive.tar.gz> [prefix]}"
prefix="${2:-zyl-dist}"
mkdir -p "$prefix"
tar -xzf "$archive" -C "$prefix"
echo "installed zyl to $prefix/bin/zyl"
echo "add $prefix/bin to PATH to use it"
