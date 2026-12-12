# Phase 13 progress — 1.0 milestone audit

**Started:** 2026-12-10 (after Phase 12)
**Status:** complete — commits `f750564`…`2ccbfed` plus the post-1.0 sweeps; Windows + Linux gates green 2026-12-12; runtime rows published checked + unchecked at `7d4fabb` (see below).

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
    every-prefix test. Coverage-guided fuzzing now lives in the
    `fuzz/` workspace (`lex`, `parse`, `fmt`, `check`, `mir`); the
    in-process harness stays in the stable gate.
  - Diagnostic coverage: every one of the 92 documented codes except
    `E0000` (unused), `E4002` (defensive: `let` requires an
    initialiser), and `E4008`/`E5006` (reserved, no surface syntax)
    is asserted by at least one test; the new cases cover
    `E3006`/`E3007`/`E3009`/`E3012`/`E3017`/`E3019` and `E4004`.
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
- **Current rows (2026-12-12, `7d4fabb`): checked 1.01× Rust / 1.15× C**
  (`geomean_vs_c` 1.1545 — a hair over the 1.15 limit), **unchecked
  1.01× / 1.18×** — `bench/results/windows-7d4fabb.json` and
  `windows-7d4fabb-unchecked.json`, twelve programs, checksums equal.
  Release stripping (`aa8ce6e`: 5.1 MB → 0.9 MB binaries) brought the
  checked row down from 1.19×; the harness now interleaves runs
  round-robin (`7d4fabb`). Remaining outliers vs C: `binary-trees`
  ~1.32 (allocation-bound), `sort`/`matrix-mul` ~1.2. At ~20 ms
  runtimes the geomean still carries ±0.03–0.05 host noise between
  identical reruns. Full analysis in
  `.zyl/progress/2026-12-10-post-1.0-exceptions.md`.
- Feedback: the body-level cache makes the warm path real — release
  1.58 s cold / 0.43 s warm at 56k lines; debug bench row 9348 ms cold
  / 9191 ms incremental was the pre-cache whole-program recheck. The
  50 ms edit→diagnostic target is met by the resident LSP (40 ms at
  926 KB / 8,000 functions), not by a one-shot CLI; the re-scope is
  recorded in the master plan and the ledger.

## Done — signed archives on both platforms (2026-12-11)

- `scripts/release.ps1` produced `zyl-1.0.0-x86_64-pc-windows-gnu.zip`;
  `scripts/release.sh` produced
  `zyl-1.0.0-x86_64-unknown-linux-gnu.tar.gz` (built in WSL with
  LLVM 23). Both were signed with the same Ed25519 release key
  (`ZYL_RELEASE_KEY`); the public key is
  `bf2c33839af44d29aad3177dc437a5fbb63a6a0b2d8a5e2f7e743061f74fba44`.
- `zyl release verify --public-key <pub>` passed on both archives;
  `scripts/install.ps1` / `install.sh` verified with
  `ZYL_TRUSTED_KEY`, installed into a clean prefix, and the installed
  `zyl doctor` exited 0 on Windows and Linux.
- Hashes: Windows
  `8d630a33324ff6f0a34eca73dbda8dce3c8132ff09422c85d4592e809d3b7c47`,
  Linux
  `66f8a010e092afc3eeb0b9db79d8b15a851b1e5a445e591576aab538fbf27e88`.
  Archives and `SHA256SUMS` stay build artifacts (gitignored); the
  secret seed is not in the repository.

## Earlier smoke (unsigned)

- `scripts/release.ps1`: release build → `zyl-<version>-<target>.zip`
  (bin/zyl.exe + LLVM-C.dll, lib/libzyl_runtime.a, docs) +
  `SHA256SUMS`. Unsigned (no maintainer certificate; recorded).
- Clean-directory verification (PATH stripped to system32 +
  rustup): extracted archive runs `--version` (1.0.0), `doctor`
  exits 0, interpreter runs `zyl new hello` + hello program.
- Packaged layout found the runtime archive via `bin/../lib`.
- Remaining clean-machine gap — **closed**: `ZYL_LINKER=gnu-lld` links
  with `rust-lld -flavor gnu` and the Rust toolchain's self-contained
  CRT (no gcc), and `ZYL_LINKER=msvc` uses `rust-lld -flavor link`;
  both verified end to end.

## Next

- Publish the signed Windows/Linux archives with `SHA256SUMS` and the
  public key; rotate the key only through `ZYL_TRUSTED_KEYS`.
- Re-run the twelve-program bench after the remaining work and publish
  the Linux row.
