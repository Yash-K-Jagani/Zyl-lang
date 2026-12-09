# Phase 4 — Execution

**Goal:** Run a checked program natively through LLVM from the first runnable milestone, with no `clang` anywhere, and keep an interpreter as the differential oracle.

**Outcome:** MIR; an LLVM backend that lowers MIR to IR, JITs it with ORC for `zyl run`, and emits objects for `zyl build`; a Rust `staticlib` runtime; a `rust-lld` link step. `zyl run`, `zyl build`, and the interpreter agree on the three slice programs.

**Time:** ~8 weeks.
**Depends on:** Phase 3 gate; LLVM linked and reporting its version (Phase 1, Task 1).
**Spec:** [`../DESIGN.md`](../DESIGN.md) §13.

## Why this phase

Everything after this phase is built on the loop "compile, run, compare". LLVM from the start means the ABI, struct layout, debug info and optimizer behavior are settled while the language is still small; retrofitting a real backend after a toy one is the classic compiler rewrite. The interpreter still earns its place, but as a *test oracle*: any disagreement between it and LLVM is a codegen bug until proven otherwise.

The no-`clang` constraint is settled here too: LLVM is called in-process through its C API, and `rust-lld` links the object. A fake `clang` on `PATH` must never be touched.

## Starting point

Phase 3: typed HIR for the first slice. Phase 1: LLVM-C linked in process, version and data layout reported, no-toolchain CI job green. No MIR, no execution.

## Deliverables

### Task 1: MIR

**Files:** `crates/zyl-mir/src/{lib,lower,block,rvalue,place}.rs`

- [ ] Lower HIR to a CFG of basic blocks: `let`, `assign`, `call`, `switch`, `return`, `drop` (stub until Phase 5).
- [ ] Desugar `?` to `switch` on the tag; desugar `for` to an iterator loop; desugar `if let` to `match`.
- [ ] Every value has an explicit type and an explicit place. No implicit temporaries without a `Temp` id.
- [ ] Round-trip test: printing MIR and re-parsing it yields the same block graph (a debug format, not user syntax).

### Task 2: Runtime archive

**Files:** `crates/zyl-runtime/{Cargo.toml,src/lib.rs}`, `crates/zyl-runtime/ABI.md`

- [ ] `staticlib` exposing: `zyl_main`, panic handler (`zyl_panic(msg_ptr, msg_len, span_line, span_col)`), allocator (`zyl_alloc`/`zyl_free`), and a buffered writer.
- [ ] Panic prints `file:line:col: panic: message` and exits 1. There is no unwinding across the FFI boundary; the entry point catches nothing.
- [ ] Freeze the ABI in `ABI.md` before codegen starts. Every symbol the JIT or object file references is listed there.
- [ ] No C sources. `cargo build` produces the archive.
- [ ] The driver locates the archive next to the compiler binary; `zyl doctor` reports it.

### Task 3: LLVM codegen

**Files:** `crates/zyl-codegen/src/{lib,context,ty,layout,func,expr,abi,emit,debug}.rs`

- [ ] Wrap the C API in a safe Rust module: `Context`, `Module`, `Builder`, `Value`, `Function`, `Block`. Raw LLVM pointers do not escape this module; every wrapper owns or borrows explicitly, because LLVM's lifetime rules are the main source of compiler crashes.
- [ ] Set the target triple and data layout from the compile target. The CPU is the triple's **baseline**, never `native`, so output is deterministic across machines.
- [ ] Lower the first-slice types: integers, floats, bools, `char`, pointers, structs, enums (tag + payload), tuples, slices (ptr + len), strings (ptr + len + cap), `Result`/`Option`.
- [ ] Checked arithmetic uses the `llvm.*.with.overflow` intrinsics, then branches to a cold block calling `zyl_panic` with the operator and operands. Division and remainder check for zero and `MIN / -1`. Optimization must not remove these checks when they matter; a test compiles at `-O3` and asserts the panic still fires. An explicit `unchecked { }` block lowers to plain `add`/`sub`/`mul`, and nothing else changes.
- [ ] Bounds checks on array/slice indexing call `zyl_panic` with the index and the length. LLVM removes them when the index is provably in range; a loop over `0..v.len()` must compile to a loop with no per-iteration bounds branch, asserted by reading the emitted IR.
- [ ] Optimization pipeline: `default<O0>` for JIT/debug, `default<O2>` for `zyl build`, `default<O3>` plus cross-crate LTO for `--release`. The pipeline runs in-process; there is no textual IR round trip.
- [ ] PGO: `--pgo-generate` adds `llvm.instrprof` instrumentation, `--pgo=profile.profdata` consumes a merged profile. `llvm-profdata` is found next to the bundled LLVM; a missing profile is a clear error, not a silent no-op.
- [ ] Struct and enum layouts follow the design's rules. `layout.rs` is the single source of truth and is asserted by tests against LLVM's `DataLayout`.
- [ ] Debug info: one `DICompileUnit` per crate, `DIFile`, `DISubprogram` per function, `DILocation` on every instruction from its MIR span. DWARF on Linux, PDB on Windows.
- [ ] Symbol names are deterministic: `crate.module.fn`, mangled by a documented rule, no hashes in the default build.
- [ ] Emit an object per crate with `LLVMTargetMachineEmitToFile`, at the selected optimization level.

### Task 4: JIT execution path

**Files:** `crates/zyl-codegen/src/jit.rs`, `crates/zyl-driver/src/run.rs`

- [ ] `zyl run` builds the module, hands it to `LLVMOrcCreateLLJIT`, and resolves runtime symbols (`zyl_panic`, allocator, writer) from `zyl-runtime`.
- [ ] `main` is invoked with the process arguments; panics and exit codes propagate exactly as the native binary does.
- [ ] All modules in a crate are linked into one JIT session, so cross-module calls need no dynamic lookup.
- [ ] If a target has no working JIT, `zyl run` falls back to: emit object → `rust-lld` → execute. The fallback uses the same codegen path, so it cannot mask a bug. The gate runs both paths once.

### Task 5: Interpreter oracle

**Files:** `crates/zyl-interp/src/{lib,value,eval,builtins}.rs`

- [ ] Execute MIR directly. Values are tagged; the interpreter checks types the way LLVM assumes them, so a mismatch is an interpreter bug.
- [ ] Bounds checks, overflow checks and division-by-zero checks produce the same panic message as native.
- [ ] The interpreter is the reference in name only: whenever it and LLVM disagree, the corpus records which one was wrong. This is a test tool, not a user-facing engine.
- [ ] `zyl run --engine=interp` exists for bisecting a codegen bug. It is experimental and undocumented in the book.

### Task 6: Linker

**Files:** `crates/zyl-driver/src/link.rs`

- [ ] Invoke `rust-lld` with object files, the runtime archive, and the platform import libraries. Discover `rust-lld` from the active toolchain, never from `PATH` guessing.
- [ ] On Windows, use the MSVC import libraries already present with the Rust toolchain. On Linux, link `libc` dynamically.
- [ ] `zyl build --emit=obj` stops after object emission; `--emit=llvm-ir` prints textual IR for debugging; `--emit=mir` prints MIR.
- [ ] Default path: in-process LLVM plus `rust-lld`. `clang` is used only when a flag asks for it (`--sanitize`, `--coverage`, `--linker=clang`); absent or broken `clang` never affects a default build.
- [ ] CI installs a `clang` shim that exits 126 and asserts `zyl build` succeeds with it first on `PATH`; a second job builds with a working `clang`, runs `--sanitize=address` once, and asserts the binary is clean.

### Task 7: Performance harness

**Files:** `crates/zyl-bench/src/{lib,main}.rs`, `bench/{zyl,rust,c}/*`, `scripts/bench.ps1`, `scripts/bench.sh`

- [ ] Twelve programs from the master plan, identical algorithms in Zyl, Rust (`-C opt-level=3`) and C (`clang -O3`), with deterministic inputs and a checksum so a wrong answer is not a fast answer.
- [ ] `scripts/bench.ps1` / `.sh` run `hyperfine` with 10 runs, report median and geomean, and write `bench/results/<os>-<commit>.json`.
- [ ] Gate: geomean ≤ 1.05× Rust and ≤ 1.15× C at `-O3` + LTO with checked arithmetic on. Publish the row in the phase notes with the CPU and OS named.
- [ ] Feedback numbers: cold check of a 100k-line synthetic workspace ≤ 1.5 s, incremental check ≤ 100 ms, edit→diagnostic p50 ≤ 50 ms. Record actual numbers, not targets.
- [ ] A 5% regression against the checked-in baseline fails the perf job.
- [ ] Add `unchecked { }` lowering and publish both rows for any benchmark that needs it.

## Gate

```console
$ for p in evaluator wc tokenizer; do
    a=$(zyl run  tests/slice/$p.zyl < tests/slice/$p.in)
    b=$(zyl build tests/slice/$p.zyl -o /tmp/$p && /tmp/$p < tests/slice/$p.in)
    c=$(zyl run --engine=interp tests/slice/$p.zyl < tests/slice/$p.in)
    [ "$a" = "$b" ] && [ "$a" = "$c" ] || exit 1
  done
$ cargo test -p zyl-codegen layout
$ cargo test -p zyl-codegen overflow_at_o3
$ cargo test -p zyl-codegen bounds_eliminated
$ PATH=./ci/fake-clang:$PATH zyl build tests/slice/evaluator.zyl
# succeeds; the default path never needs clang
$ zyl build --sanitize=address tests/slice/evaluator.zyl && ./evaluator < tests/slice/evaluator.in
# optional clang path works when clang is present
$ env -u ZYL_LLVM_DIR -u ZYL_LLVM_CONFIG zyl run tests/slice/evaluator.zyl
# succeeds; no system LLVM is needed at runtime
$ ./scripts/bench.ps1 --check
runtime  geomean 1.03x rust  1.09x c   (12 programs)
feed     cold 1.1s   incremental 62ms   edit->diag p50 41ms
```

Byte-identical stdout and exit code for all three programs across JIT, native binary and interpreter, on Windows and Linux, with `clang` poisoned and no system LLVM on the path; runtime and feedback budgets met on both operating systems.

## Demo

```console
$ zyl build examples/hello.zyl -o hello
$ ./hello
hello, zyl
$ zyl build --emit=llvm-ir examples/hello.zyl | head -5
; ModuleID = 'main'
$ zyl run examples/hello.zyl
hello, zyl
```

## Risks

- **LLVM C API ownership.** Every `LLVMContext`, `LLVMModuleRef` and `LLVMBuilderRef` has an explicit owner. Use-after-dispose is a segfault, not an error. The wrapper module is small and reviewed; no raw pointer leaves it.
- **Checked arithmetic optimized away.** Use the overflow intrinsics, not post-hoc comparisons, and assert at `-O3`. This is the gate row that catches it.
- **Bounds checks that never disappear.** A loop over indices should not pay a branch per element. Read the IR in `bounds_eliminated`; if LLVM cannot prove it, the answer is a rewrite of the loop or `unsafe`/`unchecked`, not a weaker check.
- **Benchmarks that are not comparable.** Same algorithm in all three languages, deterministic input, checksum asserted, pinned cores, median of 10. A benchmark that only Zyl optimizes is a bug in the benchmark.
- **LTO build time.** Cross-crate LTO is for release; `zyl run` and incremental checks stay at `-O0` with no LTO. If release codegen for 100k lines exceeds 10 s, the phase fails its feedback budget, not the runtime one.
- **Debug info drift.** Locations come from MIR spans, never from LLVM line tables guessed after the fact. A panic points at the source line in the corpus.
- **JIT symbol resolution.** Runtime symbols are registered explicitly by name; a missing symbol is a startup error naming it, never a null call.
- **LLVM version churn.** Pinned in `LLVM_VERSION`; the wrapper isolates renamed C functions. Bumping is a deliberate commit with a full corpus run.
- **Binary size.** Bundling LLVM-C makes the compiler tens of megabytes. Acceptable for a native toolchain; record the size in the phase notes.
