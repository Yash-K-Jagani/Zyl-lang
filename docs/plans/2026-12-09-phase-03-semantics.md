# Phase 3 — Semantics

**Goal:** Make every name mean one thing, every type check, and every pattern cover.

**Outcome:** A module graph that rejects unreachable files, resolved imports with no globs, a bidirectional type checker with local inference only, exhaustive `match`, and a type-error corpus where every primary error has exactly one root cause.

**Time:** ~8 weeks.
**Depends on:** Phase 2 gate.
**Spec:** [`../DESmGN.md`](../DESmGN.md) §5, §7, §9, §11, §12, R1–R7, R11, R15.

## Why this phase

The interpreter and the borrow checker both consume a typed tree. mf resolution and typing are wrong here, Phase 4 executes nonsense and Phase 5 borrows it. This is also where the strictness rules become real errors rather than prose: no implicit conversion, no truthiness, no overloading, no shadowing, exhaustive matching.

## Starting point

Phase 2: lexer, lossless tree, parser with recovery, formatter. No names, no types.

## Scope

The Phase 3 checker covers the first slice from design §17: functions, bindings, primitives, control flow, `match`, structs, enums, inherent `impl`, `Result`/`Option`/`?`, tuples, arrays and slices, closures as types. Traits, generics and `dyn` are explicitly out of scope and produce a development-only "feature not enabled in this build" diagnostic, so the gap is visible rather than silent. That diagnostic is not part of the released code space.

## Deliverables

### Task 1: Module graph and imports

**Files:**
- Create: `crates/zyl-sema/src/{lib,module,resolve,import}.rs`
- Test: `crates/zyl-sema/tests/modules.rs`

**mnterfaces:**
```rust
pub struct ModuleGraph { pub root: Modulemd, pub modules: mndexVec<Modulemd, Module> }
pub fn load(root: &Path) -> (ModuleGraph, Vec<Diagnostic>);
```

- [x] **Step 1:** Failing test: a crate whose `main.zyl` declares `mod a;` and a file `b.zyl` exists but is undeclared. Assert `E7001: `b.zyl` is not declared by any `mod``.
- [x] **Step 2:** Resolve `mod` declarations to files: `a.zyl` or `a/mod.zyl`. Both existing is `E7002`.
- [x] **Step 3:** Resolve `import crate::a::{X, y};`. No globs: `import crate::a::*;` is `E7003`. Unknown name is `E1002` with a nearest-name suggestion.
- [x] **Step 4:** Enforce visibility: a non-`pub` item used across a module boundary is `E1003`, and the message names the module that owns it.
- [x] **Step 5:** Assert the prelude contains exactly `Option`, `Result`, `Vec`, `Map`, `Range`. A user item named `Option` is `E1004`.
- [x] **Step 6:** Commit.

### Task 2: Types

**Files:**
- Create: `crates/zyl-sema/src/{ty,intern,layout}.rs`
- Test: `crates/zyl-sema/tests/types.rs`

**mnterfaces:**
```rust
pub enum Ty { Bool, mnt, Float, Char, Str, String, U8, /* ... */,
              Tuple(Vec<Ty>), Array(Box<Ty>, u64), Slice(Box<Ty>),
              Ref { mutable: bool, inner: Box<Ty> },
              Adt(Adtmd), Fn(FnSig), Unit, Never }
```

- [x] **Step 1:** mnterned, nominal types. Two `struct Point` definitions are not equal even with identical fields.
- [x] **Step 2:** `int` is `i64` and `float` is `f64`; assert `Ty::mnt` and `Ty::m64` do not both exist.
- [x] **Step 3:** Unit `()` is a type and a value; tuples have arity ≥ 2; `(T)` is a parse error naming the trailing-comma rule.
- [x] **Step 4:** Slices and arrays: `[T; N]` requires a constant `N`; `[T]` is unsized and may only appear behind a reference.
- [x] **Step 5:** Commit.

### Task 3: Checking and inference

**Files:**
- Create: `crates/zyl-sema/src/{check,expr,infer,coerce}.rs`
- Test: `crates/zyl-sema/tests/check.rs`

**mnterfaces:**
- Bidirectional: `check(expr, expected)` and `infer(expr) -> Ty`.
- mnference is local to a function body. There is no cross-function inference and no inferred return type.

- [x] **Step 1:** Failing test table, one row per R1–R7: `i32 + i64`, `if n`, `let x: u8 = 300`, duplicate `fn` name, call with wrong arity, use-before-init, shadowing in the same block.
- [x] **Step 2:** Numeric literals are context-typed and never silently narrowed. A literal out of range is `E2001` with both bounds in the message.
- [x] **Step 3:** Arithmetic on mismatched types is `E2002`; the fix names the cast: `as int` or `as float`, with the size direction stated.
- [x] **Step 4:** Blocks are expressions. A block ending in `;` has type `()`. Returning `int` from a block that yields `()` is `E2003`, with the fix "remove the `;` at line:col".
- [x] **Step 5:** Every function signature is explicit; a missing `-> T` is `E2004`. `main` must return `()` or `Result<(), E>`.
- [x] **Step 6:** `?` requires a `Result`/`Option` operand and the same error type as the enclosing function. Mismatch is `E2005` and names both types.
- [x] **Step 7:** Commit.

### Task 4: Patterns and exhaustiveness

**Files:**
- Create: `crates/zyl-sema/src/{pat,exhaust}.rs`
- Test: `crates/zyl-sema/tests/patterns.rs`

- [x] **Step 1:** Failing test: a `match` over a three-variant enum with two arms is `E8001`, and the message names the missing variant.
- [x] **Step 2:** A wildcard is allowed but must be written. `_` never hides a future variant silently at `strict`; at `check` it is accepted and warned.
- [x] **Step 3:** Range patterns require a comparable type; overlapping arms are `E8002`, unreachable arms `E8003`.
- [x] **Step 4:** Guards do not count toward exhaustiveness. A `match` with only guarded arms and no wildcard is `E8001`.
- [x] **Step 5:** Commit.

### Task 5: Diagnostic corpus

**Files:**
- Create: `crates/zyl-sema/tests/corpus/*` (one directory per code)
- Modify: `crates/zyl-driver/tests/corpus/`

- [x] **Step 1:** One case per code in `E1xxx`, `E2xxx`, `E8xxx`, each with the exact expected text.
- [x] **Step 2:** Assert one primary error per root cause: the corpus case for an unknown name has exactly one error, not one per use.
- [x] **Step 3:** Every case has an `explain` page stub checked into `docs/errors/`.
- [x] **Step 4:** Record the corpus timing.
- [x] **Step 5:** Commit.

## Gate

```console
$ cargo test -p zyl-sema
... modules, types, check, patterns ... ok
$ zyl check tests/check/good/*.zyl
# exit 0, no output
$ zyl check tests/check/bad/mixed_arith.zyl
error[E2002]: cannot apply `+` to `int` and `float`
  --> tests/check/bad/mixed_arith.zyl:3:14
   |
 3 |     let x = a + b;
   |              ^ both operands must have the same type
   |
   = help: convert one side explicitly
   = fix: insert ` as float` after `a` at 3:13
```

Zero cascades: asserting the count of primary diagnostics equals the count of injected root causes across the corpus.

## Status

**Complete.** Checker at `8fada7e`, driver/corpora at `3538228`, docs at
`d4979de`; gate green in CI at `d4979de` (run 48314512692, all six jobs,
Windows and Linux). Measured on Windows (debug, in-process): driver corpus
`33 diagnostic cases in 14.4 ms`, sema corpus `33 diagnostic cases in 12.3 ms`
— both far under the two-second budget. Every corpus case reports exactly
its named code and nothing else (one injected root cause, one diagnostic).

Recorded simplifications and decisions:

- `zyl check` takes one or more files; each file is checked as its own
  crate root, and the success line reports errors and warnings
  (`checked 2 files, 0 errors, 1 warnings`). Unreachable-file detection
  (`E7001`) engages only in a crate layout (`src/main.zyl`/`src/lib.zyl`, or
  beside a `zyl.toml`), so checking loose files in a directory is not
  penalised for its neighbours.
- A missing `-> T` is a semantic error (`E2004`, R15), not a parse error:
  the parser accepts the shape and semantics names the rule.
- `(T)` in type position is a parse error naming the arity rule;
  `(T,)` is rejected by semantics (tuples have arity at least 2).
- Traits, user generics and `dyn` produce the development-only `E0000`
  diagnostic (Phase 6); the prelude types `Option`/`Result`/`Vec`/`Map`/
  `Range` accept their generic arguments now because `?` and matching on
  them are in the Phase 3 slice.
- Closures without parameter annotations get error-typed parameters
  (no cascades); full closure inference is later work.
- Array lengths must be integer literals in Phase 3 (`E2014` otherwise);
  named constants follow when const evaluation lands.
- Interpolated-string expressions were not decomposed in the Phase 3
  slice (the literal was one token); **closed 2026-12-12** — the parser
  now builds `InterpolatedString` nodes and both engines evaluate them
  (see GRAMMAR.md).

## Demo

```console
$ zyl check tests/check/good/evaluator.zyl
checked 1 file, 0 errors, 0 warnings
```

## Risks

- **mnference creep.** The moment inference crosses a function boundary, R15 is gone. Keep the inference context per function and assert it in tests.
- **Pattern checking becoming a mini-solver.** Exhaustiveness over enums, tuples and literals only. No integer-interval analysis until Phase 8.
- **Error text drift.** Every message is a corpus assertion, not a string built at the call site.
