# Phase 13 progress — 1.0 milestone audit

**Started:** 2026-12-10 (after Phase 12)

## Done — conformance and never-panics hardening

- `crates/zyl-driver/tests/conformance.rs`:
  - R8 (user types move by default → E4001), R9 (checked overflow
    faults in the interpreter; `unchecked {}` wraps to
    `-9223372036854775808`), R10 (string indexing → E2021),
    R12 (mutable globals do not exist), R14 (non-ASCII identifier
    → E0009). R1–R7, R11, R13, R15 were already pinned in the
    crate suites.
  - Deterministic mutation never-panics: 160 LCG-seeded mutations
    (replace/delete/insert) of corpus inputs through the full
    checker + diagnostic renderer, complementing the existing
    every-prefix test. Fuzzing beyond this (cargo-fuzz targets)
    is deferred; the in-process harness is time-bounded by the
    gate itself.
  - Book examples (`tests/book/{hello,collections,concurrency}`)
    run on both engines and match recorded `.out` files;
    `docs/book.md` narrates the same programs.
- Known issue found by the book examples: iterating
  `Vec::iter()` and printing the `&T` binding diverges natively
  (interp is fine). The book uses index loops; recorded here as
  a pre-1.0 fix item rather than a release blocker for the audit.

## Done — published bench row (1.0.0)

- `./scripts/bench.ps1 --check` at `3b17fa7` (Windows, this host,
  debug-built driver): **geomean 0.97× Rust, 1.11× C** over the
  twelve programs — inside the ≤1.05×/≤1.15× budget. Checksums
  equal across Zyl/Rust/C. Row recorded in
  `bench/results/windows-3b17fa7.json`.
- Feedback row in the same run: cold 9348ms / incremental 9191ms
  on the synthetic workspace (debug build, whole-program recheck;
  the incremental-index budget remains the recorded exception).

## Done — release packaging smoke

- `scripts/release.ps1`: release build → `zyl-<version>-<target>.zip`
  (bin/zyl.exe + LLVM-C.dll, lib/libzyl_runtime.a, docs) +
  `SHA256SUMS`. Unsigned (no maintainer certificate; recorded).
- Clean-directory verification (PATH stripped to system32 +
  rustup): extracted archive runs `--version` (1.0.0), `doctor`
  exits 0, interpreter runs `zyl new hello` + hello program.
- Packaged layout found the runtime archive via `bin/../lib`.
- Remaining clean-machine gap: native linking on Windows still
  requires a gcc driver (the rust-lld path targets MSVC);
  documented exception, unchanged from earlier phases.

## Next

- Re-run the twelve-program bench and publish the row.
- Version bump to 1.0.0, release packaging script smoke test,
  SHA256SUMS verification, tag.
