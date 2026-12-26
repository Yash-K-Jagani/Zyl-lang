#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

FULL=0
RUNTIME=0
COMPARE=0
for arg in "$@"; do
  if [ "$arg" = "--full" ]; then FULL=1; fi
  if [ "$arg" = "--runtime" ]; then RUNTIME=1; fi
  if [ "$arg" = "--compare" ]; then COMPARE=1; fi
done

step() {
  echo "==> $1"
  shift
  "$@"
}

step 'build zyl' cargo build -q -p zyl-driver --bin zyl
export ZYL_BIN="$(pwd)/target/debug/zyl"

step 'diagnostics corpus' cargo test -q -p zyl-driver --test corpus -- --nocapture
step 'prefix never-panics' cargo test -q -p zyl-driver --test never_panics
step 'ownership and book conformance' cargo test -q -p zyl-driver --test conformance
step 'zjson real program' cargo test -q -p zyl-driver --test cli zjson_example_formats_queries_validates_and_rewrites
step 'borrowed string lowering' cargo test -q -p zyl-driver --test cli borrowed_string_methods_and_temporary_str_coercion_agree_across_engines
step 'bootstrap MIR parity' cargo test -q -p zyl-driver --test bootstrap bootstrap_mir_matches_stage0

if [ "$FULL" = 1 ]; then
  step 'bootstrap LLVM IR parity' cargo test -q -p zyl-driver --test bootstrap bootstrap_llvm_ir_compiles_and_runs
  step 'bootstrap stage-2 fixpoint' cargo test -q -p zyl-driver --test bootstrap bootstrap_stage2_fixpoint
fi
if [ "$RUNTIME" = 1 ]; then
  step 'runtime benchmark check' ./scripts/bench.sh --check
fi
if [ "$COMPARE" = 1 ]; then
  step 'example comparison suite' cargo test -q -p zyl-driver --test examples -- --nocapture
fi

echo 'eval: ok'
