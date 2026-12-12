# Phase 1 progress

**Started:** 2026-12-09
**Status:** complete. Gate green on Windows and Linux.
**Commits:** `cf40ae1` (implementation), `5138142` (gate run 48290902740).
**Measurement:** 100 diagnostic cases in 18.4 ms (in-process, Windows debug);
34.2 ms on a cold incremental rebuild. Linux run in WSL: workspace tests green,
`doctor` reports LLVM 23.1.8 linked in process.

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

## Open — closed by later phases (status 2026-12-12)

- Full uninstall-proof LLVM bundling was a Phase 13 installer job —
  **closed**: the driver links in-process with `rust-lld` and no system
  LLVM (`zyl doctor` verifies; gates green on Windows + Linux).
- `zyl check` rejecting every non-empty file: **closed in Phase 2/3** —
  it runs the full front end.

## Next

Phase 2: lexer, lossless tree, parser, recovery, formatter. The lexer is the
first slice and has landed.
