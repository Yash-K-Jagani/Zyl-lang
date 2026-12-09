# Phase 5 progress

**Started:** 2026-12-09
**Status:** implementation complete locally; gate pending CI.
**Measurement:** pending final gate run.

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

## Deferred / fallback (recorded 2026-12-09)

- Implicit borrowed struct fields: fallback taken (accepted by sema,
  not soundly borrow-checked yet).
- Two-phase borrows and closure-capture loans: deferred (no such calls
  in the slice; closures do not execute yet).
- Panic-time `Drop` for the panicking frame: panics exit via the runtime.

## Next

Record the Phase 5 gate commit once CI is green, then Phase 6 (generics):
traits, bounds, coherence, `dyn`, operator traits.
