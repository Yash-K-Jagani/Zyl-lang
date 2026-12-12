# Phase 5 — Ownership

**Goal:** Prove memory safety without asking the programmer to write a lifetime.

**Outcome:** Move and initialization analysis, `Drop` insertion, an NLL-style borrow checker over MIR, conservative lifetime inference, and a corpus that asserts the *shape* of every borrow error — it names a restructuring, never an annotation.

**Time:** ~12 weeks.
**Depends on:** Phase 4 gate.
**Spec:** [`../DESIGN.md`](../DESIGN.md) §8, §9, R7–R9, §18.1, §18.2, §18.3.

## Why this phase

This is the research core. Everything else is engineering that has been done before; this is the claim that has not been shipped at scale. It also gates every later phase: generic code multiplies borrow bugs, so this must be right before traits arrive.

## Starting point

Phase 4: MIR, interpreter, native backend. `Drop` is a stub; values are never moved out of their slot.

## Deliverables

### Task 1: Moves and initialization

- [x] Compute, per block, which places are initialized on entry and exit. Joins use intersection; loops require a fixpoint.
- [x] Use-after-move, use-before-init, and conditional-move are `E4xxx`, each with the two spans: the move and the later use.
- [x] A value moved into a call is dead afterwards. `Copy` types are exempt and opt-in (R8).
- [x] A spread (`Point { x, ..base }`) moves `base`; using it afterwards is the standard moved-value error.

### Task 2: `Drop`

- [x] Insert `Drop` at scope exit in reverse declaration order, after borrows end.
- [x] Conditional drops are skipped for moved values (flow-insensitive moved set in lowering); the borrow checker rejects uses that would double-drop. A value dropped on one path is not dropped twice on another.
- [x] `Drop` types may not be `Copy`, and may not be arena-allocated (Phase 7 enforces the second).
- [x] Panic runs `Drop` for the panicking frame, innermost scope first. (Interpreter: frame locals drop as the panic unwinds each call. Native/JIT: generated code registers live drop-type locals on a thread-local cleanup stack (by frame tag); panic blocks drain it LIFO before reporting, normal exits unregister.)

### Task 3: Borrow checking

- [x] Model loans: shared and mutable, with the place they borrow. At most one mutable loan; shared and mutable exclude each other; many shared loans coexist.
- [x] Non-lexical: a loan ends at its last use, not at the end of the block.
- [x] Two-phase borrows for `v.push(v.len())`-shaped calls. (Arguments evaluate before the `&mut` receiver borrow is created and loans are use-based, so the shared borrow in the argument ends first; `two_phase_borrow_push_len_is_fine` pins it.)
- [x] Reborrows: returning a reborrow of a parameter is allowed; returning a borrow of an owned local is `E4006`.
- [x] Loops: loans are linearized over blocks, so a loan live across a back edge conflicts with in-loop mutation.
- [x] Closure captures are loans; a closure that captures `&mut` keeps the loan for its used region. (Capture loans extend to the closure object's last non-Drop use in the borrow checker, including nested closures; returning a capturing closure is also rejected with `E4006`.)

### Task 4: Lifetime inference

- [x] A returned borrow must reborrow a parameter (the conservative join-of-inputs rule for the slice; returning a copy is the suggested restructuring otherwise).
- [x] A struct may declare a borrowed field: field borrows are loans held by the aggregate — mutating the referent while the aggregate is live is rejected, and returning or otherwise moving an aggregate that contains a borrow of a local is `E4006` (borrows of parameters remain fine).
- [x] If two borrows cannot be related without an annotation, the error proposes a restructuring: split the borrow, pass an index, take ownership, or copy.
- [x] **Fallback gate (week 8):** if implicit struct lifetimes are not sound and tractable, forbid borrowed fields in 1.0, document it, and keep the no-annotation rule. This is the one sanctioned scope cut in the phase.

### Task 5: Borrow-message corpus

- [x] One case per borrow error. Each asserts the exact text.
- [x] A meta-test scans every message for the words `lifetime`, `'a`, `annotate`, and fails if any appear in a user-facing suggestion.
- [x] Each error case names its restructuring in help text (asserted in tests); the fixed variants compile (asserted in tests).

## Gate

```console
$ cargo test -p zyl-borrow
... moves, drop, loans, inference ... ok
$ zyl check tests/borrow/use_after_move.zyl
error[E4001]: use of moved value `text`
  --> tests/borrow/use_after_move.zyl:6:5
   |
 5 |     let owned = move text;
   |                     ---- `text` moved here
 6 |     print(text);
   |           ^^^^ used after move
   |
   = help: pass a borrow instead, or clone the value before moving it
$ zyl check tests/borrow/lifetime_fragile.zyl   # message names a restructuring
$ grep -r "lifetime" tests/borrow/expected/ && exit 1 || true
```

The gate passes when the corpus is green, no message suggests an annotation, every "rejected" case has a compiling fix in the corpus, and the differential (interpreter vs native) still agrees.

## Status

Implementation complete; Windows and Linux gates green on this tree
2026-12-12. The checker is a
conservative approximation: loans are linearized over MIR blocks (sound
for the slice, not a full CFG region analysis). Two-phase borrows,
closure-capture loans, and borrowed struct fields are implemented and
tested (`two_phase_borrow_push_len_is_fine`,
`closure_capture_loan_blocks_mutation_until_last_use`,
`closure_capture_loan_ends_after_last_call`,
`borrowed_field_loan_blocks_mutation_while_struct_alive` in
`crates/zyl-borrow/tests/borrow.rs`). Panics run `Drop` for frames on
the cleanup stack before exiting
(`panic_runs_drop_innermost_first_on_all_engines`, all engines).

## Demo

```console
$ zyl check tests/borrow/split_borrow.zyl
error[E4007]: cannot borrow `data` as mutable while it is borrowed as shared
  --> tests/borrow/split_borrow.zyl:9:5
   |
 7 |     let view = data.iter();
   |                ---- shared borrow starts here
 9 |     data.push(1);
   |         ^^^^ mutable borrow here
   |
   = help: finish iterating first, or collect the view into a new Vec
   = fix: move the loop above the push at 9:5
```

## Risks

- **Implicit struct lifetimes are the hardest part.** Timebox to week 8 and take the fallback.
- **Borrow-checker error quality decays under pressure.** The message corpus is written *before* the implementation, not after.
- **Two-phase borrows interact with `Drop`.** Add a test for a call that drops a temporary while borrowing an argument.
