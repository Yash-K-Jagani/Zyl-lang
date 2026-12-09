# Phase 4 — Execution

**Goal:** Run a checked program two ways — interpreted and native — from the same IR, with no `clang` anywhere.

**Outcome:** MIR, a tree-walking interpreter, a Cranelift backend that emits object files, a Rust `staticlib` runtime, and a `rust-lld` link step. `zyl run` and `zyl build` produce identical output on the three slice programs.

**Time:** ~8 weeks.
**Depends on:** Phase 3 gate.
**Spec:** [`../DESIGN.md`](../DESIGN.md) §13.

## Why this phase

Everything after this phase is built on the loop "compile, run, compare". Shipping both back ends early proves the IR is backend-neutral; a later back end that changes semantics is the classic compiler failure. The no-`clang` constraint is also settled here, not retrofitted at release.

## Starting point

Phase 3: typed HIR for the first slice. No MIR, no execution.

## Deliverables

### Task 1: MIR

**Files:** `crates/zyl-mir/src/{lib,lower,block,rvalue}.rs`

- [ ] Lower HIR to a CFG of basic blocks: `let`, `assign`, `call`, `switch`, `return`, `drop` (stub until Phase 5).
- [ ] Desugar `?` to `switch` on the tag; desugar `for` to an iterator loop; desugar `if let` to `match`.
- [ ] Every value has an explicit type and an explicit place. No implicit temporaries without a `Temp` id.
- [ ] Round-trip test: printing MIR and re-parsing it yields the same block graph (a debug format, not user syntax).

### Task 2: Runtime archive

**Files:** `crates/zyl-runtime/{Cargo.toml,src/lib.rs}`, `crates/zyl-runtime/build.rs` (no external tools)

- [ ] `staticlib` exposing: `zyl_main`, panic handler (`zyl_panic(msg_ptr, msg_len, span_line, span_col)`), allocator (`zyl_alloc`/`zyl_free`), and a buffered writer.
- [ ] Panic prints `file:line:col: panic: message` and exits 1. It unwinds only Zyl frames; the entry point catches nothing.
- [ ] No C sources. `cargo build` produces the archive.
- [ ] The driver locates the archive next to the compiler binary; `zyl doctor` reports it.

### Task 3: Interpreter

**Files:** `crates/zyl-interp/src/{lib,value,eval,builtins}.rs`

- [ ] Execute MIR directly. Values are tagged; the interpreter checks types the way the native backend assumes them, so a mismatch is an interpreter bug.
- [ ] Bounds checks, overflow checks and division-by-zero checks produce the same panic message as native.
- [ ] The interpreter is the reference: any disagreement with native is a native bug until proven otherwise.

### Task 4: Cranelift backend

**Files:** `crates/zyl-codegen/src/{lib,func,abi,layout,emit}.rs`

- [ ] Lower MIR to Cranelift IR. Integers, floats, bools, pointers, structs, enums (tag + payload), slices (ptr+len), strings (ptr+len+cap).
- [ ] Emit one object per crate via `cranelift-object`. Symbol names are deterministic: `crate.module.fn` with no hashes in the default build.
- [ ] Checked arithmetic lowers to a branch to a cold block that calls `zyl_panic` with the operands.
- [ ] Struct layout follows the design's rules; a layout test asserts offsets.

### Task 5: Linker

**Files:** `crates/zyl-driver/src/link.rs`

- [ ] Invoke `rust-lld` with object files, the runtime archive, and the platform import libraries. Discover `rust-lld` from the active toolchain, never from `PATH` guessing.
- [ ] On Windows, use the MSVC import libraries already present with the Rust toolchain. On Linux, link `libc` dynamically.
- [ ] Install a `clang` shim in CI that exits 126; assert `zyl build` succeeds with it first on `PATH`.
- [ ] `zyl build --emit=obj` stops after object emission; `--emit=mir` prints MIR.

## Gate

```console
$ for p in evaluator wc tokenizer; do
    a=$(zyl run  tests/slice/$p.zyl < tests/slice/$p.in)
    b=$(zyl build tests/slice/$p.zyl -o /tmp/$p && /tmp/$p < tests/slice/$p.in)
    [ "$a" = "$b" ] || exit 1
  done
$ cargo test -p zyl-codegen layout
$ PATH=./ci/fake-clang:$PATH zyl build tests/slice/evaluator.zyl
# succeeds; fake-clang is never executed
```

Byte-identical stdout and exit code for all three programs, on Windows and Linux, with `clang` poisoned.

## Demo

```console
$ zyl build examples/hello.zyl -o hello
$ ./hello
hello, zyl
$ zyl build --emit=obj examples/hello.zyl
wrote hello.o (1.2 KiB)
```

## Risks

- **ABI mistakes at the runtime boundary.** Freeze the runtime ABI in `zyl-runtime/ABI.md` before writing codegen; assert it with a layout test.
- **Cranelift churn.** Pin the version; isolate all Cranelift types behind `zyl-codegen`'s own `Value`/`Block` names.
- **Linker discovery on Windows.** Failing loudly with the resolved paths is better than a fallback that hides a broken toolchain.
