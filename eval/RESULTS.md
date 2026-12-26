# Evaluation results

Recorded 2026-12-26 on Windows x86-64 (PowerShell 7, Rust stable GNU toolchain,
clang from the host PATH). Commands are in [`README.md`](README.md).

## Core gates

| Gate | Result | Notes |
|---|---|---|
| Diagnostic corpus | 33/33 match | 38.6 ms wall time |
| Prefix never-panics | pass | all corpus prefixes through check + render |
| Ownership/book conformance | 9/9 pass | 104 documented codes, 4 reserved |
| `zjson` real program | pass | every command, error exit and native build |
| Borrowed string lowering | pass | interp/native/JIT agree |
| Bootstrap MIR parity | pass | 29 corpus files, ~115 s |
| Bootstrap LLVM-IR parity | pass | 21 corpus files, six clang configs, ~365 s |
| Bootstrap stage-2 fixpoint | pending run | wired into `scripts/eval.* --full` |

## Self-hosting corpus

- MIR: 29 files under `bootstrap/mir-corpus/`.
- LLVM: 21 files under `bootstrap/llvm-corpus/`.
- New borrowed-string case: `bootstrap/{mir,llvm}-corpus/string_borrows.zyl`
  covers temporary `string` → `&str` coercion, deep-copied borrowed
  `to_string`, chained `.as_str()`, and `str_trim` lowering.

## Runtime baseline (historical row)

Source: `bench/results/windows-14e2f29.json` (commit `14e2f29`, checked
arithmetic, twelve programs).

| Metric | Value | Budget |
|---|---|---|
| Geomean vs Rust | 1.011× | ≤ 1.05× (met) |
| Geomean vs C | 1.2007× | ≤ 1.15× (recorded exception) |
| Cold check | 5568.9 ms | feedback budget |
| Incremental check | 887.6 ms | feedback budget |

Rebuild the Zyl benchmark programs and rerun `scripts/bench.ps1 --check` on the
current host before comparing absolute rows.

## Language comparison suite

Command: `cargo test -p zyl-driver --test examples -- --nocapture` (or
`./scripts/eval.ps1 --compare`). Each program below is implemented in Zyl
(`zyl build --release`), Python (`python`, 3.12) and Rust (`rustc -C
opt-level=3`); all three must produce identical stdout, exit codes, and error
messages for the shared fixtures. Machine-readable values are in
[`compare-results.json`](compare-results.json).

| Program | Source lines (Zyl/Py/Rust) | Release build ms (Zyl/Rust) | Artifact bytes (Zyl/Rust) | Run ms (Zyl/Py/Rust) |
|---|---|---|---|---|
| `zcalc` | 163/93/125 | 2624.6/1116.0 | 1155584/5066468 | 22.2/72.4/16.6 |
| `zlog` | 129/54/59 | 2638.2/1467.2 | 1153024/5099514 | 17.5/75.5/16.6 |

Run time is the average of 10 process invocations with the fixture arguments,
so it includes process startup (which is why Python's interpreter startup is
visible); build time is one release build on the recorded host. Artifact bytes
are the stripped Zyl executable and the Rust executable; Python has no build
artifact. These are developer-visible observations on one host, not a
statistical benchmark.
