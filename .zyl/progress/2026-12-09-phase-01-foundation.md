# Phase 1 progress

**Started:** 2026-12-09
**Status:** implementation complete; gate pending the first CI run on Windows and Linux.
**Measurement:** 100 diagnostic cases in 18.4 ms (in-process, Windows debug).

## Done

- Workspace with all twenty crates from design §13; `cargo build --workspace` green.
- Toolchain pinned to stable; no nightly features.
- `zyl-codegen` links LLVM-C in process. The build script finds the library
  through `ZYL_LLVM_DIR`, `ZYL_LLVM_CONFIG`, `LLVM_SYS_23_PREFIX`, or a standard
  install, and stages `LLVM-C.dll` beside the build artifacts.
- `llvm::probe()` calls `LLVMGetVersion`, creates a target machine and returns
  its data layout. The smoke test asserts the major matches `LLVM_VERSION`.
- `zyl-common`: `Span`, `SourceMap`, `Diagnostic`, human renderer, stable JSON.
- Exact-text and exact-JSON tests for rendering, including an empty file/EOF.
- `zyl` driver: `doctor`, `check`, hand-rolled CLI, exit-code table, `--json`.
- `doctor` reports rustc, target, LLVM version/triple/layout, `rust-lld`, and
  optional `clang`; it exits 3 if LLVM is not actually usable.
- `check` reports `E0001` for an empty file and for the first token, with spans.
- 100-case corpus, compared byte for byte, run in process.
- `never_panics` feeds every prefix of every corpus input through the checker.
- Invalid UTF-8 is a clean CLI diagnostic, not a panic.
- `scripts/gate.ps1`, `scripts/gate.sh`, CI matrix on Windows and Linux.
- Four extra CI jobs: failing-`clang` shim with a marker, working `clang`,
  no LLVM tools on `PATH`, and a dependency-symbol check.
- `zyl-bench` checks in the twelve programs with Zyl, Rust and C stubs; a test
  keeps the list and the directories in sync.

## Decisions recorded

- **No `llvm-sys`.** Windows LLVM distributions ship no `llvm-config`, which
  `llvm-sys` requires. The C API is bound in-tree instead.
- **Major-only pin.** `LLVM_VERSION` is `23`; the build accepts any 23.x and
  the test asserts the reported major. The local DLL reports 23.1.6 while the
  package is labelled 23.1.7, which is exactly why patch-level pinning is wrong.
- **Hand-rolled CLI.** No derive macro, no argument-parsing dependency.
- **Corpus scope.** Phase 1 cases exercise the diagnostic spine. The
  lexer/parser split replaces them in Phase 2.

## Open

- First CI run on both operating systems. The Windows job uses the runner's
  LLVM install and fails loudly if its major is not 23; the Linux job installs
  `llvm-23-dev` from apt.llvm.org.
- Full uninstall-proof LLVM bundling is a Phase 13 installer job. Phase 1 proves
  in-process linking and that no LLVM executable is needed at runtime.
- `zyl check` still rejects every non-empty file; the lexer and parser are
  Phase 2.

## Next

Phase 2 Task 1: the lexer, with the 30 lexer cases replacing the placeholder
spine cases. Do not start Phase 2 until the Phase 1 gate's CI run is green and
its commit hash is recorded.
