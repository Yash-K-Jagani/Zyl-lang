# Phase 3 progress

**Started:** 2026-12-09
**Status:** complete. Checker `8fada7e`, driver/corpora `3538228`, gate
`d4979de` — CI run 48314512692 green on Windows and Linux (all six jobs).
**Measurement:** driver corpus 33 cases in 14.4 ms; sema corpus 33 cases in
12.3 ms (Windows, debug, in-process). Every corpus case reports exactly its
named code — one injected root cause, one diagnostic.

## Done — Task 1, module graph and imports

- `crates/zyl-sema/src/module.rs`: `ModuleGraph { root, modules, files,
  source_map }` and `load(root)` — directory roots resolve to
  `src/main.zyl`/`src/lib.zyl`; file roots are single-module crates.
  `mod a;` resolves to `a.zyl` or `a/mod.zyl` (both existing is `E7002`,
  neither is `E7004`). Inline modules become graph modules.
- Unreachable-file detection (`E7001`) runs in crate layouts only
  (`src/main.zyl`/`src/lib.zyl` or beside a `zyl.toml`); checking loose
  files is not penalised for neighbours.
- `import.rs`: `import crate::a::{X, y};` binds names; globs are `E7003`;
  unknown imported names are `E1002` with a nearest-name suggestion;
  cross-module private use is `E1003` naming the owning module.
- Prelude is exactly `Option`, `Result`, `Vec`, `Map`, `Range`; redefining
  one is `E1004`.

## Done — Task 2, types

- `ty.rs`/`intern.rs`/`layout.rs`: interned nominal types. There is
  deliberately no `Ty::I64`/`Ty::F64` variant — `int` *is* i64 and `float`
  *is* f64 (`Ty::Int`, `Ty::Float`), asserted in tests.
- `()` is a type and a value; tuples have arity ≥ 2 (`(T)` is a parse error
  naming the rule, `(T,)` is rejected in semantics). `[T; N]` needs a
  constant literal length (`E2014`); `[T]` unsized outside a reference is
  `E2015`.
- Two `struct Point` definitions in different modules are different types
  (identity is the definition), tested.

## Done — Task 3, checking and inference

- Bidirectional checking on the lossless tree, scoped per function (R15):
  declarations are registered module-wide before signatures, signatures
  before bodies; the error type `Ty::Error` is compatible with everything
  so one mistake stays one diagnostic. Unknown names report once per
  (module, name) with a rename fix.
- R1–R7 as errors, each with a test row: `E2002` mixed arithmetic (fix
  inserts ` as float` after the left operand, direction in help), `E2007`
  truthiness, `E2001` literal range with both bounds in the message,
  `E1005` duplicates, `E2006` arity, `E2002` for `i32 + i64`, use-before-
  init as `E1002`, same-block shadowing as `E1006` (nested blocks may
  shadow).
- `E2003` for a block ending in `;` where a value is expected, with a
  structured fix deleting the `;`. `E2004` for a missing `-> T` (the parser
  deliberately stays silent). `main` must return `()` or `Result<(), E>`
  (`E2016`).
- `?` requires `Result`/`Option` and the enclosing function's exact error
  type (`E2005`, naming both). Assignments to immutable bindings are
  `E2008`; casts are validated (`E2009`) and never implicit.
- First slice only: traits, user generics and `dyn` report the
  development-only `E0000`; prelude generics (`Option`/`Result`/…) work
  because `?` and matching need them.

## Done — Task 4, patterns and exhaustiveness

- `pat.rs`: patterns checked against the scrutinee type; bindings,
  `p @ pat`, ranges, tuple/struct patterns, or-patterns. Mismatches are
  `E8004`; literal ranges reuse `E2001`.
- `exhaust.rs`: enums (incl. prelude), bool, tuples of covering
  components, struct patterns with `..`/all fields, wildcard-or-binding
  for the rest. Guards never count. Missing variants are named in `E8001`;
  overlaps are `E8002`; arms after a wildcard are `E8003`; a `_` arm on an
  enum/bool match warns `E8005` (accepted, but it can hide a future
  variant).

## Done — Task 5, diagnostic corpus

- The Phase 1 spine corpus is replaced: `crates/zyl-driver/tests/corpus/`
  and `crates/zyl-sema/tests/corpus/` each hold 33 cases (one per code)
  with byte-exact expected renderings, regenerated with `ZYL_BLESS=1`
  and both < 2 s. Lexer/parser corpus-driven tests now read the same
  inputs (losslessness/prefix properties are input-agnostic).
- `docs/errors/<CODE>.md` explain stubs for all 34 codes.
- `docs/DIAGNOSTICS.md` gained the E1/E2/E7/E8 code tables.
- `tests/check/good/{evaluator,shapes}.zyl` check clean;
  `tests/check/bad/mixed_arith.zyl` reproduces the plan's demo output
  (`E2002`, fix `insert ` as float` after `a``).
- `never_panics` now runs every corpus prefix through the full checker
  and renderer.

## Decisions and open items

- **Missing `-> T` is semantic (`E2004`), not parse.** The tree shape is
  well-formed; R15 is a type rule.
- **`(T)` in type position is a parse error** naming the arity rule;
  grouping in expressions is unaffected.
- Unknown-name reporting dedups per (module, name): a typo used in two
  functions reports once. Root-cause counting in the corpus relies on it.
- Closures without annotations get error-typed parameters (no cascade);
  real closure inference comes later. Interpolated-string parts are not
  yet decomposed or checked. Array lengths must be literals for now.
- `zyl check` accepts multiple files (each its own crate root) and
  reports `checked N files, 0 errors, W warnings`.

## Next

Record the Phase 3 gate commit once CI is green, then Phase 4 (execution):
MIR, LLVM codegen/JIT, interpreter oracle, benchmark suite.
