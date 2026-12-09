# Phase 3 — Semantics

**Goal:** Make every name mean one thing, every type check, and every pattern cover.

**Outcome:** A module graph that rejects unreachable files, resolved imports with no globs, a bidirectional type checker with local inference only, exhaustive `match`, and a type-error corpus where every primary error has exactly one root cause.

**Time:** ~8 weeks.
**Depends on:** Phase 2 gate.
**Spec:** [`../DESIGN.md`](../DESIGN.md) §5, §7, §9, §11, §12, R1–R7, R11, R15.

## Why this phase

The interpreter and the borrow checker both consume a typed tree. If resolution and typing are wrong here, Phase 4 executes nonsense and Phase 5 borrows it. This is also where the strictness rules become real errors rather than prose: no implicit conversion, no truthiness, no overloading, no shadowing, exhaustive matching.

## Starting point

Phase 2: lexer, lossless tree, parser with recovery, formatter. No names, no types.

## Scope

The Phase 3 checker covers the first slice from design §17: functions, bindings, primitives, control flow, `match`, structs, enums, inherent `impl`, `Result`/`Option`/`?`, tuples, arrays and slices, closures as types. Traits, generics and `dyn` are explicitly out of scope and produce a development-only "feature not enabled in this build" diagnostic, so the gap is visible rather than silent. That diagnostic is not part of the released code space.

## Deliverables

### Task 1: Module graph and imports

**Files:**
- Create: `crates/zyl-sema/src/{lib,module,resolve,import}.rs`
- Test: `crates/zyl-sema/tests/modules.rs`

**Interfaces:**
```rust
pub struct ModuleGraph { pub root: ModuleId, pub modules: IndexVec<ModuleId, Module> }
pub fn load(root: &Path) -> (ModuleGraph, Vec<Diagnostic>);
```

- [ ] **Step 1:** Failing test: a crate whose `main.zyl` declares `mod a;` and a file `b.zyl` exists but is undeclared. Assert `E7001: `b.zyl` is not declared by any `mod``.
- [ ] **Step 2:** Resolve `mod` declarations to files: `a.zyl` or `a/mod.zyl`. Both existing is `E7002`.
- [ ] **Step 3:** Resolve `import crate::a::{X, y};`. No globs: `import crate::a::*;` is `E7003`. Unknown name is `E1002` with a nearest-name suggestion.
- [ ] **Step 4:** Enforce visibility: a non-`pub` item used across a module boundary is `E1003`, and the message names the module that owns it.
- [ ] **Step 5:** Assert the prelude contains exactly `Option`, `Result`, `Vec`, `Map`, `Range`. A user item named `Option` is `E1004`.
- [ ] **Step 6:** Commit.

### Task 2: Types

**Files:**
- Create: `crates/zyl-sema/src/{ty,intern,layout}.rs`
- Test: `crates/zyl-sema/tests/types.rs`

**Interfaces:**
```rust
pub enum Ty { Bool, Int, Float, Char, Str, String, U8, /* ... */,
              Tuple(Vec<Ty>), Array(Box<Ty>, u64), Slice(Box<Ty>),
              Ref { mutable: bool, inner: Box<Ty> },
              Adt(AdtId), Fn(FnSig), Unit, Never }
```

- [ ] **Step 1:** Interned, nominal types. Two `struct Point` definitions are not equal even with identical fields.
- [ ] **Step 2:** `int` is `i64` and `float` is `f64`; assert `Ty::Int` and `Ty::I64` do not both exist.
- [ ] **Step 3:** Unit `()` is a type and a value; tuples have arity ≥ 2; `(T)` is a parse error naming the trailing-comma rule.
- [ ] **Step 4:** Slices and arrays: `[T; N]` requires a constant `N`; `[T]` is unsized and may only appear behind a reference.
- [ ] **Step 5:** Commit.

### Task 3: Checking and inference

**Files:**
- Create: `crates/zyl-sema/src/{check,expr,infer,coerce}.rs`
- Test: `crates/zyl-sema/tests/check.rs`

**Interfaces:**
- Bidirectional: `check(expr, expected)` and `infer(expr) -> Ty`.
- Inference is local to a function body. There is no cross-function inference and no inferred return type.

- [ ] **Step 1:** Failing test table, one row per R1–R7: `i32 + i64`, `if n`, `let x: u8 = 300`, duplicate `fn` name, call with wrong arity, use-before-init, shadowing in the same block.
- [ ] **Step 2:** Numeric literals are context-typed and never silently narrowed. A literal out of range is `E2001` with both bounds in the message.
- [ ] **Step 3:** Arithmetic on mismatched types is `E2002`; the fix names the cast: `as int` or `as float`, with the size direction stated.
- [ ] **Step 4:** Blocks are expressions. A block ending in `;` has type `()`. Returning `int` from a block that yields `()` is `E2003`, with the fix "remove the `;` at line:col".
- [ ] **Step 5:** Every function signature is explicit; a missing `-> T` is `E2004`. `main` must return `()` or `Result<(), E>`.
- [ ] **Step 6:** `?` requires a `Result`/`Option` operand and the same error type as the enclosing function. Mismatch is `E2005` and names both types.
- [ ] **Step 7:** Commit.

### Task 4: Patterns and exhaustiveness

**Files:**
- Create: `crates/zyl-sema/src/{pat,exhaust}.rs`
- Test: `crates/zyl-sema/tests/patterns.rs`

- [ ] **Step 1:** Failing test: a `match` over a three-variant enum with two arms is `E8001`, and the message names the missing variant.
- [ ] **Step 2:** A wildcard is allowed but must be written. `_` never hides a future variant silently at `strict`; at `check` it is accepted and warned.
- [ ] **Step 3:** Range patterns require a comparable type; overlapping arms are `E8002`, unreachable arms `E8003`.
- [ ] **Step 4:** Guards do not count toward exhaustiveness. A `match` with only guarded arms and no wildcard is `E8001`.
- [ ] **Step 5:** Commit.

### Task 5: Diagnostic corpus

**Files:**
- Create: `crates/zyl-sema/tests/corpus/*` (one directory per code)
- Modify: `crates/zyl-driver/tests/corpus/`

- [ ] **Step 1:** One case per code in `E1xxx`, `E2xxx`, `E8xxx`, each with the exact expected text.
- [ ] **Step 2:** Assert one primary error per root cause: the corpus case for an unknown name has exactly one error, not one per use.
- [ ] **Step 3:** Every case has an `explain` page stub checked into `docs/errors/`.
- [ ] **Step 4:** Record the corpus timing.
- [ ] **Step 5:** Commit.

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

## Demo

```console
$ zyl check tests/check/good/evaluator.zyl
checked 1 file, 0 errors, 0 warnings
```

## Risks

- **Inference creep.** The moment inference crosses a function boundary, R15 is gone. Keep the inference context per function and assert it in tests.
- **Pattern checking becoming a mini-solver.** Exhaustiveness over enums, tuples and literals only. No integer-interval analysis until Phase 8.
- **Error text drift.** Every message is a corpus assertion, not a string built at the call site.
