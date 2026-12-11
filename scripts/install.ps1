# Install a release archive into a prefix (default: .\zyl-dist).
# Usage: .\scripts\install.ps1 <archive.zip> [prefix]
# Set ZYL_TRUSTED_KEY to a pinned Ed25519 public key to require a valid
# <archive>.sig; verification uses a `zyl` already on PATH.
param(
    [Parameter(Mandatory = $true)][string]$Archive,
    [string]$Prefix = 'zyl-dist'
)
$ErrorActionPreference = 'Stop'

if ($env:ZYL_TRUSTED_KEY) {
    $sig = "$Archive.sig"
    if (-not (Test-Path $sig)) { throw "missing $sig (ZYL_TRUSTED_KEY is set)" }
    $zyl = Get-Command zyl -ErrorAction SilentlyContinue
    if (-not $zyl) {
        throw 'set ZYL_TRUSTED_KEY but no trusted `zyl` is on PATH to run `zyl release verify`'
    }
    & $zyl.Source release verify $Archive --sig $sig --public-key $env:ZYL_TRUSTED_KEY
    if ($LASTEXITCODE -ne 0) { throw 'release signature verification failed' }
} else {
    Write-Warning 'installing without a pinned signature; set ZYL_TRUSTED_KEY to verify'
}

New-Item -ItemType Directory -Force $Prefix | Out-Null
Expand-Archive -Path $Archive -DestinationPath $Prefix -Force
Write-Output "installed zyl to $Prefix\bin\zyl.exe"
Write-Output "add $Prefix\bin to PATH to use it"
