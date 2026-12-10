# Phase 8 progress — contracts

**Started:** 2026-12-10

## Done — runtime contract checks (Task 1, check level)

- Sema type-checks clauses: `requires` sees parameters, `ensures`
  additionally binds `result` to the return type; non-`bool` clauses are
  `E6001`. `@level(check|strict|prove)` is parsed (unknown word `E6002`)
  and stored per function; the level changes enforcement in later slices
  (`strict` call-site checks, `prove` discharge).
- MIR lowers `requires` to entry checks and `ensures` to checks before
  every `return` (explicit and tail), via `Stmt::ContractCheck` carrying
  the preformatted message `contract violated: requires b != 0 in \`div\``.
- Both engines panic identically (message + clause span + exit 1, stdout
  preserved): `tests/contracts/div.zyl` prints `57`;
  `tests/contracts/violate.zyl` prints `5` then panics
  (`crates/zyl-driver/tests/contracts.rs`).
- MIR text roundtrip covers contract checks; `docs/DIAGNOSTICS.md` gains
  the `E6xxx` table.
- Defining pointer-null comparison (found by `raw.zyl`): a raw pointer
  may be compared with `==`/`!=` against the zero literal and against
  another pointer of the same type; anything else stays `E2002`.

## Done — invariants and the strict level

- Loop `invariant` clauses: sema bool-checks them (`E6001`); MIR lowers
  them to `ContractCheck` at the statement point, so they run every
  iteration (`tests/contracts/invariant.zyl`: prints `012`, panics at
  `i = 3` on both engines).
- `strict` level (and `prove` until discharge): caller-side `requires`
  checks at free-fn and method call sites (`emit_caller_requires`),
  parameters bound to argument locals. Generic callees keep entry
  checks only. `tests/contracts/strict.zyl` proves the caller check
  fires before the callee body (the second `in div` never prints).
- Fixed a latent codegen bug this exposed: static panic blocks were
  cached across functions by message+span; the key now includes the
  function (LLVM blocks cannot cross functions).

## Done — the solver and `prove` discharge (Tasks 2–3, first slice)

- `zyl-verify`: in-house solver, no dependencies. Boolean case-split
  (bounded) + Fourier–Motzkin over rationals with exact integer
  strictness (`a < b` ⇔ `a - b + 1 ≤ 0`); fuel-bounded, `Unknown` on
  exhaustion. Own unit tests.
- Sema translator (`crates/zyl-sema/src/prove.rs`): checked syntax →
  `Prop`; nonlinear/call/field terms are atoms keyed by source text.
- Discharge at `prove`: call-site `requires` from caller `requires` +
  constants; `ensures` from `requires` with `result` := linear tail;
  `invariant` from `requires`. Failures are `E6004` naming the clause.
  Discharged clauses/sites are recorded (`proved_clauses`/
  `proved_sites`) and MIR skips their runtime checks.
- `zyl check --level=<check|strict|prove>` threads a default level
  through driver → sema → MIR (`lower_graph_level`).
- `docs/contracts.md` documents the fragment.
- Gate so far: `--level=prove div.zyl` discharges; `--level=prove
  violate.zyl` is `E6004` on `div(10, 0)`; runtime behavior unchanged.

## Next

- Refinement newtypes (Task 4): `type Percent = int where 0..=100;`
  with checked constructor (`E6003`).
- Later: float clauses, `pure` functions, branch-sensitive ensures,
  JSON runtime-checked-vs-unproven distinction.
