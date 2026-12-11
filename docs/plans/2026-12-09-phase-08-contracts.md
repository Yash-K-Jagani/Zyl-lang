# Phase 8 — Contracts

**Goal:** Let a program state what it needs and what it promises, and make the compiler check as much of that as it honestly can.

**Outcome:** `requires` / `ensures` / `invariant` with runtime checking by default and static discharge at `@level(prove)` over a small, documented fragment. Refinement newtypes. One solver, written in-house, with no external SMT dependency.

**Time:** ~6 weeks.
**Depends on:** Phase 7 gate.
**Spec:** [`../DESIGN.md`](../DESIGN.md) §7, §10, §17.

## Why this phase

Contracts after `unsafe` because the verifier must see raw pointers and arena boundaries before it can reason about the programs that use them. Runtime checking first because it is honest at every level; static proof is the opt-in extra.

## Deliverables

### Task 1: Contract lowering

- [x] `requires` is a precondition; `ensures` is a postcondition with `result` bound; `invariant` is checked at its statement point on every iteration (including the first).
- [x] At `check`: every clause becomes a runtime check at the boundary, reporting `contract violated: <clause>` with the function and span.
- [x] At `strict`: the same, plus every internal call (free-fn and method calls to non-generic callees; generic callees keep entry checks until discharge exists).
- [x] At `prove`: clauses are verified where the fragment allows; an undischargeable clause is `E6004` naming the obligation and the remedy. Discharge sites today: call-site `requires` (from caller `requires` + constants), `ensures` from `requires` with `result` := tail translation, `invariant` from `requires`. Branch-sensitive ensures, float clauses, and generic call sites remain runtime checks (documented in `docs/contracts.md`); undecided clauses are `E6005` warnings, refuted ones `E6004`.

### Task 2: The decidable fragment

- [x] Accepted logic: `&&`, `||`, `!`; integer comparisons; linear arithmetic over parameters and `result`. (Float comparisons, `min`/`max`/`abs` reasoning, range membership and `pure` calls are atoms/outside today — later slices.)
- [x] Everything else is a runtime check, never a compile error at `check`/`strict`.
- [x] `pure` functions are total by declaration and checked for side effects; a `pure` function that allocates, prints, or faults is `E6xxx`. (`@pure` attribute; violations are `E6006`: allocation, IO/printing, mutation through parameters, non-`pure` calls, indexing, division/shift by non-constants, checked arithmetic outside `unchecked`, `?`, and unbounded loops.)
- [x] The fragment is documented in `docs/contracts.md` with one example per accepted form and one per rejection.

### Task 3: Solver

- [x] Decide linear integer constraints with bounded Fourier–Motzkin (exact integer strictness via `+1`); boolean structure by bounded case split. (Interval propagation / equality elimination as separate passes are subsumed by FM at this scale.)
- [x] A clause outside the cap is reported as "runtime-checked", not "unproven"; the distinction is visible in `--json`. (`E6005` warning severity for outside-fragment/fuel-exhausted clauses; `E6004` error only when the hypotheses refute the obligation.)
- [x] No external solver crate. The solver is a module in `zyl-verify` with its own test corpus.
- [x] Termination: a fuel counter bounds every decision; exhaustion reports `Unknown` (undischarged at `prove`), never a hang.

### Task 4: Refinement newtypes

- [x] `type Percent = int where 0..=100;` compiles to a newtype (single-field ADT) with a checked constructor.
- [x] The constructor is the only way in (struct-literal bypass is `E2009`); arithmetic on the inner value requires an explicit `.value` and re-construction.
- [x] At FFI boundaries the check runs once (at construction, the only entry point); inside, the type is a plain value.
- [x] A `prove`-level function may discharge a refinement without a runtime check when the solver proves the bound.

## Gate

```console
$ zyl check --level=prove tests/contracts/div.zyl     # discharges
$ zyl check --level=check tests/contracts/div.zyl
$ zyl run tests/contracts/violate.zyl
contract violated: requires b != 0 in `div`
  --> tests/contracts/violate.zyl:3:14
$ zyl check tests/contracts/refine.zyl
error[E6003]: 101 is outside the refinement `0..=100`
$ cargo test -p zyl-verify solver
```

A `prove` module with a false `ensures` is rejected with the obligation named, and the same module passes at `check` with a runtime check.

## Demo

```console
$ zyl run tests/contracts/binary_search.zyl
found 42 at 7
$ zyl check --level=prove tests/contracts/binary_search.zyl
proved 4 obligations, 0 runtime checks remaining
```

## Risks

- **Solver ambition.** The fragment is the contract. A clause the solver cannot decide is a runtime check, and the docs say so.
- **Contracts at `strict` slowing hot code.** Measure with the benchmark row; if the cost is unacceptable, `strict` stays opt-in per item.
- **Refinement ergonomics.** Constructor noise is real; keep one constructor form and one accessor, and revisit only with evidence.
