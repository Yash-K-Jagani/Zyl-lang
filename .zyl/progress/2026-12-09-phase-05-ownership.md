# Phase 5 progress

**Started:** 2026-12-09
**Status:** complete. Windows and Linux gates green on this tree
2026-12-12; `zyl-borrow` 22 tests green (moves, loans, two-phase
borrows, closure captures, borrowed fields, Drop insertion).
**Measurement:** `cargo test -p zyl-borrow` 22/22; the forbidden-word
meta-test (`no_message_suggests_annotations`) is part of the gate.

## Done — moves and initialization (`zyl-borrow`)

- Per-function dataflow over MIR: places (locals, fields, indices,
  derefs) are `Init`/`Uninit`/`Moved(span)`; joins intersect, loops run
  to a fixpoint. Use-after-move is `E4001` with both spans; use before
  init is `E4002`. `Copy` types (scalars, shared refs, copy tuples) are
  exempt (R8); moving into a call marks arguments moved; spreads move
  their base.

## Done — Drop

- MIR lowering inserts `Drop` at block-scope exits in reverse
  declaration order for non-`Copy` locals that were never moved
  (flow-insensitive moved set; leaking beats double-dropping in v1).
  Interpreter and codegen call an inherent `drop(self)` method when one
  exists; `Drop` types may not be `Copy` (sema-side rule unchanged).

## Done — borrow checking (loans)

- Loans model shared/mutable borrows of a root place with last-use
  (non-lexical) regions via liveness over the linearized CFG. Conflicts:
  mutable-while-shared `E4003`, shared-while-mutable `E4004`, mutation
  while borrowed `E4003`, move out of borrowed content `E4005`.
- Returning a borrow of an owned local is `E4006`; reborrowing a
  parameter is allowed. Every message proposes a restructuring and never
  an annotation (meta-tested for the forbidden words).

## Deferred / fallback (recorded 2026-12-09) — all closed 2026-12-11/12

- Implicit borrowed struct fields: **closed** — borrowed-field loans are
  checked (`borrowed_field_loan_blocks_mutation_while_struct_alive`,
  `borrowed_field_from_parameter_is_fine`).
- Two-phase borrows and closure-capture loans: **closed** —
  `two_phase_borrow_push_len_is_fine`,
  `closure_capture_loan_blocks_mutation_until_last_use`,
  `closure_capture_loan_ends_after_last_call`; closures execute.
- Panic-time `Drop` for the panicking frame: **closed** — cleanup frames
  run destructors innermost first on panic
  (`panic_runs_drop_innermost_first_on_all_engines`).
- Gate: `.zyl/progress/2026-12-10-post-1.0-exceptions.md` (2026-12-11
  sweep). Windows + Linux gates green on this tree 2026-12-12.

## Next

Record the Phase 5 gate commit once CI is green, then Phase 6 (generics):
traits, bounds, coherence, `dyn`, operator traits.
