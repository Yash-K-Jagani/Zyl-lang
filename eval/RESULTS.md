# Evaluation results

Recorded 2026-12-26 on Windows x86-64 (PowerShell 7, Rust stable GNU toolchain,
clang from the host PATH); comparison suite refreshed 2026-12-27. Commands are
in [`README.md`](README.md).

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
| `zcalc` | 163/93/125 | 3028.4/1465.8 | 1155072/5066468 | 20.2/72.9/19.6 |
| `zcsv` | 160/81/74 | 2735.8/2077.9 | 1153024/5112046 | 19.8/71.6/19.7 |
| `zlisp` | 839/428/605 | 5672.2/2383.4 | 1254400/5102741 | 160.2/149.5/34.0 |
| `zlog` | 129/54/59 | 2908.2/1778.3 | 1152512/5099514 | 19.7/80.4/19.4 |
| `zmandel` | 70/61/61 | 2734.1/1099.9 | 1148928/5064869 | 22.6/104.3/19.3 |
| `zmd` | 243/142/212 | 2930.0/1709.6 | 1157120/5082675 | 20.0/77.1/20.0 |
| `ztree` | 96/54/66 | 2677.9/1378.3 | 1149952/5083166 | 23.3/69.0/21.7 |
| `zword` | 125/56/66 | 2842.5/1652.6 | 1150976/5091838 | 19.8/72.6/17.6 |

Run time is the average of 10 process invocations with the fixture arguments,
so it includes process startup (which is why Python's interpreter startup is
visible); build time is one release build on the recorded host. Artifact bytes
are the stripped Zyl executable and the Rust executable; Python has no build
artifact. These are developer-visible observations on one host, not a
statistical benchmark.

`zlisp` (`examples/zlisp/`) is the largest comparison program and the first
where Zyl is slower than Python on wall-clock run time (160.2 ms vs 149.5 ms;
Rust 34.0 ms) on this host. Writing it exposed a compiler bug: named-field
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

`zword` and `ztree` add map-backed word counting and recursive directory
traversal. Writing `zword` exposed three `Map` correctness bugs: native
`Map<string, T>` and `Map<&str, T>` keys compared raw header bytes instead of
contents; interpreter map operations returned unit after a `&mut` borrow
wrapped the map local in a reference; and `Map` method lowering skipped the
string-to-`&str` coercion used by ordinary calls, producing wrong keys or an
access violation for `Map<&str, _>`. Native codegen now compares key lengths
and bytes, interpreter map operations follow reference cells, and `Map`
lowering uses the shared argument coercion. `tests/std/map.zyl` and
`cli::map_string_keys_and_mutable_borrows_agree_across_engines` cover the
cases across engines.

## Stable linearithmic `Vec` sort

Date: 2026-12-27. Host: Windows x86-64. Workload: a deterministic
20,000-element `Vec<int>` built from an LCG fixture, copied twice, with one
copy sorted by `Vec::sort` and the other by
`Vec::sort_by(|a: int, b: int| ...)`; a checksum over both sorted vectors
forces every element to be read. Both builds printed the same checksum
(`218578404`). Times are the median of five release-binary runs after one
checksum run (no separate warmup).

| Metric | Before (insertion sort) | After (stable merge sort) | Change |
|---|---:|---:|---:|
| Median run ms | 2259.9471 | 37.7073 | 59.9× faster |

The full std fixture suite, the three-engine `sort_stability` test, and the
comparison-suite programs kept byte-identical stdout and matching exit codes.

## Insertion-ordered SwissTable Map

Date: 2026-12-27. Host: Windows x86-64. Workloads: two deterministic map
programs that build a map, overwrite all entries, probe both present and
missing keys, remove a third of the entries, reinsert them, and finish with
another probe and miss sweep. The int workload uses 3,000 `Map<int, int>`
entries; the string workload uses 1,200 runtime-built `Map<string, int>`
keys. Times are the median of five release-binary runs after one warm-up.
Both builds printed the same checksums as before the change (int-key
`866132994`; string-key `666958833`).

| Workload | Before ms | After ms | Change |
|---|---:|---:|---:|
| `Map<int, int>` | 136.9254 | 52.6820 | 2.6× faster |
| `Map<string, int>` | 93.8630 | 28.1477 | 3.3× faster |

The full std fixture suite, the three-engine `map_swiss`, `map`,
`determinism`, and `vec_drop` fixtures, and the comparison-suite programs
(including `zword`) kept byte-identical stdout and matching exit codes.
