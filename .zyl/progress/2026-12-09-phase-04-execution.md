# Phase 4 progress

**Started:** 2026-12-09
**Status:** complete. Windows and Linux gates green on this tree
2026-12-12 (the phase's own demo and corpus ran at `4e0bcc6`).
**Measurement:** bench geomean 0.98x Rust, 1.13x C (12 programs, Windows, 10-run medians; bench/results/windows-4e0bcc6.json) — both budgets met. Cold check of ~100k-line synthetic workspace 865 ms; incremental (full recheck, no cache yet) 745 ms.

## Done — Task 1, MIR

- `crates/zyl-mir`: CFG of basic blocks with explicit typed locals and
  places (`Local`, `Field`, `Index`, `Deref`). Lowering consumes the
  retained sema `Checked` state (signatures/ADTs), refuses error programs.
- Desugaring: `?` to tag switch + early return construction, `for` to an
  index loop over ranges/slices/arrays, `if let`/`while let` bind in-scoped,
  `&&`/`||` short-circuit to blocks, match arms to chained switches.
- Textual MIR with a parser: `parse(print(p))` round-trips (tests assert
  identical printed form and block/local counts).

## Done — Task 2, runtime archive

- `crates/zyl-runtime` is a Rust `staticlib` (`libzyl_runtime.a`): entry
  `main` → generated `zyl_main`, buffered writer, allocator, panic
  (`zyl_panic`, `zyl_panic_bounds`), and stdin readers. ABI frozen in
  `ABI.md`. Read functions take an out-pointer (struct returns differ
  between Rust and LLVM ABIs on Windows — found by crash, fixed by design).
- The driver build script stages the archive next to the binary; `zyl
  doctor` reports it. In a workspace build the archive sits in
  `target/<profile>/`, found by ancestor search from any binary location.

## Done — Task 3, LLVM codegen

- `crates/zyl-codegen/src/capi.rs`: owned Context/Module/Builder/
  TargetMachine wrappers over the C API; no raw pointers escape.
- `emit.rs`: locals in allocas (mem2reg at O2/O3), deterministic symbols
  (`crate.module.fn`, methods `crate.module.Type.method`, entry wrapper
  `zyl_main` converting `()`/`Result` to an exit code), target triple +
  data layout from the target machine, CPU `generic`.
- Checked arithmetic via `llvm.*.with.overflow` intrinsics + cold panic
  blocks; div/rem zero and MIN/-1 checks; bounds checks via
  `zyl_panic_bounds` (eliminated at O3 for `0..len` loops — asserted).
  `unchecked {}` lowers to plain ops (flag carried on MIR Binary).
- New-PM pipelines `default<O0/O2/O3>` in-process; object emission via
  `LLVMTargetMachineEmitToFile`, IR via print-to-string/file.
- Layout: named structs/unit/tuple/array/slice{ptr,len}/string{ptr,len,cap}/
  enum{tag,payload bytes}; sizes from the target data layout.

## Done — Task 4/6, execution and linking

- `zyl run` (native default, `--engine=interp|jit`) and
  `zyl build` (`-o`, `--release`, `--emit=obj|llvm-ir|mir`,
  `--sanitize=address` via clang when present).
- Linking: Linux through rust-lld (found in the Rust sysroot); Windows-gnu
  through the toolchain gcc driver (rustc's own choice for that target);
  Windows-msvc best-effort COFF flavor behind `LIB`. Default path never
  invokes clang (CI shim job re-verified by the existing gate).

## Done — Task 5, interpreter oracle

- `crates/zyl-interp` executes MIR with tagged, shared-cell values;
  overflow/bounds/div-zero panics carry the same messages as native.
  `zyl run --engine=interp` exists for bisecting.
- Differential test: evaluator/wc/tokenizer agree across interp and
  native on stdout and exit code (Windows locally, Linux in CI).

## Done — Task 7, performance harness

- `zyl-bench` binary + `scripts/bench.ps1|sh`: builds all twelve programs
  in Zyl/Rust/C (identical algorithms, checksum-asserted), medians over
  10 runs, geomeans vs the 1.05×/1.15× budget, JSON results under
  `bench/results/<os>-<commit>.json`, and a cold-check feedback row.

## Exceptions (dated 2026-12-09, in the phase file)

ORC JIT, PGO, and DIBuilder debug info were not implemented as of
2026-12-09; all three landed later (see the phase file's resolved
exceptions, 2026-12-11), as did the incremental per-file body cache.
Closures execute with Phase 6+ semantics.

## Next

Phase 5 (ownership): moves, `Drop`, NLL borrow checker, lifetime inference.
