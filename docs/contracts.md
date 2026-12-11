# Contracts: the decidable fragment

Contracts are runtime-checked at `check` (function boundary) and
`strict` (plus every internal call). At `prove`, the compiler tries to
discharge each obligation statically. An obligation the hypotheses
actually refute is `E6004`, naming the clause and the missing fact.
An obligation outside the decidable fragment (or beyond the solver's
fuel) is **not** unproven: it stays runtime-checked and is reported
as `E6005` with `warning` severity, which is how the distinction
appears in `--json`.

## What `prove` can discharge today

Boolean combinations (`&&`, `||`, `!`) of **linear integer
comparisons** over parameters and `result`:

```zyl
@level(prove)
fn f(x: int) -> int requires x >= 0 && x <= 100 ensures result <= 100 { x }
```

Discharge sites:

- **Call sites**: a callee's `requires`, with parameters replaced by
  the argument expressions, from the caller's own `requires` hypotheses.
  Constants count: `f(1)` discharges `requires x > 0`.
- **`ensures`** (callee side): from the function's `requires`, with
  `result` replaced by the linear translation of the body's tail
  expression.
- **`invariant`**: from the enclosing function's `requires`.

## Accepted forms

| Form | Example |
|---|---|
| Integer literal | `requires n == 42` |
| Variable | `requires x > 0` |
| Linear arithmetic | `requires 2 * x + 1 <= n` |
| Boolean structure | `requires a > 0 && (b < 0 \|\| b == 0)` |
| Negation | `ensures !(result < 0)` |
| `result` (ensures only) | `ensures result == a / b` |

Division, remainder, calls, field access and indexing are **atoms**:
opaque integers named by their source text. Identical atoms are equal;
different atoms are unrelated. `result == a / b` therefore discharges
when the tail is `a / b`, and `result >= 0` does not — sign facts about
division are outside the fragment.

## Rejected forms (runtime-checked below `prove`; `E6005` warning at `prove`, `E6004` only when refuted)

- Float comparisons (not yet in the fragment).
- Nonlinear terms (`x * y` with both sides variable) — atom.
- Facts about locals assigned in the body (only `requires` hypotheses
  and constants feed call-site proofs today; loop-carried facts need an
  `invariant` the solver can use, a later slice).
- Branch-sensitive ensures (the tail must translate linearly; an
  `if` tail is not linearly translatable yet).
- Generic callees at call sites (entry checks still run).

## Solver notes

`zyl-verify` decides by bounded boolean case-split, then
Fourier–Motzkin elimination over the rationals (integer strictness via
the exact `+1` form). A fuel counter bounds every decision; exhaustion
is `Unknown`, reported as runtime-checked (`E6005`) at `prove` — never
a hang, never a guessed proof. No external solver dependency.

## `@pure` functions

`@pure` declares a total, side-effect-free function; violations are
`E6006`. A `@pure` body may not allocate (`Vec::new`/`push`/`clone`,
arena blocks, interpolated strings), print or perform IO, mutate
through a parameter, call a function that is not itself `@pure`,
index, divide by a non-constant, shift by a non-constant, use checked
arithmetic outside `unchecked { }` (overflow can fault), use `?`,
or loop unboundedly (`while`/`loop`; a `for` over a range or slice is
finite). Calls to other `@pure` functions — including recursion —
are allowed, and identical pure calls translate to the same atom in
contract clauses.
