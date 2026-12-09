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

- [ ] Compute, per block, which places are initialized on entry and exit. Joins use intersection; loops require a fixpoint.
- [ ] Use-after-move, use-before-init, and conditional-move are `E4xxx`, each with the two spans: the move and the later use.
- [ ] A value moved into a call is dead afterwards. `Copy` types are exempt and opt-in (R8).
- [ ] A spread (`Point { x, ..base }`) moves `base`; using it afterwards is the standard moved-value error.

### Task 2: `Drop`

- [ ] Insert `Drop` at scope exit in reverse declaration order, after borrows end.
- [ ] Conditional drops use drop flags; assert a value dropped on one path is not dropped twice on another.
- [ ] `Drop` types may not be `Copy`, and may not be arena-allocated (Phase 7 enforces the second).
- [ ] Panic runs `Drop` for the panicking frame, innermost scope first.

### Task 3: Borrow checking

- [ ] Model loans: shared and mutable, with the place they borrow. At most one mutable loan; shared and mutable exclude each other; many shared loans coexist.
- [ ] Non-lexical: a loan ends at its last use, not at the end of the block.
- [ ] Two-phase borrows for `v.push(v.len())`-shaped calls.
- [ ] Reborrows: `&*r` and `&mut *r` create shorter loans; returning a reborrow is allowed when the lifetime fits.
- [ ] Loops: a loan live across a back edge that conflicts with a mutation inside the loop is an error.
- [ ] Closure captures are loans; a closure that captures `&mut` keeps the loan for its used region.

### Task 4: Lifetime inference

- [ ] A returned borrow gets the join of all input borrows. This is the conservative rule and is always sound.
- [ ] A struct may declare a borrowed field; the lifetime is an implicit type parameter, inferred at construction and never written.
- [ ] If two borrows cannot be related without an annotation, the error proposes a restructuring: split the borrow, pass an index, take ownership, or copy.
- [ ] **Fallback gate (week 8):** if implicit struct lifetimes are not sound and tractable, forbid borrowed fields in 1.0, document it, and keep the no-annotation rule. This is the one sanctioned scope cut in the phase.

### Task 5: Borrow-message corpus

- [ ] One case per borrow error. Each asserts the exact text.
- [ ] A meta-test scans every message for the words `lifetime`, `'a`, `annotate`, and fails if any appear in a user-facing suggestion.
- [ ] Each case includes the restructuring that resolves it, and that the fixed program compiles.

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
