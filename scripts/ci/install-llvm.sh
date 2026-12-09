#!/usr/bin/env bash
# Install the LLVM major version pinned in LLVM_VERSION on a Debian/Ubuntu
# runner, and export the variables the build understands.
set -euo pipefail

major="$(tr -d '[:space:]' < LLVM_VERSION)"
codename="$(lsb_release -cs)"

echo "installing LLVM ${major} for ${codename}"

curl -fsSL https://apt.llvm.org/llvm-snapshot.gpg.key \
  | sudo tee /etc/apt/trusted.gpg.d/apt.llvm.org.asc >/dev/null
echo "deb http://apt.llvm.org/${codename}/ llvm-toolchain-${codename}-${major} main" \
  | sudo tee /etc/apt/sources.list.d/llvm-${major}.list >/dev/null

sudo apt-get update -q
sudo apt-get install -y "llvm-${major}-dev"

config="/usr/lib/llvm-${major}/bin/llvm-config"
if [ ! -x "$config" ]; then
  echo "llvm-${major}-dev did not install $config" >&2
  exit 1
fi

if [ -n "${GITHUB_ENV:-}" ]; then
  {
    echo "ZYL_LLVM_CONFIG=$config"
    echo "LLVM_MAJOR=$major"
    echo "LD_LIBRARY_PATH=/usr/lib/llvm-${major}/lib:${LD_LIBRARY_PATH:-}"
  } >> "$GITHUB_ENV"
fi

echo "ZYL_LLVM_CONFIG=$config"
