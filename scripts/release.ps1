# Package a signed release archive for the current version.
# Set ZYL_RELEASE_KEY to a 32-byte hex Ed25519 seed to produce
# <archive>.sig; without it the archive is packaged but unsigned.
$ErrorActionPreference = 'Stop'

$version = (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).packages[0].version
# Workspace version lives on the root manifest; take it from zyl-driver.
$driver = (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).packages |
    Where-Object { $_.name -eq 'zyl-driver' }
$version = $driver.version

$target = rustc -vV | Select-String '^host:' | ForEach-Object { ($_ -split ':')[1].Trim() }
$dist = Join-Path 'target' "release-dist-$target"
if (Test-Path $dist) { Remove-Item -Recurse -Force $dist }
New-Item -ItemType Directory -Force (Join-Path $dist 'bin') | Out-Null
New-Item -ItemType Directory -Force (Join-Path $dist 'lib') | Out-Null
New-Item -ItemType Directory -Force (Join-Path $dist 'share' 'doc' 'zyl') | Out-Null

cargo build -q --release -p zyl-runtime --features crt-main
cargo build -q --release -p zyl-driver
Copy-Item 'target\release\zyl.exe' (Join-Path $dist 'bin') -ErrorAction SilentlyContinue
if (-not (Test-Path (Join-Path $dist 'bin\zyl.exe'))) {
    Copy-Item 'target\release\zyl' (Join-Path $dist 'bin')
}
Copy-Item 'target\release\libzyl_runtime.a' (Join-Path $dist 'lib')
# The zyl binary links LLVM-C dynamically; bundle the DLL the build copied.
Copy-Item 'target\release\LLVM-C.dll' (Join-Path $dist 'bin')
# Standalone linking: bundle rust-lld and the GNU CRT/import libraries so
# installed builds do not need a Rust toolchain, gcc, or LLVM on PATH.
$sysroot = (rustc --print sysroot).Trim()
$lld = Join-Path $sysroot "lib\rustlib\$target\bin\rust-lld.exe"
if (-not (Test-Path $lld)) { throw "rust-lld not found at $lld" }
Copy-Item $lld (Join-Path $dist 'bin\rust-lld.exe')
# rust-lld on windows-gnu imports the toolchain's GCC/pthread DLLs from its
# own directory; bundle them beside the linker.
Get-ChildItem (Split-Path -Parent $lld) -Filter '*.dll' | ForEach-Object {
    Copy-Item $_.FullName (Join-Path $dist 'bin') -Force
}
$crt = Join-Path $sysroot "lib\rustlib\$target\lib\self-contained"
if (Test-Path $crt) {
    New-Item -ItemType Directory -Force (Join-Path $dist 'lib\zyl-crt') | Out-Null
    Copy-Item (Join-Path $crt '*') (Join-Path $dist 'lib\zyl-crt') -Recurse -Force
} elseif ($target -like '*windows*') {
    throw "CRT self-contained directory not found at $crt (rustup component add rust-mingw)"
}
Copy-Item 'docs\book.md' (Join-Path $dist 'share\doc\zyl')
Copy-Item 'docs\DIAGNOSTICS.md' (Join-Path $dist 'share\doc\zyl')
Copy-Item 'docs\GRAMMAR.md' (Join-Path $dist 'share\doc\zyl')

$archive = "zyl-$version-$target.zip"
Compress-Archive -Path "$dist\*" -DestinationPath $archive -Force
$hash = (Get-FileHash $archive -Algorithm SHA256).Hash.ToLowerInvariant()
"$hash  $archive" | Set-Content -NoNewline -Encoding ascii 'SHA256SUMS'
Write-Output "wrote $archive"
Write-Output "$hash  $archive"

$key = $env:ZYL_RELEASE_KEY
if ($key) {
    & 'target\release\zyl.exe' release sign $archive --key $key
    if ($LASTEXITCODE -ne 0) { throw "signing failed" }
    $sig = "$archive.sig"
    $sigHash = (Get-FileHash $sig -Algorithm SHA256).Hash.ToLowerInvariant()
    Add-Content -Encoding ascii 'SHA256SUMS' "`n$sigHash  $sig"
    Write-Output "signed $archive"
} else {
    Write-Output "warning: unsigned archive (set ZYL_RELEASE_KEY to sign)"
}
