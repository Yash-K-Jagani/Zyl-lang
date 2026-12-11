$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function Invoke-Step([string]$Name, [scriptblock]$Body) {
    Write-Host "==> $Name"
    & $Body
    if ($LASTEXITCODE -ne 0) {
        Write-Error "$Name failed with exit code $LASTEXITCODE"
        exit $LASTEXITCODE
    }
}

Invoke-Step 'fmt' { cargo fmt --all -- --check }
Invoke-Step 'clippy' { cargo clippy --workspace --all-targets -- -D warnings }
Invoke-Step 'runtime' { cargo build -p zyl-runtime --features crt-main }
Invoke-Step 'test' { cargo test --workspace }

Write-Host 'gate: ok'
