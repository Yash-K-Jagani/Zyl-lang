# Run the cargo-fuzz targets (nightly Rust required).
#
# Usage:
#   ./scripts/fuzz.ps1 [seconds] [target]
#   ./scripts/fuzz.ps1 60 parse
#   ./scripts/fuzz.ps1 60 check
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

$seconds = if ($args.Count -ge 1) { [int]$args[0] } else { 60 }
$target = if ($args.Count -ge 2) { $args[1] } else { 'parse' }

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo is not on PATH'
}
$nightly = (& rustup toolchain list 2>$null) -match '^nightly'
if (-not $nightly) {
    throw 'cargo-fuzz needs nightly: rustup toolchain install nightly'
}
if (-not (Get-Command cargo-fuzz -ErrorAction SilentlyContinue)) {
    Write-Host 'installing cargo-fuzz (cargo install cargo-fuzz)'
    cargo install cargo-fuzz
}

Push-Location (Join-Path $PSScriptRoot '..' 'fuzz')
try {
    cargo +nightly fuzz run $target -- -max_total_time=$seconds -print_final_stats=1
} finally {
    Pop-Location
}
