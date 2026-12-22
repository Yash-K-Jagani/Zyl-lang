# Design: stage-1e — stage-1 LLVM IR text emission (approach A, incremental)

Date: 2026-12-18. Slice: `1e` in the bootstrap ladder (umbrella row;
numbered sub-slices follow the b1–b26 pattern). This design covers the
start of the slice; 1e-a, 1e-b, 1e-c, 1e-d, 1e-e, 1e-f, 1e-g, 1e-h,
1e-i, 1e-j, 1e-k, 1e-l, 1e-m, 1e-n and 1e-o have landed, and later
sub-slices extend this shape as recorded in the plan.

## Intent and why

Stage 0 defines the observable behavior and compiles Zyl through MIR
to LLVM IR (`crates/zyl-codegen/src/emit.rs`). The bootstrap's purpose
is the stage-2 fixpoint: stage 1 (the Zyl bootstrap in `bootstrap/src/`)
must reproduce stage 0's observable behavior, and the plan's ladder
row is "`--emit=llvm-ir` output compiles with `llc`; native binaries
pass `tests/std` like stage-0 binaries". Stage 1 currently has no
LLVM emission at all, so this slice starts the port.

The gate is behavioral, not textual: stage 0's `--emit=llvm-ir` text is
LLVM-optimized output (`OptLevel::O2` by default), so byte equality
with it is neither achievable nor required. The plan's acceptance is
that the emitted IR compiles with the LLVM IR parser (`llc`; `clang -c`
is the host tool that uses the same parser) and that the linked native
binary behaves like a stage-0 binary.

## Goals

- Stage-1 (new driver `bootstrap/src/llvm_dump.zyl`, mirroring
  `mir_dump.zyl`) consumes the stage-1 MIR text (`sema::mir_text_std`)
  and emits LLVM IR text.
- First sub-slice (`1e-a`): int parameters, `const int`, checked and
  unchecked integer arithmetic (`+ - * / % & | ^ << >>`), unary minus,
  returns, `print(int)` calls, calls between Zyl functions, checked
  arithmetic panic blocks with the `zyl_panic`/`zyl_cleanup_unwind`
  runtime calls, the runtime declarations, the `@str` string globals,
  and the `zyl_main` wrapper entry.
- Corpus: `bootstrap/llvm-corpus/*.zyl`.
- Gate: new test `bootstrap_llvm_ir_compiles_and_runs` in
  `crates/zyl-driver/tests/bootstrap.rs`: for each corpus file, run
  stage-1 `llvm_dump`, compile the IR with `clang -c`, link with
  `zyl_driver::link::link` against `libzyl_runtime.a`, run the binary,
  and require the same exit code and stdout as the stage-0 native
  binary built from the same source.

## Non-goals (later 1e sub-slices)

- Control flow (`goto`, `switch`) and comparisons/booleans landed in
  1e-b; scalar typing (integer widths/signedness, `char`, floats),
  casts and scalar `print` landed in 1e-c; strings and references
  landed in 1e-d; structs, tuples and arrays landed in 1e-e; slices
  and `Vec` landed in 1e-f; ADT variants, generic ADTs and drop glue
  landed in 1e-g; user `Drop` impls landed in 1e-h; dyn trait objects
  landed in 1e-i; runtime contracts and refinements landed in 1e-j;
  bounds checks and panic cleanup unwinding landed in 1e-k; function
  values and closures landed in 1e-l; threads/sync/atomics/channels/
  nurseries/timing/`Rc` landed in 1e-m; async poll lowering landed in
  1e-n; debug info and optimization levels landed in 1e-o. Panic
  spans are emitted as `(0, 0)` for now because the MIR text does not
  carry source spans per statement.

## Constraints

- Stage 1 may only use the existing Zyl surface (stage-0 language
  features are the prerequisite set; no new language features).
- Stage 1 must not invoke stage 0 (self-hosting rule).
- Each slice lands only when its differential gate is green.

## Approaches considered

1. **Faithful incremental port (chosen).** Port `emit.rs` construct by
   construct into stage-1 Zyl: 1e-a int arithmetic core, then 1e-b
   control flow, 1e-c scalars/casts/print, 1e-d strings/references,
   aggregates, drops, etc. Each sub-slice is gated by compiling and
   running the emitted IR.
2. Single monolithic port: infeasible under the slice workflow (one
   slice per gate).
3. Stage-1 delegates to the stage-0 binary: violates the
   self-hosting rule.

## Implementation shape (1e-a)

- `sema.zyl`: `mir_text_std` returns the stage-1 MIR text instead of
  printing it; `mir_file_std` prints it as before.
- `llvm_emit.zyl`: line-oriented MIR text parser (`em_parse`) and a
  memory-backed emitter (`EmSink`). Locals become `alloca` slots
  (parameters are stored on entry), so the non-SSA MIR form (reassigned
  locals in loops) stays valid; checked arithmetic uses
  `@llvm.sadd/ssub/smul.with.overflow.i64` plus a branch to a panic
  block that calls `@zyl_cleanup_unwind` and `@zyl_panic`; `/` and `%`
  always check division by zero and, when checked, `MIN / -1`.
- `llvm_dump.zyl`: driver mirroring `mir_dump.zyl`.

## Implementation shape (1e-b)

- `llvm_emit.zyl` gains the branch structure that the MIR text already
  carries, so no `sema.zyl` change is needed: `goto bbN` becomes
  `br label %bbN`; `switch _V, C -> bbT, ..., default -> bbD` becomes
  an LLVM `switch` whose value and case constants take the switched
  local's LLVM type (`i1` for `bool`, `i64` for `int`); empty or
  `unreachable` terminators emit `unreachable`. Blocks keep using the
  entry block's `alloca`s, which keeps MIR's non-SSA locals valid
  across loops.
- Comparisons (`== != < <= > >=`) lower to `icmp` with signed or
  unsigned predicates chosen from the operand type (`bool` uses `i1`;
  float operand types use `fcmp`), `!` lowers to `xor` with
  `true`/`-1`, `const true/false` lower to `1`/`0`, and `print(bool)`
  zero-extends to `i32` for `zyl_print_bool`.
- `em_split_commas` treats the `>` in a `->` arrow as part of the
  arrow rather than a closing generic bracket, so switch cases and
  their block ids survive splitting.
- Corpus adds `bootstrap/llvm-corpus/control_flow.zyl` (comparisons,
  bool logic including `&&`/`||` via MIR `switch`, bool-returning
  helpers, if/else chains, while sum and integer `match`) and
  `loop_flow.zyl` (nested branches, `break`, `continue`, `loop`,
  division/remainder inside conditions).

## Implementation shape (1e-c)

- `llvm_emit.zyl`: `em_llvm_ty` types every scalar (`i8`/`i16`/`i32`/
  `i64`/`i128` with signedness only in the operation/print choice,
  `char` as `i32`, `float` as `double`, `f32` as `float`, `bool` as
  `i1`). `em_bits_of_ty`/`em_is_signed_ty`/`em_is_unsigned_ty` drive
  width- and sign-dependent lowering of arithmetic, comparisons,
  casts and print.
- Checked `+ - *` call
  `@llvm.{s,u}{add,sub,mul}.with.overflow.<width>` for widths
  8/16/32/64/128; division/remainder check zero unconditionally and
  checked signed division also checks `MIN / -1` using the per-type
  minimum literal. Unchecked ops are plain `add`/`sub`/`mul`; shifts
  and bitwise ops use the operand width (`>>` is `ashr`/`lshr` by
  signedness). Unary `-` is `fneg` on floats, checked `0 - x` on signed
  integers, plain `sub 0, x` on unsigned; `!` XORs with `-1` (or
  `true` for `i1`).
- `em_cast` follows stage 0's `gen_cast`: `fptrunc`/`fpext`,
  `sitofp`/`uitofp` (source signedness), `fptosi`/`fptoui` (target
  signedness), `sext`/`zext`/`trunc` for int→int with equal-width
  stores.
- MIR `const` text is decoded by destination type: `char` from Rust's
  `{:?}` literal text (escapes, `\u{...}`, UTF-8) to its scalar code
  point; floats stored as LLVM double/float literals.
- `em_print_value` dispatches on the scalar type: `char` →
  `zyl_print_char`, `float`/`f32` → `zyl_print_float` (`fpext` for
  `f32`), signed ints `sext`/`trunc` to `i64` → `zyl_print_int`,
  unsigned ints and `char` `zext`/`trunc` → `zyl_print_uint`,
  `bool` `zext i1` → `i32` → `zyl_print_bool`.
- Corpus adds `bootstrap/llvm-corpus/scalar_int.zyl` and
  `scalar_casts.zyl`. Raw `f32` literal constants trigger a stage-0
  `undef` bug, so the corpus converts `float` literals to `f32` by
  cast.

## Implementation shape (1e-d)

- `llvm_emit.zyl`: `em_llvm_ty` maps `string` to `{ ptr, i64, i64 }`,
  `str` to `{ ptr, i64 }` and references to `ptr`. Helpers
  `em_is_ref_ty`, `em_ref_inner`, `em_place_of`, `em_place_value`,
  `em_str_view` and `em_str_field` resolve places (locals, `*p`,
  through references) and extract `{ptr, len, cap}` uniformly.
- String literals are decoded from MIR escape text into `@ustrN`
  private globals. `string` constants store `{ptr, len, 0}`, `str`
  constants `{ptr, len}`, and `&str` constants allocate a heap
  `{ptr, i64}` fat slot through `zyl_alloc(16, 8)`.
- `em_print_value` prints strings through `zyl_print_str(ptr, i64)`
  and recursively loads pointees for references. String equality in
  `em_string_compare` compares lengths, selects an empty view for
  mismatched lengths, calls `zyl_bytes_eq`, and combines the tests;
  `!=` inverts. `len` extracts the length (loading through
  references).
- `str_push_str`/`str_push_char` call `zyl_str_push_str`/
  `zyl_str_push_char` with the receiver aggregate (loading through
  `&mut string`), read the new capacity/length from scratch
  `%sc0`/`%sc1` allocas, and store the new aggregate to both the
  receiver place and the MIR destination. Calling the runtime
  unconditionally is equivalent to stage 0's capacity fast path.
- References: `&`/`&mut` take place addresses (`&` of a `str` local
  copies the pair into a heap fat slot, matching stage 0's escaping
  fat-value rule), deref reads/writes load/store through the pointer,
  and `str_as_str` allocates a heap `{ptr, i64}` slot. `drop` on
  strings/references is a no-op. Runtime declarations add `zyl_alloc`,
  `zyl_print_str`, `zyl_bytes_eq`, `zyl_str_push_str` and
  `zyl_str_push_char`.
- Corpus adds `bootstrap/llvm-corpus/strings_refs.zyl`.

## Implementation shape (1e-e)

- `llvm_emit.zyl`: `em_parse_types` parses MIR `adt ... struct`
  declarations into `EmTy { name, fields }` on `EmSink.types`; the
  module emits `%zyt_<sanitized>` named struct definitions before the
  runtime declarations. `em_llvm_ty` maps tuples to literal struct
  types (`()` to `{}`), arrays `[T; N]` to `[N x T]`, and named
  types to `%zyt_<sanitized>`.
- Aggregate places: `em_place_of` resolves `_N.k` and `_N[_I]` chains
  with `getelementptr`, taking field types from `EmTy`/tuple parts
  and array elements, loading through references (`em_deref_place`)
  and `*` first. Aggregate constructors (`struct <id>(...)`,
  `tuple(...)`, `array[...]`) lower to `insertvalue` chains from
  `undef` stored into the destination local; copies and place
  initializers flow through `em_place_value`, and stores to field or
  index places write through the computed address.
- `len` returns an array's static count (through references) or a
  string's byte length; plain aggregate `drop` stays a no-op. The
  function-header parser matches the closing `)` with balanced
  parentheses so tuple/array parameter and return types parse.
- Corpus adds `bootstrap/llvm-corpus/aggregates.zyl`.

## Implementation shape (1e-f)

- `llvm_emit.zyl`: `em_llvm_ty` maps slices `[T]` to `{ ptr, i64 }` and
  generic prelude layouts (`Vec`/`Map` `{ ptr, i64, i64 }`, `ArenaVec`
  `{ ptr, ptr, i64, i64 }`, `Box` `ptr`) inline. `em_size_align`
  returns an `EmSize { size, align }` recursively over scalars,
  pointers, strings, slices, arrays, tuples, generic aggregates and
  `EmTy` struct fields (a struct-returning helper avoids a stage-0
  parser quirk with loops in tuple-returning functions).
- Places: index resolution dispatches on the base type — array GEP,
  slice `{ ptr, i64 }` data-pointer GEP, `Vec<T>` data-pointer GEP with
  the generic element type (aggregate elements and `v[i].field` chains
  included), and `str`/`string` `u8` byte access. `slice _N` builds a
  `{ ptr, count }` value from an array place; `len` only uses the
  static array count when a top-level `;` is present, otherwise
  extracts the aggregate length (handling `*_v`/`&Vec` and slice
  references through the existing view helper).
- `vec_new(T)` stores `{ ptr null, i64 0, i64 0 }`. `vec_push` loads
  the pushed value before the growth call, calls
  `zyl_vec_ensure(ptr, len, cap, elem_size, elem_align, needed, %sc0)`
  unconditionally (equivalent to stage 0's capacity fast path), stores
  the element at `new_ptr[len]`, rebuilds the vector aggregate with
  `em_make_str3` and stores it to both the vector place and the MIR
  destination. Declares `zyl_vec_ensure(ptr, i64, i64, i64, i64, i64,
  ptr)`. `Vec` drop is still a no-op until drop glue lands.
- Corpus adds `bootstrap/llvm-corpus/slices_vec.zyl`.

## Implementation shape (1e-g)

- `llvm_emit.zyl`: `EmTy` gains `id`, `kind`, `params` and `variants`
  (`EmVar` field templates); `em_parse_types` parses struct/enum/opaque
  `adt` lines, including tuple, named and unit enum variants.
  `em_subst_tmpl` substitutes `$N` parameters and prelude `_` variant
  placeholders through refs/tuples/arrays/generics; `em_collect_type`
  gathers the concrete ADTs reachable from params/returns/locals and
  emits `%zyt_<sanitized>` definitions via `em_type_def` (enums as
  `{ i8, [max_payload x i8] }`, structs with concrete fields).
- Enum values: `variant <adt>.<v>(...)` constructors store the tag byte
  and payload fields at tuple offsets (`em_variant_ctor`); `tag`
  (`em_enum_tag_rd`) and `payload` (`em_enum_payload_rd`) reads load
  from the tag/payload bytes; `payload(base, variant, index)` places
  back `&payload` tuple references. `em_size_align` computes enum
  payload sizes, field offsets and concrete generic ADT sizes.
- Drop glue: `em_needs_drop` mirrors stage 0's `ty_needs_drop_action`
  (`Vec`/`Map`/`ArenaVec`/`Box`, arrays over 8192 bytes, transparent
  tuples and enums with a recursion guard). A MIR `drop` statement runs
  `em_drop_place`/`em_drop_at`: `Vec` drops elements front to back and
  frees the buffer with `zyl_vec_free`; `Map` drops keys/values and
  frees; `ArenaVec` drops elements only; `Box` drops the pointee and
  frees with `zyl_free(ptr, size, 16)`; enums switch on the tag and
  drop the live variant's fields; large arrays are heap-allocated in
  the function prologue with `zyl_alloc` and freed with `zyl_free`;
  strings, scalars and plain structs are no-ops. Runtime declarations
  add `zyl_free` and `zyl_vec_free`.
- Corpus adds `bootstrap/llvm-corpus/enums_drop.zyl`.

## Implementation shape (1e-h)

- Stage-1 MIR (`bootstrap/src/sema.zyl`): `mir_force_drop_instances`
  force-instantiates `Drop::drop` for each ADT reachable from lowered
  local and return types (`mir_collect_adts`), including std generic
  impls; `mir_prelude_ty` resolves prelude/std ADT names to canonical
  module keys and `mir_lower_call` normalizes `crate::std::...` paths so
  retained std drop bodies call seeded std slots. Reachability pruning
  retains the concrete `drop`
  instances for kept bodies' ADTs, and
  `crates/zyl-mir/src/print.rs::Program::to_text_reachable_from`
  mirrors the same fixed-point loop (plus vtable `drop_fn` roots).
- LLVM IR (`bootstrap/src/llvm_emit.zyl`): `EmFn` records receiver kind;
  `EmDrop` and `em_collect_drops` collect user `drop` implementations;
  `em_needs_drop` treats them as drop-needing; `em_drop_at` calls the
  user `drop` (reference receiver gets the address, by-value receiver
  a load) before falling back to structural field/enum/container drops.
- Corpus adds `bootstrap/llvm-corpus/user_drop.zyl` (own drop
  suppresses field/payload drops).

## Implementation shape (1e-i)

- `em_llvm_ty`/`em_size_align` map `dyn Trait@id` and `Box<dyn …>` to
  `{ ptr, ptr }` (16 bytes, align 8); plain `Box<T>` stays one pointer
  and `Box<Concrete>` dereference places peel the boxed type.
- `EmVTable`/`em_parse_vtables` parse the MIR `vtable` lines into slot
  and drop symbols (`em_fn_symbol_at`); `em_vtable_ref` and
  `em_vtable_global_line` emit `@zytv<index>_<sanitized self>` constant
  pointer arrays with the stage-0 header `[drop_fn|null, size, align,
  methods...]` (size/align as `inttoptr` constants, functions as `ptr`
  constants).
- `em_dyn_cast` builds `{ data, vtable }` from the operand pointer;
  `em_box_cast` covers `box_dyn` (allocate `size(self_ty)` at align 16,
  store the concrete value, build `{ heap, vtable }`) and plain `box`
  (allocate, store, keep the heap pointer). `em_call_dyn` extracts
  data/vtable, loads `vtable[slot + 3]`, and calls `(data, args...)`
  with the destination local's return type (bare `call {}` for unit).
- `em_drop_at` handles `Box<dyn …>` through the vtable header: load
  slots 0/1/2, call the drop hook when non-null, then
  `zyl_free(data, size, align)`; plain `dyn` drops remain no-ops.
- Corpus adds `bootstrap/llvm-corpus/dyn_traits.zyl`.

## Implementation shape (1e-j)

- `em_stmt` decodes `contract_check _cond "message"` (the MIR message
  is a quoted/debug string, decoded by `em_decode_mir_str`), loads the
  bool condition, inverts it with `icmp eq i1 …, 0`, and branches
  through `em_panic_labels` (`zyl_cleanup_unwind` + `zyl_panic` with
  the interned `@strN` message and an unreachable panic block). MIR
  `assume` statements are prover-discharged checks and emit nothing.
- `em_cast` covers pointer casts: `ptr`-to-`ptr` references/raw
  pointers copy, integer-to-raw-pointer casts widen/truncate to `i64`
  and use `inttoptr`, and raw-pointer-to-integer casts use `ptrtoint`
  plus `trunc`/`zext` to the target width.
- Corpus adds `bootstrap/llvm-corpus/contracts.zyl` (entry/return
  contracts, loop invariants, refinement bounds, strict caller checks,
  raw-pointer requires and a failing requires panic path).

## Implementation shape (1e-k)

- `em_place_of` bounds-checks indexing before the GEP: fixed arrays
  against their constant element count, slices against the loaded
  `{ ptr, i64 }` length, `Vec<T>` against the loaded `{ ptr, i64, i64 }`
  length, and `str`/`string` against their view length. The check is
  `icmp ult i64 idx, len`, branching to a panic block that calls
  `zyl_cleanup_unwind` and `zyl_panic_bounds(idx, len, ptr @str0,
  path_len, 0, 0)` with an `unreachable` terminator before the
  `bounds.okNN` continuation.
- Cleanup registration mirrors stage-0 `is_drop_local_ty`:
  `em_is_cleanup_ty` accepts `Vec`/`Map`/`ArenaVec`, ADTs with a user
  `Drop` impl, and arrays larger than 8192 bytes after unwrapping one
  reference layer. Each function allocates `%frametag = alloca i8` in
  its entry block and records `needs_pop` when any parameter or local
  matches.
- Parameters matching cleanup are pushed after their stores. Locals are
  pushed after the first assignment in linear block order (tracked by a
  per-function pushed-local list), matching stage-0 reassignment reuse.
  An explicit `drop _N` removes the local's entry after running its
  drop; returns call `zyl_cleanup_pop_frame(%frametag)` when `needs_pop`.
  `em_cleanup_glue` deduplicates glue per type and defers bodies until
  after all functions, calling `em_drop_at` from
  `define void @zyl_drop_glueN(ptr %dropdata)`.
- Corpus adds `bootstrap/llvm-corpus/bounds.zyl` (in-range array, slice
  and `Vec` indexing reads and writes) and
  `bootstrap/llvm-corpus/bounds_unwind.zyl` (out-of-bounds slice index
  panics after unwinding live `Drop` guards innermost first, without
  repeating a guard already dropped by a normal scope exit).

## Implementation shape (1e-l)

- `fn(...) -> ...` maps to opaque `ptr` in `em_llvm_ty`/`em_size_align`.
  `EmFn` records header parameter names and MIR local names; `em_emit_fn`
  maps each parameter to the local with the matching name (receivers map
  `&self`/`&mut self`/`self` to the local named `self`), falling back to
  the positional slot. This is required because synthetic closure
  functions place compiler temporaries before named parameters.
- `em_make_closure` parses `make_closure(FN_INDEX, caps...)`, resolves
  the function symbol, allocates `{ ptr, cap_tys... }` with `zyl_alloc`
  using `em_fields_size_align`, stores the symbol at field 0 and each
  loaded capture at its field slot, then stores the object pointer into
  the destination local.
- `em_closure_cap` parses `closure_cap(_obj, INDEX, [fields...])`,
  rebuilds the literal struct type from the bracketed MIR field list,
  GEPs the indexed slot and loads its field type.
- `em_call` handles local function-typed callees (`call _N(...)`): loads
  the function pointer from the closure object header and calls it with
  `(ptr obj, args...)` using the `fn` signature's return type.
- Corpus adds `bootstrap/llvm-corpus/closures.zyl`.

## Implementation shape (1e-m)

- The emitter adds declarations for the sync/atomic/channel/thread/
  nursery/timing/`Rc` runtime ABI (`zyl_mutex_*`, `zyl_rwlock_*`,
  `zyl_atomic_*`, `zyl_channel_*`, `zyl_thread_spawn`/`join`,
  `zyl_now_ms`, `zyl_sleep_ms`) and dispatches the matching MIR rvalues in
  `em_stmt_inner` before the unit-destination early return:
  `sync_new`, `sync_lock_read`/`write`, `guard_data`,
  `guard_unlock_read`/`write`, `atomic_new`/`load`/`store`/`fetch_add`/
  `compare_exchange`, `chan_new`/`send`/`recv`/`close`,
  `thread_spawn`/`join`, `nursery_new`/`spawn`/`join_all`/`cancel`/
  `is_cancelled`, `now_ms`, `sleep_ms`, and `rc_new`/`clone`/`data`/
  `release`.
- Sync guards match stage 0: raw pointer + data pointer + active flag,
  idempotent unlock by branching on `active` and clearing it. Atomics
  extract the ordering byte from the `Ordering` enum; `AtomicBool` loads
  convert the i64 word to i1 and `compare_exchange` stores `(old,
  swapped)` into the tuple destination. Channel send/recv use a heap
  temporary payload slot and write `Result`/`Option` tags and payload
  bytes.
- Spawn adapters (`zyl_em_spawnN`) and poll-drop glues (`zyl_em_polldropN`)
  are generated during Zyl function emission and deferred in
  `EmSink.adapters`/`EmSink.polldrops`; `emit()` appends their bodies after
  the Zyl functions. Adapters load the target fn pointer from the env
  object, allocate the result slot, call the closure with the hidden env
  pointer, optionally drop non-reference captures and free the env.
- `nursery_join_loop` joins handles in order, frees each result slot,
  clears the handle vector length, and collects results via
  `zyl_vec_ensure` when the destination is a `Vec`. Its loop state lives
  in a heap 32-byte block because mid-function `alloca`s become dynamic
  stack allocations and emit `__chkstk` on Windows (missing from the
  MinGW link).
- `Rc` follows stage 0's `{raw, data, active}` layout with a
  `16 + elem_size` block allocation; `release` decrements only when
  `active`, clearing the flag and freeing at zero. Stage-1 sema adds
  `Rc::new`/`clone`/`get`/`release`/`release_ref` lowering to `rc_*` so
  stage-1 MIR matches stage 0 for `Rc` programs.
- Corpus adds `bootstrap/llvm-corpus/sync_threads.zyl`.

## Implementation shape (1e-n)

- Poll metadata is inferred from the existing MIR text (no MIR change):
  closure targets whose symbol contains `#poll`, or functions whose
  first parameter mentions `$pollstate`, are poll functions.
  `em_llvm_ty` maps `$pollstateN` to `%zyt__pollstateN`, and
  `em_collect_type` collects those non-generic named structs so field
  layouts (`cap0...`, `disc`, `result`, `deadline`, `lK...`) match stage 0.
- `thread_spawn`/`nursery_spawn` dispatch to `em_poll_spawn` when the
  closure target is a poll function: allocate the poll state, copy the
  captures from the closure env into the state's capture fields, zero
  `disc` and `deadline`, compute the result field pointer and allocate the
  result slot, emit a `zyl_em_polldropN` glue that drops non-reference
  captures and frees the state, and call
  `zyl_poll_spawn(fnptr, state, result_ptr, result_slot, result_size,
  glue, deadline_ptr)`.
- `try_recv`/`try_join` readiness probes lower to `zyl_chan_ready`/
  `zyl_try_join`, `now_ms` to `zyl_now_ms`; async `#poll` functions use
  the ordinary function emitter.
- Corpus adds `bootstrap/llvm-corpus/async.zyl`.

## Implementation shape (1e-o)

- `llvm_dump.zyl` parses `--debug-info`, `-O0`, `-O2`, `-O3` and
  `--release` (O3 alias), defaulting to O2, and passes the debug flag
  and level to `llvm_emit::emit`.
- Debug info: one `!llvm.dbg.cu`/`DICompileUnit` (language
  `DW_LANG_C99`, file `!1`, producer `"zyl"`, `isOptimized: false`,
  `FullDebug`), one `DIFile` for the input path, one `DISubprogram` per
  Zyl definition with its final symbol component as `name` and the MIR
  symbol as `linkageName`, one `DILocation` per subprogram, `!dbg`
  attachments on definitions and instruction lines (including the
  multi-line `switch` closing bracket), and no metadata without the
  flag. Line/column are 1 because stage-1 MIR text has no spans.
- Optimization levels: `-O0` appends `optnone noinline` to every
  generated definition (Zyl functions, drop glues, spawn adapters,
  poll-drop glues, `zyl_main`); O2/O3 emit identical optimizable IR.
- Gate: plain and debug IR compile/link/run at clang `-O0`/`-O2`/`-O3`
  as applicable, `-O0` IR runs at clang `-O2` while retaining its
  `optnone`, and every variant matches the stage-0 native binary's exit
  code and stdout.

## Open points for later sub-slices

- Source spans for panic locations and debug line/column: the stage-1
  MIR text has none; a later slice can either extend the in-memory MIR
  model or accept the span-less text.
- Quoting/sanitizing types and symbols beyond the primitive integer
  and `()` types (ADT layouts and std paths).
