$ErrorActionPreference = 'Stop'
$check = $args -contains '--check'
cargo build -q -p zyl-driver -p zyl-bench
$benchArgs = @('run','-q','-p','zyl-bench','--')
if ($check) { $benchArgs += '--check' }
if ($args -contains '--feedback-only') { $benchArgs += '--feedback-only' }
$benchArgs += '--write-results'
$env:ZYL_BIN = (Resolve-Path 'target\debug\zyl.exe').Path
& cargo @benchArgs
exit $LASTEXITCODE
