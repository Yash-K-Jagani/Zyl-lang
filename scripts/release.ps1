# Package a release archive for the current version.
# Unsigned: signing requires a maintainer certificate (recorded
# exception for 1.0 — SHA256SUMS integrity only).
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

cargo build -q --release -p zyl-driver -p zyl-runtime
Copy-Item 'target\release\zyl.exe' (Join-Path $dist 'bin') -ErrorAction SilentlyContinue
if (-not (Test-Path (Join-Path $dist 'bin\zyl.exe'))) {
    Copy-Item 'target\release\zyl' (Join-Path $dist 'bin')
}
Copy-Item 'target\release\libzyl_runtime.a' (Join-Path $dist 'lib')
# The zyl binary links LLVM-C dynamically; bundle the DLL the build copied.
Copy-Item 'target\release\LLVM-C.dll' (Join-Path $dist 'bin')
Copy-Item 'docs\book.md' (Join-Path $dist 'share\doc\zyl')
Copy-Item 'docs\DIAGNOSTICS.md' (Join-Path $dist 'share\doc\zyl')
Copy-Item 'docs\GRAMMAR.md' (Join-Path $dist 'share\doc\zyl')

$archive = "zyl-$version-$target.zip"
Compress-Archive -Path "$dist\*" -DestinationPath $archive -Force
$hash = (Get-FileHash $archive -Algorithm SHA256).Hash.ToLowerInvariant()
"$hash  $archive" | Set-Content -NoNewline -Encoding ascii 'SHA256SUMS'
Write-Output "wrote $archive"
Write-Output "$hash  $archive"
