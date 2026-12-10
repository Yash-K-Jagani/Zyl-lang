# Phase 7 progress — unsafe, FFI, arenas

**Started:** 2026-12-10

## Done — `unsafe` and raw pointers (Task 2)

- `*const T` / `*mut T` are pointer-sized, `Copy`, and carry no
  ownership (MIR and the borrow checker already treated them that way;
  this slice makes them *reachable* from source).
- The `unsafe` door: `Env.unsafe_depth` is 0 in safe code, starts at 1
  inside an `unsafe fn` body, and `unsafe { ... }` increments it for
  the block. Diagnostics:
  - `E5001` raw pointer dereference outside `unsafe`
  - `E5002` raw pointer created (or a reference forged from one) in
    safe code — `&x as *const T`, `p as &T`
  - `E5003` call to an `unsafe fn` outside `unsafe`
  - `E5004` `unsafe fn` without a `requires` contract (reported at
    signature resolution)
- Casts between references and raw pointers are legal in `unsafe`
  (`cast_is_valid`); pointer-to-pointer casts are always legal.
- `unsafe` is a scope, not a switch: the borrow checker still runs
  (test in `crates/zyl-borrow/tests/borrow.rs`).
- `static mut`, `transmute`, unions and `extern` calls have no syntax
  yet, so the safe subset cannot express them (the first two are
  tracked for later slices).

## Tests (unsafe slice)

- `crates/zyl-sema/tests/check.rs::unsafe_and_raw_pointers`: E5001–
  E5004, raw/ref casts, `unsafe` blocks and `unsafe fn` bodies.
- `crates/zyl-borrow/tests/borrow.rs::unsafe_does_not_disable_the_borrow_checker`.
- `tests/ffi/raw.zyl` (+`.out`): deref, raw `unsafe fn` call, sums —
  interpreter and native agree byte-for-byte
  (`crates/zyl-driver/tests/ffi.rs`).
- `tests/ffi/safe_escape.zyl`: the gate fixture; `zyl check` reports
  `error[E5002]: raw pointer cannot be created in safe code`.
- `docs/DIAGNOSTICS.md`: new `E5xxx` table and arena continuation
  codes (`E4007`–`E4009`).

## Done — `extern "C"` declarations (Task 3, first slice)

- `extern "C" { fn name(args) -> ret; ... }` parses as an `ExternBlock`
  whose members are ordinary foreign declarations; the older prefix form
  `extern "C" fn ...;` still works.
- Foreign functions land in `FnDef`/`Function` with `is_extern`; MIR gives
  them no blocks and the link symbol is the plain C name. Codegen emits a
  declaration and skips the body; the interpreter refuses a foreign call
  with a panic instead of guessing.
- Calls are `unsafe`-only (`E5005`). Boundary rules:
  - `E5007` every pointer parameter needs `borrowed`, `owned` or `out`;
  - `E5008` no fat pointers (`&str`, `&[T]`, `&dyn`) or heap handles cross;
  - `E5009` annotations only on pointers;
  - `E5010` an `extern` item cannot carry a Zyl body (no C-ABI exports yet).
- Runtime panics print and exit rather than unwinding, so a panic can never
  cross a foreign frame. There is no callback mechanism yet; when one
  arrives it must abort instead of unwinding into C.

## Tests (extern slice)

- `crates/zyl-parser/tests/parse.rs::parses_extern_blocks_and_ownership_annotations`.
- `crates/zyl-sema/tests/check.rs::extern_declarations_and_calls` (E5005,
  E5007, E5008, E5009, E5010).
- `tests/ffi/c_abs.zyl`: real `abs`/`strlen` calls from the platform CRT,
  built natively and checked byte-for-byte (`crates/zyl-driver/tests/ffi.rs`);
  the interpreter is asserted to refuse the foreign call.

## Done — bindgen and the layout probe (Task 3, rest)

- New crate `zyl-bindgen`: restricted C-header parser emitting Zyl
  declarations. Scalars, pointers, structs (incl. opaque forward
  declarations), enums (`type Name = int` + `pub const` per enumerator),
  function declarations, ignored `#include`. Rejected with positions:
  any other preprocessor directive (`E5011` at the CLI), variadics,
  function pointers, globals, pointer-to-pointer, inline arrays in
  structs, unions, platform-width `long`, Zyl keywords as names.
  Array parameters decay to pointers; `const T *` binds as
  `borrowed *const T`, mutable pointers as `out *mut T`.
- `zyl bindgen <header.h>` prints generated Zyl to stdout (header comment
  records the source name). Generated output passes `zyl check`
  unchanged (CLI test).
- Pointer↔integer casts are `unsafe`-only (`E5002`): addresses are
  observable for layout probes and FFI shims, never in safe code. The
  interpreter refuses them with a panic — an honest exception, since
  addresses are engine-specific.
- `tests/ffi/layout_probe.zyl`: `{u8, i32, u8}` fields at offsets 4 and 8
  on the native engine, matching the C ABI. Zyl struct layout uses natural
  C alignment; there is no `#[repr(C)]` attribute yet.
- `tests/ffi/mini.h`: the gate header. `zyl bindgen tests/ffi/mini.h`
  output checks clean.

## Next

The arena tier (Task 1), then the platform layer (Task 4).
