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
- [ ] At `prove`: clauses are verified; an undischargeable clause is `E6xxx` naming the obligation, the missing fact, and the remedy. (Solver slice.)

### Task 2: The decidable fragment

- [ ] Accepted logic: `&&`, `||`, `!`; integer and float comparisons; linear arithmetic over parameters and `result`; `min`, `max`, `abs`; range membership; calls to functions marked `pure`.
- [ ] Everything else is a runtime check, never a compile error at `check`/`strict`.
- [ ] `pure` functions are total by declaration and checked for side effects; a `pure` function that allocates, prints, or faults is `E6xxx`.
- [ ] The fragment is documented in `docs/contracts.md` with one example per accepted form and one per rejection.

### Task 3: Solver

- [ ] Decide linear constraints over integers and reals with interval propagation, equality elimination and a bounded Fourier–Motzkin; boolean structure by exhaustive case split with a small cap.
- [ ] A clause outside the cap is reported as "runtime-checked", not "unproven"; the distinction is visible in `--json`.
- [ ] No external solver crate. The solver is a module in `zyl-verify` with its own test corpus.
- [ ] Termination: a fuel counter bounds every decision; exhaustion is a runtime check, never a hang.

### Task 4: Refinement newtypes

- [ ] `type Percent = int where 0..=100;` compiles to a newtype with a checked constructor.
- [ ] The constructor is the only way in; arithmetic on the inner value requires an explicit `.value` and re-construction.
- [ ] At FFI boundaries the check runs once; inside, the type is a plain value.
- [ ] A `prove`-level function may discharge a refinement without a runtime check when the solver proves the bound.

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
