$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Set-Location (Split-Path -Parent $PSScriptRoot)

$full = $args -contains '--full'
$runtime = $args -contains '--runtime'
$compare = $args -contains '--compare'

function Invoke-Step([string]$Name, [scriptblock]$Body) {
    Write-Host "==> $Name"
    & $Body
    if ($LASTEXITCODE -ne 0) {
        Write-Error "$Name failed with exit code $LASTEXITCODE"
        exit $LASTEXITCODE
    }
}

Invoke-Step 'build zyl' { cargo build -q -p zyl-driver --bin zyl }
$env:ZYL_BIN = (Resolve-Path 'target\debug\zyl.exe').Path

Invoke-Step 'diagnostics corpus' { cargo test -q -p zyl-driver --test corpus -- --nocapture }
Invoke-Step 'prefix never-panics' { cargo test -q -p zyl-driver --test never_panics }
Invoke-Step 'ownership and book conformance' { cargo test -q -p zyl-driver --test conformance }
Invoke-Step 'zjson real program' { cargo test -q -p zyl-driver --test cli zjson_example_formats_queries_validates_and_rewrites }
Invoke-Step 'borrowed string lowering' { cargo test -q -p zyl-driver --test cli borrowed_string_methods_and_temporary_str_coercion_agree_across_engines }
Invoke-Step 'bootstrap MIR parity' { cargo test -q -p zyl-driver --test bootstrap bootstrap_mir_matches_stage0 }

if ($full) {
    Invoke-Step 'bootstrap LLVM IR parity' { cargo test -q -p zyl-driver --test bootstrap bootstrap_llvm_ir_compiles_and_runs }
    Invoke-Step 'bootstrap stage-2 fixpoint' { cargo test -q -p zyl-driver --test bootstrap bootstrap_stage2_fixpoint }
}
if ($runtime) {
    Invoke-Step 'runtime benchmark check' { & 'scripts\bench.ps1' --check }
}
if ($compare) {
    Invoke-Step 'example comparison suite' { cargo test -q -p zyl-driver --test examples -- --nocapture }
}

Write-Host 'eval: ok'
