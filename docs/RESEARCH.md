# Zyl 1.0: an evidence-backed research note

This note records what we measured about Zyl 1.0, what the measurements
support, and what they do not. All numbers are from the evaluation bundle in
[`eval/`](../eval/README.md); rerun the commands below to reproduce them. The
machine-readable snapshot is [`eval/baseline.json`](../eval/baseline.json).

## Research question

Zyl's 1.0 claim is narrow enough to test: a statically typed, native language
with no `null`, no exceptions, ownership/borrowing, useful diagnostics, and a
standard library can be used to write and ship real programs, without asking
the user to assemble a compiler toolchain. The evaluation therefore asks:

1. Does the compiler uphold its documented static and diagnostic contracts?
2. Do real, non-trivial command-line programs build and behave correctly on
   all execution engines?
3. Are programs written in Zyl competitive with idiomatic Python and Rust on
   the same deterministic task, in build time, artifact size, and run time?
4. Can a fresh user install a release archive and go from `zyl new` to a
   running native binary on a restricted `PATH`?

This is engineering evidence for a 1.0 artifact, not a controlled human study
or a general-purpose language benchmark.

## System and method

- **Version:** Zyl 1.0.0, recorded 2026-12-26; comparison suite refreshed
  2026-12-27.
- **Host:** Windows x86-64, PowerShell 7, Rust stable GNU toolchain, Python
  3.12, `clang` from the host `PATH` for the bootstrap gates.
- **Correctness:** the repository's gate suites, run through the driver test
  binaries and `scripts/eval.ps1`.
- **Real programs:** [`examples/zjson`](../examples/zjson) (multi-file project)
  and the [`examples/compare/`](../examples/compare) suite. Each comparison
  program has one Zyl, one Python, and one Rust implementation plus shared
  `cases.txt` and `expected.txt` fixtures. The harness checks byte-identical
  stdout, exit codes, and matching error messages. Zyl is built with
  `zyl build --release`; Python runs under the interpreter; Rust is built with
  `rustc --edition=2024 -C opt-level=3`.
- **Timing:** run time is the mean of 10 process invocations after one warm-up
  (including process startup); build time is one release build; artifact size
  is the stripped Zyl executable versus the Rust executable.
- **Release validation:** a rebuilt `zyl-1.0.0-x86_64-pc-windows-gnu.zip` was
  installed into a fresh prefix and exercised with `PATH` restricted to the
  installed `bin`, `System32`, and `Windows`; `RUSTUP_HOME` and `CARGO_HOME`
  pointed at nonexistent directories, all `ZYL_*` overrides were unset, and no
  `clang` was available on that `PATH`.

## Correctness evidence

| Gate | Result | Evidence |
|---|---|---|
| Diagnostic corpus | 33/33 byte-exact | `corpus` tests, ~38.6 ms |
| Malformed-input safety | pass | every prefix of every corpus input returns a result |
| Ownership/book conformance | 9/9 pass | 104 documented codes, 4 reserved |
| `zjson` real program | pass | every command, error exit, and native build |
| Borrowed string lowering | pass | interpreter, native, and JIT agree |
| Bootstrap MIR parity | pass | 30 corpus files, ~115 s |
| Bootstrap LLVM-IR parity | pass | 22 corpus files, six clang configurations, ~376 s |
| Bootstrap stage-2 fixpoint | pass | B2/B3 self-hosted MIR and corpus agree, ~423 s |
| Comparison suite | 8/8 programs pass all implementations | `examples` test |

The self-hosting gates matter because they test a second implementation of
the compiler, not only the Rust stage-0 compiler: the bootstrap compiler has
to reproduce stage-0 MIR, emit LLVM IR that clang accepts under six
configurations, and reach a stage-2 fixpoint.

## Clean-machine install evidence

The rebuilt archive is 98,483,518 bytes and bundles `LLVM-C.dll`,
`rust-lld.exe` plus its MinGW runtime DLLs, `libzyl_runtime.a`, and
`lib/zyl-crt/`. With the restricted `PATH` above:

| Step | Result |
|---|---|
| `zyl doctor` | exit 0; bundled `rust-lld`, runtime, and in-process LLVM reported |
| `zyl new hello` | exit 0; creates `zyl.toml` and `src/main.zyl` |
| `zyl check src/main.zyl` | exit 0; 0 errors, 0 warnings |
| `zyl fmt --check src/main.zyl` | exit 0 |
| `zyl run --engine=native` | `hello, zyl`, exit 0 |
| `zyl run --engine=jit` | `hello, zyl`, exit 0 |
| `zyl run --engine=interp` | `hello, zyl`, exit 0 without waiting on stdin |
| `zyl build --offline` | built `main.exe`; prints `hello, zyl` |
| `zyl build --release --offline -o hello-release.exe` | stripped binary runs and prints `hello, zyl` |
| Piped stdin to interp `std::io::read_line` | `piped-input`, exit 0 |

The local validation archive was rebuilt without `ZYL_RELEASE_KEY` because no
signing seed was available. Signature verification was therefore not re-run
for this validation; the installer's `ZYL_TRUSTED_KEY` path is unchanged.

## Language comparison results

Command: `cargo test -p zyl-driver --test examples -- --nocapture` (or
`./scripts/eval.ps1 --compare`). Machine-readable values are in
[`eval/compare-results.json`](../eval/compare-results.json).

| Program | Source lines (Zyl/Py/Rust) | Build ms (Zyl/Rust) | Artifact bytes (Zyl/Rust) | Run ms (Zyl/Py/Rust) |
|---|---|---|---|---|
| `zcalc` | 163/93/125 | 3028.4/1465.8 | 1155072/5066468 | 20.2/72.9/19.6 |
| `zcsv` | 160/81/74 | 2735.8/2077.9 | 1153024/5112046 | 19.8/71.6/19.7 |
| `zlisp` | 839/428/605 | 5672.2/2383.4 | 1254400/5102741 | 160.2/149.5/34.0 |
| `zlog` | 129/54/59 | 2908.2/1778.3 | 1152512/5099514 | 19.7/80.4/19.4 |
| `zmandel` | 70/61/61 | 2734.1/1099.9 | 1148928/5064869 | 22.6/104.3/19.3 |
| `zmd` | 243/142/212 | 2930.0/1709.6 | 1157120/5082675 | 20.0/77.1/20.0 |
| `ztree` | 96/54/66 | 2677.9/1378.3 | 1149952/5083166 | 23.3/69.0/21.7 |
| `zword` | 125/56/66 | 2842.5/1652.6 | 1150976/5091838 | 19.8/72.6/17.6 |

What the programs cover:

- `zcalc` — recursive-descent integer expression evaluator; structs, methods,
  `Result`, char/string parsing, recursion, error exits.
- `zlog` — access-log summarizer; file I/O, splitting/trimming/parsing, `Vec`,
  closures, custom sorting.
- `zcsv` — sales CSV aggregator; header/row validation, integer parsing,
  grouped aggregation, explicit byte ordering, malformed-row line numbers.
- `zmandel` — fixed-point ASCII Mandelbrot renderer; integer arithmetic,
  truncating division, `char` iteration, argument validation.
- `zmd` — Markdown-to-HTML renderer for headings, lists, paragraphs, inline
  markup, links, and HTML escaping.
- `zlisp` — Lisp interpreter with lexer/parser, quoted data, closures,
  environments, named-field enum values, and builtins.
- `zword` — word-frequency report; file I/O, `Map<string, int>` insertion and
  replacement, mutable map borrows, ASCII lowercasing, and deterministic
  sorting with explicit tie-breaking.
- `ztree` — recursive directory inventory; `std::fs` traversal, sorted
  listings, mutable struct accumulation, and file-byte totals.

### Interpretation

- **Run time:** for the seven smaller programs, the native Zyl binary and the
  optimized Rust binary are effectively tied on process wall-clock time
  (roughly 20–23 ms for Zyl and 18–22 ms for Rust), while Python pays about
  69–104 ms of interpreter startup. The runtime workload in these fixtures is
  too small to distinguish code-generation throughput; these rows measure CLI
  responsiveness.
- **`zlisp` is the honest exception:** the Lisp interpreter is compute-heavy
  enough that Zyl is slower than Python on this host (160.2 ms vs 149.5 ms;
  Rust 34.0 ms). This is consistent with the interpreter's use of owned
  `Vec`/`string` operations and dynamic environments; it is a concrete target
  for optimization, not a result to hide.
- **Artifact size:** stripped Zyl executables are about 1.15–1.25 MB versus
  about 5.1 MB for statically linked Rust executables on this toolchain.
- **Build time:** Zyl release builds take about 2.7–3.0 s for the small
  programs (5.7 s for `zlisp`) versus 1.1–2.4 s for `rustc`. Zyl's build path
  is slower here; the release gate does not claim faster compilation.
- **Source lines:** Python is the most concise implementation on most tasks,
  Rust is usually between Python and Zyl, and Zyl is often longest
  (`zcsv` 160 vs 81/74; `zmd` 243 vs 142/212; `ztree` 96 vs 54/66).
  Explicit types, ownership conversions, and standard-library call shapes
  account for much of the gap. We report this rather than claiming a concision
  advantage.

## Findings that changed the implementation

The comparison programs were not just documentation; writing them exposed and
fixed real defects, each now covered by a regression test:

1. **Named-field enum variant literals** were parsed and type-checked but
   lowered as unit values. Stage-0 sema/MIR and the self-hosted compiler now
   construct real variant payloads; covered by
   `tests/std/enum_named_fields.zyl` and
   `bootstrap/{mir,llvm}-corpus/enum_named_literals.zyl`.
2. **Interpreter stdin pre-read hung print-only programs** under `zyl run
   --engine=interp` when stdin stayed open. MIR now records whether the
   reachable program reads stdin, and the driver only pre-reads in that case;
   covered by the CLI suite and the clean-machine smoke test.
3. **`eprint` disagreed between native and interpreter.** Native
   `eprint(int)` appended an extra newline, and native `eprint` of unsigned
   integers, floats, booleans, and chars went to stdout. The runtime now has a
   full newline-free `zyl_eprint_*` family on stderr, with interp/native/JIT
   agreement checked by
   `cli::eprint_formats_like_print_on_stderr_without_a_newline`.
4. **Release archives depended on host toolchains.** Archives now bundle the
   linker, its runtime DLLs, the Zyl runtime archive, and the CRT/import
   libraries, and bare `zyl run`/`zyl build` default to `src/main.zyl` in a
   project. The clean-machine table above is the regression evidence.
5. **Native `Map` string keys compared raw headers instead of contents.**
   `Map<string, T>` and `Map<&str, T>` compared the inline pointer/length (plus
   capacity) bytes, so equal strings built from different buffers missed and
   replaced entries were duplicated. Native codegen now compares length first
   and then key bytes, including empty keys; covered by
   `tests/std/map.zyl` and the CLI Map regression.
6. **Interpreter map operations failed after a mutable borrow.** A map local
   borrowed as `&mut` stayed wrapped in a reference cell, but interpreter
   `MapGet`/`MapInsert`/`MapRemove` only matched an unwrapped array and
   returned unit. Map operations now follow the reference cell; covered by
   `tests/std/map.zyl` and
   `cli::map_string_keys_and_mutable_borrows_agree_across_engines`.
7. **`Map` method arguments skipped string-to-`&str` coercion.** Passing a
   `string` variable to a `Map<&str, T>` method lowered it as a `string` value
   into a pointer-shaped `&str` slot, causing wrong keys on native builds and
   an access violation. The special Map lowering paths now use the same
   argument coercion as ordinary calls; covered by the same std and CLI Map
   regressions.

## Reproducing

From the repository root:

```console
$ cargo test -p zyl-driver --test examples -- --nocapture
$ ./scripts/eval.ps1 --compare
$ ./scripts/eval.ps1 --full
$ cargo test -p zyl-driver --test cli eprint_formats_like_print_on_stderr_without_a_newline
$ cargo test -p zyl-driver --test cli map_string_keys_and_mutable_borrows_agree_across_engines
$ cargo test -p zyl-driver --test std std_agrees_across_engines
```

To refresh the machine-readable comparison metrics:

```console
$ ZYL_COMPARE_RESULTS=eval/compare-results.json cargo test -p zyl-driver --test examples -- --nocapture
```

On Windows PowerShell, set `$env:ZYL_COMPARE_RESULTS` for the duration of the
command and remove it afterward. The clean-machine validation is a manual
install-and-smoke procedure because it deliberately changes `PATH`; its exact
steps are recorded in [`eval/RESULTS.md`](../eval/RESULTS.md).

## Threats to validity and limits

- **Single host, single run.** Build and run numbers are observations on one
  Windows x86-64 machine, not repeated trials across hosts. Build times are
  one sample each and are sensitive to warm caches and filesystem state.
- **Tiny CLI workloads.** The shorter comparison programs are dominated by
  process startup. They show end-user latency, not sustained compute
  throughput. The historical twelve-program runtime benchmark is the source
  for throughput claims: geomean 1.011× Rust (within the 1.05× budget) and
  1.2007× C (over the 1.15× budget, recorded as an exception at commit
  `14e2f29`). Rerun `scripts/bench.ps1 --check` on the current host before
  treating those absolute numbers as current.
- **Author-written fixtures.** The comparison programs and expected outputs
  are maintained in this repository. They test cross-implementation
  agreement and realistic CLI behavior, but are not independent user studies
  or third-party conformance suites.
- **Interpreter scope.** The interpreter intentionally refuses extern-heavy
  `std::io`/`std::process` modules, so file- and process-backed examples are
  validated on the native and JIT engines. Cross-engine agreement is tested
  separately on programs that stay within the interpreter's surface.
- **Known language limit.** Generic user-enum pattern bindings remain a
  pre-existing compiler limitation; regression fixtures avoid that form.
- **Signing.** The rebuilt clean-machine archive was unsigned because no
  release key was available locally; do not read the table above as signature
  verification evidence.
- **Not a productivity claim.** Source-line counts are reported as measured,
  but they are not a controlled measure of developer productivity or
  learning curve.

## Conclusion

The evidence supports the narrow 1.0 claim: a fresh install can build and run
native, JIT, and interpreter programs without a host Rust/LLVM/clang toolchain;
the compiler passes its diagnostic, safety, and self-hosting gates; and eight
deterministic Zyl programs agree with Python and Rust implementations while
matching Rust on CLI startup for small workloads. The evidence also bounds
that claim: Zyl is not more concise than Python in these programs, its release
builds are slower than `rustc`, it loses to Python on the compute-heavy
`zlisp` workload, and the throughput benchmark's C budget remains an explicit
exception. Writing the programs surfaced and fixed seven real defects, which
is the main qualitative result: the artifact is being tested as a tool, not
only as a type checker.
