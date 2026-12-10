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

## Next

- `strict` level: caller-side `requires` checks at internal call sites.
- Loop `invariant` clauses (grammar already has the statement form).
- The decidable fragment + solver in `zyl-verify`, then `prove` and
  refinement newtypes.
