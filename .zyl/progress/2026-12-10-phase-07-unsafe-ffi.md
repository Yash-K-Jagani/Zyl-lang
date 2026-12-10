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

## Next

`extern "C"` declarations and calls (Task 3), then bindgen, then the
arena tier and the platform layer.
