# Phase 8 progress — contracts

**Started:** 2026-12-10
**Status:** complete — commits `5d08f5d`/`7752d56`/`3885865`/`6564ba5`; Windows + Linux gates green 2026-12-12.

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

## Done — refinement newtypes (Task 4)

- `type Percent = int where 0..=100;` wraps `int` in a newtype ADT with
  one visible field, `.value`. The constructor `Percent(x)` is the only
  way in (struct literals are `E2009`).
- Out-of-range literals are `E6003` at check time (the gate fixture);
  computed values are range-checked at construction on both engines
  (`refinement violated: value outside \`0..=100\` in \`Percent\``).
- At `prove`, a constructor call whose bound follows from the caller's
  `requires` discharges statically (no runtime check emitted).
- Malformed refinements (non-`int` base, empty range, generics) are
  `E6003` with the expected form named.

## Phase 8 gate evaluation

- `check --level=prove div.zyl` discharges; `--level=check` passes;
  `run violate.zyl` panics with the named clause on both engines.
- `check refine.zyl` passes; `refine_bad.zyl` is `E6003` as specified.
- `cargo test -p zyl-verify` — solver corpus green.
- Exceptions, final status 2026-12-12:
  - `@pure` checking (`E6006`) — **closed** in the plan-completion batch.
  - JSON runtime-checked vs unproven distinction — **closed**:
    outside-fragment clauses are `E6005` warnings reported as
    runtime-checked (`severity: "warning"` in `--json`); refutations
    stay `E6004` errors.
  - Float clauses, branch-sensitive `ensures`, generic call-site
    discharge — **expanded 2026-12-12** (all three): `ensures` over an
    `if`/`else` tail proves per branch under the branch condition;
    float comparisons discharge when every literal is exactly
    representable (dyadic, e.g. `0.5` — `0.1` stays `E6005` because the
    decimal text is not the `f64` it names, and no float arithmetic is
    modelled); generic callees discharge at call sites like
    monomorphic ones. Still outside by design: float arithmetic,
    nonlinear terms, and calls/fields beyond identical-text atoms —
    those stay `E6005` + runtime check, never silently dropped.
    `prove_discharge` pins both sides.

## Next

Phase 9 (concurrency) per the roadmap: `spawn`, channels, `Share`/`Send`.
