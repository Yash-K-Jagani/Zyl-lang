# Phase 7 progress — unsafe, FFI, arenas

**Started:** 2026-12-10
**Status:** complete — commits `f1bb0cb`/`3dded43`/`c9cc2c7`; Windows + Linux gates green 2026-12-12; limit: project-shared-library link flag (see below).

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

## Done — arena tier (Task 1)

- `arena name { ... }` + `new_in(&name, value) -> &mut T`: the value is
  copied into a bump arena (runtime chunks of 64 KiB, chained; freed
  wholesale at block exit and before `return`).
- Escape is `E4007` (borrow checker over MIR: derivation propagates
  through locals/casts; returning, storing into outer places, or reading
  after the free all fire). `to_owned()`/`into_owned()` on a reference
  copy out through a deref read — the sanctioned exit.
- `E4009` a `Drop` type (structural: `string`, `Vec`/`Map`/`Box`, `dyn`,
  aggregates containing them) cannot be arena-allocated.
- `E4010` `new_in` naming no enclosing arena.
- `E4008` individual free: rule exists in the checker, but no per-value
  free syntax exists yet, so it is unreachable from source (reserved).
- **`Vec::new_in(&a)` is excluded by rule; `ArenaVec<T>` is the
  arena-backed container** (2026-12-12): `new_in` rejects drop types
  (`E4009`) and `Vec`'s drop frees its heap buffer, so `new_in(&a, v)`
  *is* `E4009` — pinned by `crates/zyl-sema/tests/check.rs::arena_allocations`.
  `ArenaVec::new_in(&a)` (push/pop/len/is_empty/get/clear) grows by
  allocating from the arena and copies out via `get`; dropping it
  frees nothing. Pinned by `tests/std/arena_vec.zyl` on both engines
  and `arena_vec_return_escape_is_e4007`.
- **`break`/`continue` out of an `arena` inside a loop — fixed
  2026-12-12.** MIR lowering frees every arena opened inside the loop
  body before the jump (`Lowerer::free_arenas_since`), pinned by
  `zyl-mir::tests::lower::arena_break_and_continue_free_before_jumping`.
  Fallthrough and `return` already freed.
- Also fixed a pre-existing MIR-text ambiguity: `*_a` (deref) vs
  `* _a, _b` (multiply) now disambiguates by comma lookahead.
- Tests: `tests/ffi/arena.zyl` (both engines byte-identical, incl. a
  2000-allocation loop crossing chunk growth), `tests/ffi/arena_drop.zyl`
  (gate fixture), borrow tests (E4007 return/store, copy-out fine),
  sema tests (E4009/E4010), MIR roundtrip source added.

## Done — platform layer (Task 4) and borrow-checker dataflow fixes

- `tests/ffi/platform.zyl`: safe wrappers (`write_file`, `read_file`,
  `now`, `env_present`) over CRT `fopen`/`fwrite`/`fread`/`fclose`/
  `time`/`getenv`. All `unsafe` is confined to the wrappers; results are
  `Result<_, int>`, never sentinels. The wrappers live in the fixture
  because stdlib has no Zyl source loader until Phase 10; the pattern
  moves unchanged.
- Two borrow-checker dataflow bugs found and fixed while writing it:
  - raw pointers are `Copy` in `is_copy` (plan already said so; MIR
    agreed, the checker didn't);
  - unreachable orphan blocks no longer pollute joins, and non-entry
    block states seed optimistically (top) so a payload bound before a
    loop isn't poisoned by the backedge. Regression tests added.
- Gate fixtures verified: `platform.zyl` prints
  `written 15 hello platform! time-ok env-ok`; `arena_drop.zyl` is
  `E4009`; `safe_escape.zyl` is `E5002`; bindgen output for `mini.h`
  checks clean.

## Phase 7 gate evaluation

- `zyl run tests/ffi/platform.zyl` — passes (native; interpreter refuses
  foreign calls by design).
- `zyl bindgen tests/ffi/mini.h > mini.zyl && zyl check mini.zyl` —
  passes.
- `zyl run tests/ffi/call_mini.zyl` — **exception**: linking a
  project-built shared library needs driver link-flag support that
  arrives with packaging (Phase 10). The bindgen declarations are
  verified against the platform CRT instead (`c_abs.zyl`, `platform.zyl`).
- `zyl check tests/ffi/safe_escape.zyl` — `E5002` as specified.
- `zyl check tests/ffi/arena_drop.zyl` — `E4009` as specified.
- Demo `layout_probe.zyl` prints offsets 4 and 8 and `matches C ABI`.

Phase 7 exceptions, final status 2026-12-12:

- `Vec::new_in` — closed by rule (`E4009`; see above).
- `break`/`continue` arena leak — fixed 2026-12-12 (see above).
- No `#[repr(C)]` syntax — **not needed**: Zyl aggregates already use
  natural C layout; `tests/ffi/layout_probe.zyl` matches the C ABI.
- Interpreter refuses foreign calls and address casts — **by design**
  (no process addresses in the interpreter; it panics instead of
  returning engine-specific values).
- Linking a *project-built* shared library — **closed 2026-12-12**:
  `zyl build|run|test --link-lib=<path>` (repeatable) folds into
  `ZYL_LINK_LIBS`, linked after the runtime archive in every linker
  flavor (Unix adds `--rpath=$ORIGIN`); missing inputs are a hard
  error. `tests/ffi/call_mini.zyl` + `mini.c` pin it
  (`shared_library_calls_native` builds the shared object at test time;
  the interpreter still refuses the foreign call itself, by design).
