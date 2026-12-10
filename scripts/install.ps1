# Install a release archive into a prefix (default: .\zyl-dist).
# Usage: .\scripts\install.ps1 <archive.zip> [prefix]
param(
    [Parameter(Mandatory = $true)][string]$Archive,
    [string]$Prefix = 'zyl-dist'
)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force $Prefix | Out-Null
Expand-Archive -Path $Archive -DestinationPath $Prefix -Force
Write-Output "installed zyl to $Prefix\bin\zyl.exe"
Write-Output "add $Prefix\bin to PATH to use it"
