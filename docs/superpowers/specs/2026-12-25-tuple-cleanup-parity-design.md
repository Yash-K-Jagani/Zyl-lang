# Tuple panic-cleanup parity (design)

Date: 2026-12-25
Status: implemented (Approach A, tuple-focused, emitter-side per-leaf cleanup)

## Problem

Normal scope exit and drop-on-assign drop the live fields of a partially
moved tuple, but panic cleanup does not. Tuples are not cleanup types in
`emit.rs`/`llvm_emit.zyl`, so a local tuple has no unwind entry at all; a
partially moved tuple loses its remaining live fields on panic. The
interpreter's `drop_frame_locals` also skips tuple locals. Example:

```zyl
let t = (D { id: 1 }, D { id: 2 });
let a = t.0;
// panic here:
// normal exit: a, then t.1
// unwind today: a only (t.1 leaks)
```

## Scope

In scope (Approach A):

- Per-leaf panic-cleanup entries for tuple locals and tuple parameters,
  recursively through nested tuples.
- Exact move-aware removal of tuple leaf entries for field moves, whole
  tuple moves/consumptions, assignments, and `Stmt::Drop` on tuple fields.
- Keeping a large-array buffer cleanup entry across element moves so
  unwind frees the buffer, matching the normal whole-array drop.
- Matching interpreter unwind: drop live tuple fields in front-to-back
  order, excluding moved subplaces, with moved fields tracked or cleared.
- Cross-engine panic regression tests (partial field move, whole tuple
  move, tuple replacement, nested tuples, and reference invalidation as
  needed), plus keeping existing std/CLI fixtures green.

Out of scope (unchanged known gaps, to remain conservative):

- Enum/`Box`/container panic cleanup coverage beyond existing behavior;
  plain structs without `Drop` still do not auto-drop fields.
- `if let` / `while let` patterns and guarded-arm deferred bindings.
- MIR format/lowering changes (MIR text must stay byte-identical between
  stage 0 and stage 1).

## Design

### Stage-0 and stage-1 emitters (no MIR change)

Introduce the notion of tuple **cleanup leaves**:

- A tuple's leaves are its fields, recursively; a non-tuple field is a
  leaf only when it is already a cleanup type (`is_drop_local_ty` in
  stage 0, `em_is_cleanup_ty` in stage 1: `Vec`/`Map`/`ArenaVec`, user
  `Drop` ADTs, large heap arrays). Fields outside that set register no
  entry, matching current conservative ownership.
- Registering a tuple local/param emits one `zyl_cleanup_push` per leaf
  at the field's GEP address with a glue for the leaf type, in reverse
  leaf order so LIFO unwind drops fields front-to-back (matching normal
  tuple drop order). Nested tuples recurse.
- Whole-local removal (`cleanup_remove_local`: whole move, consumed
  argument, scope-exit drop, capture env_drop) removes every leaf entry
  for a tuple local.
- Projection moves:
  - A non-Copy field move out of a tuple-rooted local removes cleanup
    entries for all leaves under that moved field path only (siblings stay
    live). Nested tuple fields remove all descendant leaves.
  - Array element moves keep the array buffer entry.
  - Non-tuple roots keep the existing conservative root-entry behavior.
- `Stmt::Drop` on a tuple field removes the exact leaf address entry;
  dropping an untouched tuple root removes all leaf entries.
- `needs_cleanup_pop` is true when any local/param has tuple cleanup
  leaves, so frame pop stays matched.

Both `crates/zyl-codegen/src/emit.rs` and `bootstrap/src/llvm_emit.zyl`
implement the same leaf enumeration, address computation, registration,
and removal. MIR lowering (`crates/zyl-mir/src/lower.rs` and
`bootstrap/src/sema.zyl`) is untouched; `bootstrap_mir_matches_stage0`
stays byte-identical.

### Interpreter

`crates/zyl-interp/src/eval.rs` mirrors the ownership:

- Moving a non-Copy tuple field out of a tuple-rooted place clears that
  field in the source tuple (or records the moved place), so unwinding
  does not drop it twice.
- Whole moves/consumptions of non-Copy tuple locals clear/retire the
  source local in `frame_inits` (including tuple elements consumed into
  new tuple/struct/variant/array literals).
- `drop_frame_locals` recursively drops live tuple fields via
  `drop_value_typed`, front-to-back, skipping cleared/moved fields;
  existing non-tuple unwind behavior is unchanged.
- Panic during a moved-field path must produce the same stdout and exit
  code as native/JIT.

## Verification

- New cross-engine panic tests in `crates/zyl-driver/tests/cli.rs`
  (interp/native/jit stdout + exit code):
  - existing `partial-tuple-move` updated from `after G1 ` to
    `after G1 G2 `;
  - untouched tuple panic drops all fields;
  - whole tuple move leaves source empty and drops once at destination;
  - tuple replacement after partial move drops old live fields and new
    fields once;
  - nested tuple partial move drops only live leaves;
  - `Stmt::Drop`/scope drop followed by no panic double-drop is covered
    by the existing `pattern_drop` std fixture.
- Rust unit tests for helper edge cases (tuple leaf enumeration/order)
  if useful.
- `cargo test -p zyl-driver --test cli` and `--test std`.
- `bootstrap_llvm_ir_compiles_and_runs` (stage-1 emitter must match),
  `bootstrap_stage2_fixpoint`, and the remaining driver/workspace sweeps.
- `bootstrap_mir_matches_stage0` is optional for this slice because MIR
  lowering is untouched, but should be run if time allows (corpus unchanged).
- Update `docs/DESIGN.md` and the bootstrap plan follow-up ledger.
