# Phase 1 — Foundation and Feedback

**Goal:** A workspace that builds, a diagnostic spine that every later phase renders through, a driver that answers, and a test loop fast enough to stop thinking about.

**Outcome:** `zyl doctor` reports a usable toolchain. `zyl check` reads a stub program and prints a real diagnostic with a stable code. A 100-case diagnostic corpus runs in under two seconds. Malformed input never panics the compiler. CI gates Windows and Linux.

**Time:** ~4 weeks.
**Depends on:** nothing.
**Spec:** [`../DESIGN.md`](../DESIGN.md) §2, §3, §12, §13.

## Why this phase

Every later phase is developed on this loop. If the diagnostic model is wrong here, twelve phases of messages inherit the mistake. If the harness is slow, every phase pays for it. If the compiler can panic on bad input, the LSP and every agent built on it are unreliable from day one.

The phase deliberately ships almost no language. It ships the *spine*.

## Starting point

| Fact | Value |
|---|---|
| Repository | README and design only |
| Compiler | none |
| Diagnostics | none |
| Tests | none |
| CI | none |

## Deliverables

### Task 1: Workspace skeleton

**Files:**
- Create: `Cargo.toml` (workspace), `rust-toolchain.toml`, `LLVM_VERSION`
- Create: `crates/zyl-common/Cargo.toml`, `crates/zyl-lexer/Cargo.toml`, `crates/zyl-parser/Cargo.toml`, `crates/zyl-codegen/Cargo.toml`, `crates/zyl-driver/Cargo.toml`
- Create: `.github/workflows/ci.yml`
- Create: `scripts/gate.ps1`, `scripts/gate.sh`

**Interfaces:**
- `zyl_common::{Span, SourceMap, FileId}`
- `zyl_codegen::llvm_version() -> &'static str`
- Binary `zyl` from `zyl-driver`

- [x] **Step 1:** Create the workspace with the crates the design lists (§13). Empty `lib.rs` per crate. `cargo build --workspace` succeeds.
- [x] **Step 2:** Pin the toolchain in `rust-toolchain.toml`. No nightly features.
- [x] **Step 3:** Bind the LLVM-C API in `zyl-codegen` at the major version in `LLVM_VERSION`, with a build script that finds the development library (`ZYL_LLVM_DIR`, `ZYL_LLVM_CONFIG`, the legacy `LLVM_SYS_<n>_PREFIX`, or a standard install) and stages `LLVM-C.dll` beside the build artifacts. `zyl_codegen::llvm::probe()` calls `LLVMGetVersion`, creates a target machine, and returns the data layout. A smoke test asserts the major version matches `LLVM_VERSION`, the target triple is non-empty, and the data layout is real. This is the earliest proof that in-process LLVM works; Phase 4 depends on it. A thin in-tree binding replaces `llvm-sys` because Windows LLVM distributions ship no `llvm-config`.
- [x] **Step 4:** Add a `zyl-bench` crate with the twelve programs from the master plan as empty stubs, and a `bench/` directory with Rust and C twins. The harness runs later; the corpus exists now so the budget is visible from day one.
- [x] **Step 5:** Add `scripts/gate.ps1` and `scripts/gate.sh` running `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test --workspace`.
- [x] **Step 6:** CI runs the gate on `windows-latest` and `ubuntu-latest`. It installs the pinned LLVM development libraries (the compiler build needs them) and exports `ZYL_LLVM_DIR` (Windows) or `ZYL_LLVM_CONFIG` (Linux). Read the major from `LLVM_VERSION` in CI; never floating.
- [x] **Step 7:** CI has four extra jobs: one installs a failing `clang` shim that leaves a marker and asserts the default build and tests never touch it; one runs with a working `clang` present, proving the optional path is not broken; one runs the built `zyl` with every LLVM tool removed from `PATH` (the shared library is staged beside the binary); one asserts the LLVM symbol is present in the binary's dependency list. Full uninstall-proof bundling is a Phase 13 installer job.
- [x] **Step 8:** Commit.

### Task 2: Diagnostic model and renderer

**Files:**
- Create: `crates/zyl-common/src/span.rs`, `source_map.rs`, `diagnostic.rs`, `render.rs`
- Test: `crates/zyl-common/tests/diagnostic_render.rs`

**Interfaces:**
```rust
pub struct Diagnostic {
    pub code: Code,            // stable, e.g. E0100
    pub severity: Severity,    // Error | Warning | Note
    pub message: String,
    pub primary: Label,        // span + label text
    pub secondary: Vec<Label>,
    pub help: Option<String>,
    pub fix: Option<Fix>,      // structured edit, not prose
}

pub struct Fix { pub edits: Vec<Edit> }   // insert | delete | replace, byte spans
```

- [x] **Step 1:** Write the failing test: render a diagnostic with a primary span, one secondary label, a help line and a fix; assert the exact text, including the caret line and column numbers (1-based columns, byte spans internally).
- [x] **Step 2:** Implement the model and the human renderer. Unicode width is handled without external crates beyond `unicode-width`.
- [x] **Step 3:** Render the machine model to a stable JSON value with the same fields. Add `--json` at the model level; the CLI wiring comes in Task 3.
- [x] **Step 4:** Assert that rendering is byte-identical across runs, and that column numbers are computed from `SourceMap`, never from ad-hoc arithmetic.
- [x] **Step 5:** Commit.

### Task 3: Driver skeleton

**Files:**
- Create: `crates/zyl-driver/src/main.rs`, `cli.rs`, `commands/{doctor,check,fmt,run,build}.rs`
- Test: `crates/zyl-driver/tests/cli.rs`

**Interfaces:**
- `zyl doctor` → toolchain report, exit 0 when linkable.
- `zyl check <path>` → parse only in this phase, exit 1 on diagnostics.
- Every command supports `--json`.

- [x] **Step 1:** Failing test: `zyl doctor` prints a report naming the rustc version, the target triple, the linker path (`rust-lld`), the LLVM version and how it is delivered (linked in process, with the target machine and data layout), and whether `clang` is available (optional either way). Exit 0 when the linker and LLVM are both usable.
- [x] **Step 2:** Implement argument parsing without a derive-macro dependency (hand-rolled or `clap`; choose one and record it).
- [x] **Step 3:** `zyl check` reads a file, returns `E0001: unexpected end of file` for an empty file, and exits 1. Wire `--json`.
- [x] **Step 4:** Define exit codes once: `0` success, `1` diagnostics, `2` usage, `3` internal error. Every command uses the same table.
- [x] **Step 5:** Commit.

### Task 4: Corpus harness and never-panics

**Files:**
- Create: `crates/zyl-driver/tests/corpus/diagnostics/*.txt` (100 cases)
- Create: `crates/zyl-driver/tests/corpus/never_panics.rs`
- Create: `crates/zyl-driver/tests/harness.rs`

**Interfaces:**
- A case is `input.zyl` plus `expected.txt`, compared exactly.
- `never_panics` feeds every prefix of every corpus file to the parser and asserts a `Result`, never a panic.

- [x] **Step 1:** Write the harness. It runs all 100 cases and reports failures with the diff.
- [x] **Step 2:** Seed 100 cases that the Phase 1 checker can actually produce: whitespace and EOF, first-character tokens across ASCII and Unicode, multi-line spans, CRLF, NUL-free control characters, delimiters and negatives. The 30-lexer/30-parser split replaces them in Phase 2, when those components exist; the count, byte comparison and two-second gate are met now. Bad UTF-8 is covered separately at the CLI boundary, where it is rejected before lexing.
- [x] **Step 3:** Add the truncated-input fuzz loop. It must finish the corpus in < 2 s.
- [x] **Step 4:** Record the measurement in the phase file: `100 cases in 18.4 ms` (Windows, debug build, in-process).
- [x] **Step 5:** Commit.

## Gate

```console
$ cargo test --workspace
... 100 diagnostic cases ... ok
$ ./scripts/gate.ps1
$ zyl doctor
zyl 0.1.0
rustc   <version>
target  x86_64-pc-windows-gnu
llvm    23.1.6 (linked, in-process)
        target machine: x86_64-pc-windows-msvc
        data layout:    e-m:w-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128
linker  rust-lld <path>
clang   optional (present: <path> | absent)
$ zyl check empty.zyl
error[E0001]: unexpected end of file
  --> empty.zyl:1:1
  |
1 |
  | ^
  |
  = help: expected an item, found the end of the file
$ echo $?
1
```

The gate passes when the corpus is under two seconds, every case matches byte-for-byte, `never_panics` is green, LLVM's reported major matches `LLVM_VERSION`, and the no-`clang`, with-`clang`, no-LLVM-tools and symbol jobs pass (the first three on Linux, the symbol job on Linux).

## Demo

```console
$ zyl check broken.zyl --json
{"code":"E0001","severity":"error","message":"unexpected token `}`","primary":{"span":{"file":"broken.zyl","start":0,"end":1},"message":"this build has no parser yet"},"secondary":[],"help":"the parser arrives in Phase 2; until then only an empty file is accepted","fix":null}
$ echo $?
1
```

## Risks

- **Over-building the diagnostic renderer.** Ship a correct plain renderer; colour, width and clickable output come in Phase 10.
- **A harness that shells out per case.** Run in-process; process-per-case will miss the two-second gate.
- **Choosing a CLI framework that conflicts with the no-dependency rule.** A hand-rolled parser is acceptable and avoids a moving dependency.

## Status

**Complete.** Implementation landed at `cf40ae1`; the gate ran green in CI at `5138142` (run 48290902740, Windows and Linux, all six jobs). The corpus was measured in process at 18.4 ms on Windows and 34.2 ms after a cold rebuild; both are far under the two-second gate. The diagnostic contract is documented in [`../../DIAGNOSTICS.md`](../../DIAGNOSTICS.md).

## Exceptions and notes

- **2026-12-09 — LLVM binding.** The Windows LLVM distribution ships no `llvm-config`, so `llvm-sys` cannot build against it. `zyl-codegen` binds the C API in-tree, discovers the library through `ZYL_LLVM_DIR` / `ZYL_LLVM_CONFIG` / `LLVM_SYS_<n>_PREFIX`, stages `LLVM-C.dll` beside the artifacts, and probes `LLVMGetVersion`, the target machine and the data layout. `LLVM_VERSION` pins the major (23); any 23.x minor is accepted.
- **2026-12-09 — Corpus categories.** The 100 cases are whitespace/EOF, first-token, Unicode, multi-line, CRLF and negative shapes, because Phase 1 has no lexer. The 30-lexer/30-parser split is a Phase 2 replacement; the count, byte comparison and two-second gate are real now. Bad UTF-8 is tested at the CLI boundary.
- **2026-12-09 — CLI.** Hand-rolled argument parsing, no derive macro. Exit codes live in one table (`zyl-driver/src/exit.rs`).
- **2026-12-09 — Measurement.** `100 diagnostic cases in 18.4 ms`, in-process, Windows debug build. Re-run on Linux at the gate.
