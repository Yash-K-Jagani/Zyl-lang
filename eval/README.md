# Evaluation artifact guide

This directory is the reproducible evidence bundle for Zyl 1.0. Every claim
maps to a command that runs from the repository root and to an observable
result. The guide intentionally separates measured facts from known exceptions
so the 1.0 story stays honest as the compiler changes.

## Quick start

```console
$ ./scripts/eval.ps1             # core: diagnostics, ownership, zjson, borrowed strings, bootstrap MIR
$ ./scripts/eval.ps1 --full      # also bootstrap LLVM-IR parity and the stage-2 self-hosting fixpoint
$ ./scripts/eval.ps1 --runtime   # also run the twelve-program runtime benchmark check
$ ./scripts/eval.ps1 --compare   # language comparison suite (Zyl vs Python/Rust)
```

`scripts/eval.sh` is the POSIX counterpart. `--full`, `--runtime` and
`--compare` can be combined. The scripts only orchestrate test binaries and
benchmark tools already in the repository; no assertion lives in a second
harness.

## Claim matrix

| Claim | Command | Expected |
|---|---|---|
| Real program (`examples/zjson`) builds and serves every command | `cargo test -p zyl-driver --test cli zjson_example_formats_queries_validates_and_rewrites` | `format`, `format --write`, `minify`, `validate`, `get`, documented exit codes, and `zyl build` all pass |
| Borrowed string lowering agrees on interpreter/native/JIT | `cargo test -p zyl-driver --test cli borrowed_string_methods_and_temporary_str_coercion_agree_across_engines` | same stdout on all three engines |
| Diagnostic corpus is byte-exact and within budget | `cargo test -p zyl-driver --test corpus -- --nocapture` | 33 cases, 0 mismatches, wall time under the 2 s budget |
| Malformed input never panics the compiler | `cargo test -p zyl-driver --test never_panics` | every prefix and mutation returns a rendered diagnostic or success |
| Strictness rules R1–R15, reserved codes, book examples | `cargo test -p zyl-driver --test conformance` | 9 tests pass including 104 documented codes, 4 reserved |
| Comparison programs agree in Zyl, Python and Rust | `cargo test -p zyl-driver --test examples -- --nocapture` | every `examples/compare/*` program and `examples/zlisp` produces identical stdout, exit codes and error behavior; metrics table printed |
| Named-field enum variant literals agree across engines | `cargo test -p zyl-driver --test std std_agrees_across_engines` | `tests/std/enum_named_fields.zyl` matches on interp/native/JIT |
| `eprint` formatting matches `print` on stderr across engines | `cargo test -p zyl-driver --test cli eprint_formats_like_print_on_stderr_without_a_newline` | interp/native/JIT agree; no implicit newline |
| Map content keys and mutable borrows agree across engines | `cargo test -p zyl-driver --test cli map_string_keys_and_mutable_borrows_agree_across_engines` | interp/native/JIT agree on dynamic string keys, empty keys, `&mut Map` reuse, and `Map<&str, _>` coercion |
| Self-hosted compiler matches stage-0 MIR | `cargo test -p zyl-driver --test bootstrap bootstrap_mir_matches_stage0` | identical MIR over `bootstrap/mir-corpus/` (30 files) |
| Self-hosted LLVM IR compiles and behaves like stage 0 | `cargo test -p zyl-driver --test bootstrap bootstrap_llvm_ir_compiles_and_runs` | six clang configurations agree on stdout and exit code over 22 corpus files |
| Bootstrap reaches a stage-2 fixpoint | `cargo test -p zyl-driver --test bootstrap bootstrap_stage2_fixpoint` | B2 and B3 produce identical expanded source and MIR, and corpus MIR matches stage 0 |
| Runtime stays within the Rust budget | `./scripts/bench.ps1 --check` | twelve programs with equal checksums; geomean ≤ 1.05× Rust (C budget is a recorded exception; see below) |
| Language comparison suite runs identically in Zyl, Python and Rust | `./scripts/eval.ps1 --compare` | same as above through the one-shot eval runner; metrics recorded in `eval/RESULTS.md` and `eval/compare-results.json` |
| Installed release runs without Rust, LLVM, clang, or a C compiler on `PATH` | install an archive with `scripts/install.*` and follow the README Quickstart under a restricted `PATH` | `zyl doctor` exits 0 with bundled `rust-lld`/runtime; `new`, `check`, `fmt`, `run` (native/JIT/interp), and `build` pass; recorded in `eval/RESULTS.md` |

## Artifact layout

- `eval/baseline.json` — machine-readable snapshot of the claims, file counts,
  gate names, runtime numbers and comparison suite.
- `eval/RESULTS.md` — human-readable measured tables and environment details.
- `../docs/RESEARCH.md` — research note interpreting the evidence, findings,
  and threats to validity.
- `eval/compare-results.json` — last recorded metrics for the comparison suite
  (source lines, build time, artifact size, run time); regenerate with
  `ZYL_COMPARE_RESULTS=eval/compare-results.json cargo test -p zyl-driver --test examples -- --nocapture`.
- `examples/` — real programs used both as user-facing examples and as
  end-to-end regression tests. `examples/compare/*` and `examples/zlisp/` hold
  the multi-language comparison programs (Zyl, Python, Rust) and their shared
  `cases.txt` / `expected.txt` fixtures.
- `bootstrap/mir-corpus/`, `bootstrap/llvm-corpus/` — self-hosting parity corpora.
- `bench/` — twelve-program Zyl/Rust/C runtime suite.
- `scripts/eval.ps1`, `scripts/eval.sh` — one-shot orchestration for all of the above.

## Baseline snapshot

The current baseline is recorded in [`RESULTS.md`](RESULTS.md) and
[`baseline.json`](baseline.json) (recorded 2026-12-26 on Windows x86-64). The
runtime row comes from `bench/results/windows-14e2f29.json`; re-run the benchmark
on the current host and commit a new result file before comparing absolute
numbers. The C runtime budget (≤ 1.15×) is not met at that row (1.20×); it is a
documented exception, not hidden by the gate.

## Known limits

- The interpreter intentionally rejects extern-heavy modules (`std::io`,
  `std::process`); `zjson` and the process-based examples run on `native`/`jit`.
- A benchmark row is tied to its host, OS and commit. The recorded row is not
  a cross-machine promise.
- Self-hosted LLVM-IR parity is tested over the checked-in corpus; adding a new
  intrinsic to stage 0 requires adding it to the corpus and implementing it in
  `bootstrap/src/llvm_emit.zyl` or the gate will catch a silent gap.
- `--full` requires clang and a working linker; `--runtime` requires the
  benchmark toolchain (hyperfine, Rust, clang) described in `bench/README.md`.
- `--compare` verifies the Zyl implementation everywhere; it additionally
  compares Python and Rust when those toolchains are on `PATH` and reports
  skipped languages otherwise. Run-time columns include process startup, so
  they measure the developer-visible CLI experience rather than kernel-only
  throughput.

## Refreshing the baseline

When behavior, counts, or measured numbers move, update the relevant count or
result in `eval/baseline.json`, refresh `eval/RESULTS.md`, and re-run:

```console
$ ./scripts/eval.ps1 --full
```

Commit benchmark result files whenever runtime numbers change.
