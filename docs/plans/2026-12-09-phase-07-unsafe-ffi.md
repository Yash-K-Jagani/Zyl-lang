# Phase 7 — Unsafe and FFI

**Goal:** Open the door to raw memory without breaking the walls around it.

**Outcome:** The arena tier is enforced, raw pointers and `unsafe` exist as a separate door, `extern "C"` calls system libraries, and a bindgen turns a restricted C header into checkable declarations — with no C compiler in the loop.

**Time:** ~8 weeks.
**Depends on:** Phase 6 gate.
**Spec:** [`../DESIGN.md`](../DESIGN.md) §8, §18.2, §18.7.

## Why this phase

A systems language that cannot call the operating system is a toy. The no-`clang` rule means FFI cannot lean on a C compiler to compile probes or a shim, so the boundary has to be specified by the language and verified by tests.

## Deliverables

### Task 1: Arena tier

- [ ] `arena a { ... }` allocates from a bump arena; `new_in(&a)` and `Vec::new_in(&a)`; the block frees everything at exit, on every path (`return`, `break`, `continue`, panic).
- [ ] A value may not escape the block by reference. `to_owned()` / `into_owned()` copies; any other escape is `E4xxx`.
- [ ] Allocating a `Drop` type in an arena is `E4xxx` ("arena data must have no destructor").
- [ ] Freeing an arena value individually is `E4xxx`; the block owns it.

### Task 2: Raw pointers and `unsafe`

- [x] Types `*const T` and `*mut T`; they are `Copy` and carry no ownership.
- [x] `unsafe` is required for: raw deref, calling an `unsafe fn`, reading `static mut`, `transmute`, `extern` call, union field read. (`static mut`, `transmute` and unions have no syntax at all yet, so the safe subset cannot express them.)
- [x] `unsafe` does **not** disable the borrow checker; a borrow error inside `unsafe` is still an error.
- [x] `unsafe fn` requires a `requires` contract; calling one without discharging the contract is `E5xxx`. (Presence is enforced now; *discharge* checking is Phase 8, once contracts are checked.)
- [x] A test asserts the safe subset cannot construct a raw pointer, deref it, or forge a reference.

### Task 3: `extern "C"` and bindgen

- [x] `extern "C" { fn name(args) -> ret; }` with a written ownership annotation on every pointer parameter: `borrowed`, `owned`, or `out`. (Calls are `unsafe`-only `E5005`; missing annotations `E5007`, non-pointer annotations `E5009`, non-FFI-safe types `E5008`, bodies on declarations `E5010`. The interpreter refuses foreign calls with a panic.)
- [x] `zyl bindgen header.h` parses a restricted C subset: scalar types, pointers, structs, enums, function declarations, `#include` ignored, macros rejected with a clear message. (`#[repr(C)]` note: Zyl structs lay out with natural C alignment, verified by the layout probe; there is no repr attribute syntax yet.)
- [x] Layout: a layout test asserts offsets against the platform's actual ABI by probing field addresses in `unsafe` (`tests/ffi/layout_probe.zyl`: `b` at 4, `c` at 8 in `{u8, i32, u8}` — the C result). Pointer↔integer casts are `unsafe`-only (`E5002`); the interpreter refuses them.
- [x] Panic never crosses the boundary: `zyl_panic` prints and exits the process, so no unwinding frame can cross a foreign call. A foreign exception is not Zyl's to catch; a future callback mechanism must abort instead of unwinding into foreign frames (documented, no callbacks yet).

### Task 4: Platform layer in stdlib

- [ ] Windows: `kernel32` file/console/time calls. Linux: `libc` equivalents.
- [ ] Every wrapper is safe, checks the return value, and returns `Result` or `Option` with no sentinels.
- [ ] The wrappers are the only `unsafe` in stdlib, each with a contract and a test.

## Gate

```console
$ zyl run tests/ffi/platform.zyl          # file write/read, time, env
$ zyl bindgen tests/ffi/mini.h > mini.zyl
$ zyl check mini.zyl
$ zyl run tests/ffi/call_mini.zyl         # calls a prebuilt shared library
$ zyl check tests/ffi/safe_escape.zyl
error[E5002]: raw pointer cannot be created in safe code
$ zyl check tests/ffi/arena_drop.zyl
error[E4009]: a type with `Drop` cannot be arena-allocated
```

The gate machine has no C compiler; the shared library used by `call_mini` is checked into the corpus as a prebuilt binary per platform.

## Demo

```console
$ zyl run tests/ffi/layout_probe.zyl
sizeof(Point) = 16
offset(y)     = 8
matches C ABI
```

## Risks

- **Bindgen scope.** A C parser is a project of its own. Restrict to declarations, reject macros, and hand-write anything exotic in stdlib.
- **Layout drift across platforms.** Probe at test time; never hard-code an offset in a test without asserting the platform.
- **Arena `Drop` rule blocking real code.** The restriction is deliberate; the fix is "copy out or use the owned tier", and the diagnostic says so.
