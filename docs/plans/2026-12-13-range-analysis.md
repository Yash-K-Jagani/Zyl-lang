# Range analysis for checked-arithmetic elision

**Status:** design (2026-12-13). No code yet; this note records the
options, the evidence that motivates them, and the recommended staging.

## Why

Checked arithmetic is Zyl's default and it must stay free to be
wrong-footed only by actually overflowing. Today every checked op
emits an `llvm.*.with.overflow` intrinsic plus a panic branch, and
`-O3` removes only the cases it can already prove:

- Affine unconditional loops fold completely (probe: `s += 1; i += 1`
  under `i < 63` → zero surviving overflow calls).
- Conditional increments do not: `if bytes[i] == 34 { s += 1 }` keeps
  both checks, flat or nested, because LLVM cannot bound a
  data-dependent count by the trip count.
- Bounds checks on fixed arrays *do* elide (constant length), which is
  why this note is about arithmetic ranges, not indexing.

Measured stakes on the bench suite are small (`json-parse` checked
24.78 ms vs unchecked 25.50 ms at `14e2f29` — inside noise), so this
is not a bench rescue. The value is general: every checked loop in
every program pays branches the compiler could often prove dead.

## Options considered

### A. MIR interval analysis (recommended)

Abstract interpretation over intervals per local, flow-sensitive over
MIR blocks:

- Join at merges is the interval hull; loops iterate to a fixpoint
  with widening. Plain widening sends conditional counters straight
  to ⊤ (`s` merges `[0,0]` at entry with `[0, s+1]` on the back
  edge), so widening needs **thresholds** — constants appearing in
  guards/comparisons (`63`, `20000`) become widening bounds. Stage 1
  (landed): thresholds bound the *induction variable* itself
  (`i ∈ [0, 63]` under `i < 63`, including when the bound is a
  `len()`), but a data-dependent counter still widens past every
  threshold to ⊤ — `s ≤ i` is relational, and intervals cannot state
  it. Bounding counters needs either a relational (difference)
  domain or user invariants (option B); the stage-1 tests pin ⊤ for
  `s` deliberately so stage 2's precision gain is visible. A
  narrowing pass after widening recovers precision where possible.
- Transfer functions cover MIR rvalues; calls havoc locals passed by
  reference (their pointee may change arbitrarily), by-value moves
  transfer the interval with the value.
- Elision rule: a checked op lowers to its unchecked form only when
  the interval at that site proves the result in range on **all**
  paths. Anything unproven keeps the check. Overflow that the proof
  missed would silently wrap instead of panicking — the worst failure
  class here — so every default is conservative and every elision
  site should be auditable (a `query` answer naming the proof inputs,
  mirroring `why-type`).

### B. User invariants through the prover

Loops already carry `invariant` clauses, and `zyl-verify` decides
linear integer facts. Today invariants discharge only from
`requires` hypotheses; loop-carried facts are explicitly a later
slice (`docs/contracts.md`). Extending the prover to use invariants
as internal obligations ("before this `+=`, `s <= i` holds") makes
elision the user's-signed proof rather than the compiler's. More
burden, but proofs are checkable artifacts and compose with A
(invariants as widening thresholds / assertions).

### C. LLVM hints only (`llvm.assume`, range metadata)

Cheap to try, insufficient for the target case: an assume on the
loop guard (`i < 63`) says nothing about the conditional counter
`s`, and the affine case C would help already folds without hints.
Rejected as the primary route; may still be worth emitting guard
assumes opportunistically once A exists.

## Recommendation and staging

1. **Analysis only, no elision.** Interval domain + fixpoint +
   thresholds in `zyl-mir` (new analysis module over `Program`),
   unit-tested against the probe shapes. Observable via a debug
   dump / `query` so precision is measurable before it is trusted.
2. **Elide increments and adds** where proven; differential tests
   must include programs that *do* overflow in loops the analysis
   must refuse (unbounded counters, havoc through `&mut` calls),
   asserting the panic survives. Re-measure `json-parse` IR
   (target: zero in-loop overflow calls) and refresh the bench row.
   *Landed 2026-12-13 for induction increments:* recording pass over
   converged states + `checked=false` flip at lowering end. IR
   counts on current probes are unchanged — LLVM already folds those
   sites; the remaining in-loop calls are the relational counters
   step 3 must address first.
3. **Generalize** to sub/mul/div paths as transfer functions grow;
   reuse the same facts for bounds checks on slices/`Vec` indexing
   under proven guards.
4. **Invariants (B)** as a complement: user-written loop invariants
   feed thresholds and discharge internal obligations the analysis
   cannot.

## Non-goals

- Changing checked semantics anywhere unproven.
- Proving termination or full functional correctness (that is
  `prove`'s contract ladder, a separate concern).
- Chasing the C geomean: even perfect elision moves `json-parse` by
  less than bench noise on Windows. The win is removing dead
  branches from ordinary checked code, everywhere.
