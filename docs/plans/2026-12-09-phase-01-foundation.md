# Phase 1 — Foundation and Feedback

**Goal:** A workspace that builds, a diagnostic spine that every later phase renders through, a driver that answers, and a test loop fast enough to stop thinking about.

**Outcome:** `zyl doctor` reports a usable toolchain. `zyl check` parses a stub program and prints a real diagnostic with a stable code. A 100-case diagnostic corpus runs in under two seconds. Malformed input never panics the compiler. CI gates Windows and Linux.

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

- [ ] **Step 1:** Create the workspace with the crates the design lists (§13). Empty `lib.rs` per crate. `cargo build --workspace` succeeds.
- [ ] **Step 2:** Pin the toolchain in `rust-toolchain.toml`. No nightly features.
- [ ] **Step 3:** Wire `llvm-sys` into `zyl-codegen` at the major version in `LLVM_VERSION`, building the full optimization pipeline and ORC. `zyl_codegen::llvm_version()` calls `LLVMGetVersion` (or the equivalent) and returns it. A smoke test asserts the version matches `LLVM_VERSION` and that the target machine reports a data layout. This is the earliest proof that in-process LLVM works; Phase 4 depends on it.
- [ ] **Step 4:** Add a `zyl-bench` crate with the twelve programs from the master plan as empty stubs, and a `bench/` directory with Rust and C twins. The harness runs later; the corpus exists now so the budget is visible from day one.
- [ ] **Step 5:** Add `scripts/gate.ps1` and `scripts/gate.sh` running `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test --workspace`.
- [ ] **Step 6:** CI runs the gate on `windows-latest` and `ubuntu-latest`. It installs the pinned LLVM development libraries (the compiler build needs them) and exports `LLVM_SYS_<n>_PREFIX`. Read `LLVM_VERSION` in CI; never floating.
- [ ] **Step 7:** CI has four extra jobs: one installs a failing `clang` shim and asserts the default build still succeeds; one runs with a working `clang` present, proving the optional path is not broken; one runs the built `zyl` with LLVM removed from `PATH` and no system LLVM installed, proving the bundled library is enough; one asserts the LLVM symbol is present in the binary's dependency list.
- [ ] **Step 8:** Commit.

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

- [ ] **Step 1:** Write the failing test: render a diagnostic with a primary span, one secondary label, a help line and a fix; assert the exact text, including the caret line and column numbers (1-based columns, byte spans internally).
- [ ] **Step 2:** Implement the model and the human renderer. Unicode width is handled without external crates beyond `unicode-width`.
- [ ] **Step 3:** Render the machine model to a stable JSON value with the same fields. Add `--json` at the model level; the CLI wiring comes in Task 3.
- [ ] **Step 4:** Assert that rendering is byte-identical across runs, and that column numbers are computed from `SourceMap`, never from ad-hoc arithmetic.
- [ ] **Step 5:** Commit.

### Task 3: Driver skeleton

**Files:**
- Create: `crates/zyl-driver/src/main.rs`, `cli.rs`, `commands/{doctor,check,fmt,run,build}.rs`
- Test: `crates/zyl-driver/tests/cli.rs`

**Interfaces:**
- `zyl doctor` → toolchain report, exit 0 when linkable.
- `zyl check <path>` → parse only in this phase, exit 1 on diagnostics.
- Every command supports `--json`.

- [ ] **Step 1:** Failing test: `zyl doctor` prints a report naming the rustc version, the target triple, the linker path (`rust-lld`), the LLVM version and how it is delivered (`bundled` or `static`), and whether `clang` is available (optional either way). Exit 0.
- [ ] **Step 2:** Implement argument parsing without a derive-macro dependency (hand-rolled or `clap`; choose one and record it).
- [ ] **Step 3:** `zyl check` reads a file, returns `E0001: cannot find ...` for an empty file, and exits 1. Wire `--json`.
- [ ] **Step 4:** Define exit codes once: `0` success, `1` diagnostics, `2` usage, `3` internal error. Every command uses the same table.
- [ ] **Step 5:** Commit.

### Task 4: Corpus harness and never-panics

**Files:**
- Create: `crates/zyl-driver/tests/corpus/diagnostics/*.txt` (100 cases)
- Create: `crates/zyl-driver/tests/corpus/never_panics.rs`
- Create: `crates/zyl-driver/tests/harness.rs`

**Interfaces:**
- A case is `input.zyl` plus `expected.txt`, compared exactly.
- `never_panics` feeds every prefix of every corpus file to the parser and asserts a `Result`, never a panic.

- [ ] **Step 1:** Write the harness. It runs all 100 cases and reports failures with the diff.
- [ ] **Step 2:** Seed 100 cases: 30 lexer, 30 parser, 20 span/rendering, 20 negative (empty file, lone brace, unterminated string, bad UTF-8 boundary).
- [ ] **Step 3:** Add the truncated-input fuzz loop. It must finish the corpus in < 2 s.
- [ ] **Step 4:** Record the measurement in the phase file: `100 cases in ___ ms`.
- [ ] **Step 5:** Commit.

## Gate

```console
$ cargo test --workspace
... 100 diagnostic cases ... ok
$ ./scripts/gate.ps1
$ zyl doctor
zyl 0.1.0
rustc   <version>
target  x86_64-pc-windows-msvc
llvm    22.x (bundled)
linker  rust-lld <path>
clang   optional (present: <path> | absent)
$ zyl check empty.zyl
error[E0001]: unexpected end of file
  --> empty.zyl:1:1
   = help: expected an item, found the end of the file
$ echo $?
1
```

The gate passes when the corpus is under two seconds, every case matches byte-for-byte, `never_panics` is green, LLVM reports the pinned version, and the no-`clang`, with-`clang`, no-system-LLVM, and symbol jobs pass on both operating systems.

## Demo

```console
$ zyl check broken.zyl --json
{"code":"E0002","severity":"error","message":"unexpected token `}`","primary":{"span":{"file":"broken.zyl","start":14,"end":15}},"fix":null}
```

## Risks

- **Over-building the diagnostic renderer.** Ship a correct plain renderer; colour, width and clickable output come in Phase 10.
- **A harness that shells out per case.** Run in-process; process-per-case will miss the two-second gate.
- **Choosing a CLI framework that conflicts with the no-dependency rule.** A hand-rolled parser is acceptable and avoids a moving dependency.
