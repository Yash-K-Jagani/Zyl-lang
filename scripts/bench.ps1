$ErrorActionPreference = 'Stop'
$check = $args -contains '--check'
# Benchmarks are -O3 programs, so they must link an optimized runtime. The
# gate builds the debug runtime for tests; without this the release
# programs would silently link that one and the C/Rust comparison would be
# against an unoptimized runtime.
cargo build -q -p zyl-runtime --release --features crt-main
cargo build -q -p zyl-driver -p zyl-bench
$benchArgs = @('run','-q','-p','zyl-bench','--')
if ($check) { $benchArgs += '--check' }
if ($args -contains '--unchecked') { $benchArgs += '--unchecked' }
if ($args -contains '--feedback-only') { $benchArgs += '--feedback-only' }
$benchArgs += '--write-results'
$env:ZYL_BIN = (Resolve-Path 'target\debug\zyl.exe').Path
$env:ZYL_RUNTIME_DIR = (Resolve-Path 'target\release').Path
& cargo @benchArgs
exit $LASTEXITCODE
