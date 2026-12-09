$ErrorActionPreference = 'Stop'
$check = $args -contains '--check'
cargo build -q -p zyl-driver -p zyl-bench
$benchArgs = @('run','-q','-p','zyl-bench','--')
if ($check) { $benchArgs += '--check' }
$benchArgs += '--write-results'
$env:ZYL_BIN = (Resolve-Path 'target\debug\zyl.exe').Path
& cargo @benchArgs
exit $LASTEXITCODE
