# Evaluation anchor

The evaluation anchor is the smallest reproducible set of measurements that
keeps Zyl's 1.0 claims honest while the compiler and standard library keep
changing. It covers four axes:

| Axis | Anchor | Reproduce |
|---|---|---|
| Real program | `examples/zjson` builds and runs every command/error path | `cargo test -p zyl-driver --test cli zjson_example_formats_queries_validates_and_rewrites` |
| Diagnostics | byte-exact diagnostic corpus, reserved-code pin, prefix and mutation never-panics, ownership rules R1-R15 | `scripts/eval.ps1` (or `scripts/eval.sh`) |
| Verification | self-hosted MIR matches stage 0; bootstrap LLVM IR compiles and behaves like stage 0 | `cargo test -p zyl-driver --test bootstrap bootstrap_mir_matches_stage0` and `bootstrap_llvm_ir_compiles_and_runs` |
| Runtime | twelve-program Zyl/Rust/C suite with equal checksums, plus 56k-line check latency | `scripts/bench.ps1 --check` (or `scripts/bench.sh --check`) |

## One-shot run

```console
$ ./scripts/eval.ps1            # diagnostics, ownership, zjson, bootstrap MIR gate
$ ./scripts/eval.ps1 --full     # also bootstrap LLVM-IR parity (needs clang)
$ ./scripts/eval.ps1 --runtime  # also run the full runtime benchmark check
```

`scripts/eval.sh` is the POSIX counterpart. The scripts only orchestrate
existing test and benchmark commands; no test is duplicated in a second
harness.

## Baseline (1.0.0, 2026-12-26)

The structured snapshot lives in [`baseline.json`](baseline.json). Key values:

- **Diagnostics:** 104 documented codes (4 reserved), 33 byte-exact corpus cases,
  42 `tests/std` programs, deterministic mutation and corpus-prefix never-panics
  checks; the corpus has a two-second wall-time budget.
- **Ownership:** conformance tests pin each strictness rule R1-R15, including
  move-by-default (E4001), checked overflow faults vs `unchecked`, and the
  concurrency `Send` rejection (E4011).
- **Real program:** `zjson` passes `format`, `format --write`, `minify`,
  `validate`, `get`, all documented error exits, and `zyl build --offline`.
- **Verification:** bootstrap MIR parity over 29 corpus files and LLVM-IR
  parity over 21 corpus files. Both compilers mirror the string-view MIR fixes
  exercised by `bootstrap/*-corpus/string_borrows.zyl`.
- **Runtime:** checked arithmetic at `14e2f29` on Windows x86-64 measured
  **1.01× Rust / 1.20× C** geometric mean (`bench/results/windows-14e2f29.json`);
  the Rust budget is met, while the C result remains the documented Phase 13
  exception on that host. The feedback path measured 5.57 s cold / 0.89 s warm
  in the same row. Re-run `scripts/bench.ps1 --check` on the current host
  before comparing numbers.

When refreshing the baseline, update `baseline.json`, the file counts, and the
date together, and commit the benchmark result file if runtime numbers moved.
