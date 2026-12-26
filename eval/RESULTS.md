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
| Bootstrap MIR parity | pass | 30 corpus files, ~115 s |
| Bootstrap LLVM-IR parity | pass | 22 corpus files, six clang configs, ~376 s |
| Bootstrap stage-2 fixpoint | pass | B2/B3 self-hosted MIR and corpus agree, ~423 s |

## Clean-machine release install

Validated 2026-12-26 on Windows x86-64 with the release archive rebuilt from
HEAD (`zyl-1.0.0-x86_64-pc-windows-gnu.zip`, 98,483,518 bytes). The archive
bundles `bin/LLVM-C.dll`, `bin/rust-lld.exe` plus its MinGW runtime DLLs,
`lib/libzyl_runtime.a`, and `lib/zyl-crt/` (the toolchain's self-contained CRT
and import libraries). It was installed with `scripts/install.ps1` into a fresh
prefix, then exercised with `PATH` limited to the installed `bin`, `System32`,
and `Windows`; `RUSTUP_HOME` and `CARGO_HOME` pointed at nonexistent
directories; all `ZYL_*` overrides were unset; and `clang` was absent from
that `PATH`.

| Step | Result |
|---|---|
| `zyl doctor` | exit 0; bundled `rust-lld` and runtime reported; LLVM linked in-process |
| `zyl new hello` | exit 0; creates `zyl.toml` and `src/main.zyl` |
| `zyl check src/main.zyl` | exit 0; 0 errors, 0 warnings |
| `zyl fmt --check src/main.zyl` | exit 0; generated template is formatter-clean |
| `zyl run --engine=native` | `hello, zyl`, exit 0 (linked with bundled `rust-lld` + CRT) |
| `zyl run --engine=jit` | `hello, zyl`, exit 0 |
| `zyl run --engine=interp` | `hello, zyl`, exit 0 without waiting on stdin |
| `zyl build --offline` | built `main.exe`; runs and prints `hello, zyl` |
| `zyl build --release --offline -o hello-release.exe` | built stripped binary; runs and prints `hello, zyl` |
| piped stdin to interp `std::io::read_line` | `piped-input`, exit 0 |

The local validation archive was rebuilt without `ZYL_RELEASE_KEY` (no signing
seed was available), so signature verification was not re-run for this row;
the `scripts/install.*` `ZYL_TRUSTED_KEY` verification path is unchanged.

## Self-hosting corpus

- MIR: 30 files under `bootstrap/mir-corpus/`.
- LLVM: 22 files under `bootstrap/llvm-corpus/`.
- New borrowed-string case: `bootstrap/{mir,llvm}-corpus/string_borrows.zyl`
  covers temporary `string` → `&str` coercion, deep-copied borrowed
  `to_string`, chained `.as_str()`, and `str_trim` lowering.
- New enum-literal case: `bootstrap/{mir,llvm}-corpus/enum_named_literals.zyl`
  covers construction and matching of named-field enum variants, including
  shorthand field initialization.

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
| `zcalc` | 163/93/125 | 2697.8/1118.9 | 1155072/5066468 | 16.0/63.2/16.2 |
| `zcsv` | 160/81/74 | 2557.5/1760.7 | 1153024/5112046 | 16.4/63.7/16.6 |
| `zlisp` | 839/428/605 | 5245.8/2096.8 | 1254400/5102741 | 148.7/137.6/28.9 |
| `zlog` | 129/54/59 | 2723.1/1459.4 | 1152512/5099514 | 16.9/74.6/16.8 |
| `zmandel` | 70/61/61 | 2582.0/849.2 | 1148928/5064869 | 17.9/86.5/16.5 |
| `zmd` | 243/142/212 | 2723.4/1529.5 | 1157120/5082675 | 16.9/65.1/17.0 |

Run time is the average of 10 process invocations with the fixture arguments,
so it includes process startup (which is why Python's interpreter startup is
visible); build time is one release build on the recorded host. Artifact bytes
are the stripped Zyl executable and the Rust executable; Python has no build
artifact. These are developer-visible observations on one host, not a
statistical benchmark.

`zlisp` (`examples/zlisp/`) is the largest comparison program and the first
where Zyl is slower than Python on wall-clock run time (148.7 ms vs 137.6 ms;
Rust 28.9 ms) on this host. Writing it exposed a compiler bug: named-field
enum variant literals were parsed and checked but lowered as unit values;
stage-0 sema/MIR and the self-hosted compiler now construct real variant
payloads, covered by `tests/std/enum_named_fields.zyl` and
`bootstrap/{mir,llvm}-corpus/enum_named_literals.zyl`.

`zcsv`, `zmandel`, and `zmd` cover file-backed aggregation, numeric compute,
and text rendering. Writing `zcsv` exposed a runtime/codegen inconsistency in
`eprint`: native `eprint(int)` appended an extra newline, and native
`eprint` of unsigned integers, floats, booleans, and chars wrote to stdout
instead of stderr. The runtime now provides the full `zyl_eprint_*` family
with `print`-identical, newline-free formatting, and
`cli::eprint_formats_like_print_on_stderr_without_a_newline` checks interp,
native, and JIT agreement.
