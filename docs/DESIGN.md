# Zyl — Design v0.2

> **Status:** draft for argument.
> **Locked** (marked **L**) decisions come from the design interviews; change them deliberately, not accidentally.
> Everything unmarked is a proposal.

---

## 0. Thesis

Zyl is a statically typed, native, general-purpose language for humans and machines that write code together.

Its thesis is that the only trust mechanism which scales to machine-written code is machine-checked guarantee. So Zyl spends its complexity budget on verification depth rather than syntax sugar: strict types, three memory tiers, Rust-style ownership without lifetime annotations in source, and diagnostics precise enough to be consumed as data.

**AI-friendliness is an emergent property of removing ambiguity, not a compiler feature.** There is no AI in the compiler. The compiler is deterministic, precise, and quiet; agents get leverage from that, the same way humans do.

Success is measured, not claimed:

| Metric | Target |
|---|---|
| Lifetime annotations per 1k lines of real code | 0 |
| Diagnostics with a machine-applicable fix | ≥ 90% |
| `zyl check` incremental latency (10k-line module) | < 100 ms |
| Programs rejected before codegen that would have leaked or raced | all |

---

## 1. Non-goals

- **L** No garbage collector.
- **L** No exceptions.
- **L** No `null`.
- **L** No inheritance.
- **L** No implicit conversions.
- No procedural macros in v1.
- No reflection in v1.
- No async runtime in v1.
- No AI, LLM, or heuristic component inside the compiler. Ever.

---

## 2. The strictness rules

These are the product. Everything else is implementation.

| # | Rule | Why |
|---|---|---|
| R1 | No implicit conversion, not even integer widening. `as` converts; `as!` is unchecked. | Every conversion is visible at the point it happens. |
| R2 | No truthiness; conditions are `bool`. | `if n` cannot mean two things. |
| R3 | Integer literals are context-typed, never silently narrowed. | `let x: u8 = 300` is an error, not 44. |
| R4 | No function overloading. One name, one signature, globally. | Name resolution is a lookup, not a search. |
| R5 | No default arguments, no varargs. | Every call site is the whole call. |
| R6 | No shadowing in the same block. Allowed in a nested block. | One name, one binding, per block. |
| R7 | No null, no undefined, no uninitialized bindings. | `Option<T>` is the only absence. |
| R8 | No implicit `Copy` on user types. All move; `Copy` is opt-in and excludes `Drop`. | Ownership is visible. |
| R9 | Checked arithmetic always. Overflow is a fault, not a wrap. | A wrong answer that looks like an answer is the worst outcome. |
| R10 | No numeric string indexing. `str` is UTF-8; use `.chars()` or `.bytes()`. | Byte offsets are not character offsets. |
| R11 | Exhaustive matching. A wildcard must be written, never implied. | Adding a variant must break the build. |
| R12 | No global mutable state outside `unsafe` or atomics. | Globals are the second-most common source of "how did that happen". |
| R13 | One canonical output from `zyl fmt`. | Diffs carry semantics, not whitespace. |
| R14 | ASCII-only identifiers. | Homoglyph attacks and silent look-alike bugs. |
| R15 | Every function signature is explicit, including the return type. | No inference across function boundaries. |

### What strictness costs

Verbosity and a steep first hour. The mitigations are local inference (`let x = ...`), the formatter, and diagnostics that name the smallest fix. The rules themselves do not bend.

---

## 3. Lexical structure

- Source is UTF-8. Identifiers are ASCII `[A-Za-z_][A-Za-z0-9_]*` (R14).
- Statement terminator is `;`, always. No automatic semicolon insertion.
- Comments: `//`, `/* ... */` (nestable), `///` doc comments.
- Attributes: `@name(arg, ...)` on items and modules.

### Keywords (**L**)

```
as  break  const  continue  crate  dyn  else  enum  extern  false
fn  for  if  impl  import  in  let  loop  match  mod  mut  pub
return  self  Self  static  struct  trait  true  type  unsafe  where  while
```

### Primitive type keywords (**L**)

```
int  float  char  bool  str  string
i8  i16  i32  i64  i128
u8  u16  u32  u64  u128
f32  f64
```

`int` is `i64`; `float` is `f64`. `zyl fmt` normalizes `i64` → `int` and `f64` → `float`. `char` is a Unicode scalar value. `u8` is the byte. `str` is a borrowed UTF-8 slice; `string` is owned and growable.

### Literals

```zyl
42          1_000_000      0xFF      0b1010      0o777
3.5         1_000.5_0
true        false
'a'         '\n'           '\u{1F600}'
"text"      "sum = ${a + b}"      r"raw, no escapes"      b"bytes"
```

String interpolation desugars to `+` and `to_string()`. There are no implicit conversions anywhere else.

---

## 4. Grammar sketch

A working EBNF; the reference grammar will live in `docs/GRAMMAR.md` once the parser exists.

```ebnf
Program      = { Item } ;
Item         = { Attribute } ( FnDecl | StructDecl | EnumDecl | TraitDecl
                             | ImplBlock | TypeDecl | ModDecl | ImportDecl
                             | ConstDecl ) ;

FnDecl       = "fn" Ident Generics? "(" Params? ")" "->" Type Contracts? Block ;
Params       = Param { "," Param } ","? ;
Param        = Ident ":" Type ;
Contracts    = { "requires" Expr | "ensures" Expr } ;
Generics     = "<" GenericParam { "," GenericParam } ">" ;
GenericParam = Ident ( ":" Bound { "+" Bound } )? ;

StructDecl   = "struct" Ident Generics? "{" FieldList? "}" ;
FieldList    = Field { "," Field } ","? ;
Field        = Ident ":" Type ( "=" Expr )? ;

EnumDecl     = "enum" Ident Generics? "{" Variant { "," Variant } ","? "}" ;
Variant      = Ident ( "(" FieldList ")" | "{" FieldList "}" )? ;

TraitDecl    = "trait" Ident Generics? "{" { TraitItem } "}" ;
TraitItem    = FnSig ( Block )? ;
ImplBlock    = "impl" Generics? Type ( "for" Type )? ( "where" Clauses )? "{" { FnDecl } "}" ;

TypeDecl     = "type" Ident Generics? "=" Type ( "where" Refinement )? ;
ModDecl      = "mod" Ident ( ";" | "{" { Item } "}" ) ;
ImportDecl   = "import" Path ( "::{" IdentList "}" )? ";" ;

Type         = Primitive | Path Generics? | "&" ( "mut" )? Type
             | "[" Type ";" Expr "]" | "[" Type "]"
             | "(" Type "," Type { "," Type } ")" | "(" ")" | "dyn" Path ;

Stmt         = LetStmt | ExprStmt | Item ;
LetStmt      = ( "let" "mut"? | "const" ) Ident ( ":" Type )? "=" Expr ";" ;
ExprStmt     = Expr ( ";" | Block ) ;

Expr         = Block | IfExpr | MatchExpr | LoopExpr | WhileExpr | ForExpr
             | ReturnExpr | BreakExpr | ContinueExpr | Binary | Unary | Call
             | Field | Index | Path | Literal | "(" ")" | Closure | UnsafeBlock
             | ArenaBlock ;

IfExpr       = "if" Expr Block ( "else" ( IfExpr | Block ) )? ;
MatchExpr    = "match" Expr "{" { MatchArm } "}" ;
MatchArm     = Pattern ( "if" Expr )? "=>" Expr "," ;
LoopExpr     = "loop" Block ;
WhileExpr    = "while" Expr Block ;
ForExpr      = "for" Pattern "in" Expr Block ;
Closure      = "|" Params? "|" Expr | "|" Params? "|" Block ;
UnsafeBlock  = "unsafe" Block ;
ArenaBlock   = "arena" Ident Block ;

Path         = "crate" "::" Ident { "::" Ident } | Ident { "::" Ident } ;
```

Ambiguity notes:

- **Blocks are expressions** (**L**). A block yields its final expression; a `;` makes it yield `()`.
- **Type arguments appear only in type position** (**L**). There is no turbofish, so `<` in an expression is always comparison.
- `::` separates namespaces, `.` operates on values (**L**).
- `else if` is a chain of `if` (**L**), not a separate construct.

---

## 5. Declarations

### Functions and bindings

```zyl
fn area(r: Rect) -> float {
    r.w * r.h
}

fn main() -> () {
    let mut total: int = 0;
    total += 3;
    const LIMIT: int = 10;
    if total < LIMIT { print("ok"); } else if total == LIMIT { print("exact"); } else { print("over"); }
}
```

- `let` immutable; `let mut` mutable; `const` is a compile-time constant (**L**).
- Reassignment uses `=` or an operator form (`+=`). Reassignment to a non-`mut` binding is an error.
- A block's last expression is its value; a trailing `;` makes it `()`.

### Structs, enums, traits

```zyl
struct Rect { w: float, h: float }

enum Shape {
    Circle(radius: float),
    Rect { w: float, h: float },
    Empty,
}

trait Area {
    fn area(self) -> float;
    fn is_empty(self) -> bool { self.area() == 0.0 }   // default method
}

impl Area for Shape {
    fn area(self) -> float {
        match self {
            Shape::Circle(r) => 3.14159 * r * r,
            Shape::Rect { w, h } => w * h,
            Shape::Empty => 0.0,
        }
    }
}
```

- Single-field variants may be positional; multi-field variants use named fields (**L**).
- One impl per (trait, type) pair; the orphan rule applies.
- `dyn Trait` for dynamic dispatch; static dispatch is the default.

### Generics

```zyl
struct Pair<T> { first: T, second: T }

fn max<T: Ord>(a: T, b: T) -> T {
    if a > b { a } else { b }
}

let p: Pair<int> = Pair { first: 1, second: 2 };
```

Monomorphized. Bounds are inline; a `where` clause is available for long lists.

---

## 6. Control flow and patterns

```zyl
let label = match value {
    0 => "zero",
    n if n < 0 => "negative",
    1..=9 => "digit",
    _ => "other",
};
```

- `match` is exhaustive (**R11**).
- Ranges: `a..b` exclusive, `a..=b` inclusive.
- `loop { }` may `break value`; `while` and `for` may not.
- Labels: `'outer: loop { break 'outer; }`.
- `if let` / `while let` are `match` sugar. **Proposed.**

`for` consumes an iterator:

```zyl
for x in 0..10 { print(x); }
for (k, v) in map.iter() { print(k); }
```

---

## 7. Type system

- Nominal. A `struct` is its name, not its fields.
- `()` is the unit type and value; tuples have arity ≥ 2 (**L**).
- `[T; N]` is a fixed array; `[T]` is an unsized slice; `&[T]` borrows one.
- No implicit numeric promotion. `int` and `float` never mix.
- `int` is the index type. `a[i]` requires `0 <= i < len`, checked.

### Operator overloading (**L**: closed set)

Operators are traits, and the set is fixed. A type may implement any of them; no new operators, no new precedence, no new associativity.

| Trait | Operators | Notes |
|---|---|---|
| `Add` | `+` | `a + b` is `Add::add(a, b)` |
| `Sub` | `-` (binary) | |
| `Mul` | `*` | |
| `Div` | `/` | |
| `Rem` | `%` | |
| `Neg` | `-` (unary) | |
| `Eq` | `==`, `!=` | `!=` is defined as `!(==)`; no separate impl |
| `Ord` | `<`, `<=`, `>`, `>=` | total order required |
| `Index` / `IndexMut` | `a[i]` | bounds-checked; `IndexMut` requires `&mut self` |

```zyl
struct Vec2 { x: float, y: float }

impl Add for Vec2 {
    fn add(self, other: Vec2) -> Vec2 {
        Vec2 { x: self.x + other.x, y: self.y + other.y }
    }
}
```

Rules:

- `Eq` and `Ord` must be consistent: `a == b` implies neither `a < b` nor `b < a`.
- No `Deref` coercion. Rust's `Deref` is implicit conversion and violates **R1**.
- No `Copy` + `Drop` on the same type (**R8**).
- Arithmetic on `int`, `float`, and the width types is built in; user impls are for user types.

### Refinement newtypes

```zyl
type Percent = int where 0..=100;

fn raise(p: Percent, by: int) -> Percent {
    Percent(p.value + by)          // constructor checks the refinement
}
```

The constructor is the only way in; the check is at construction and at FFI boundaries, never on every arithmetic op.

---

## 8. Memory model

**L** Three tiers, one boundary.

### Tier 1 — owned and borrowed (default)

```zyl
fn parse(src: &str) -> Result<Ast, ParseError> { ... }

fn main() -> () {
    let text: string = read_file("main.zyl")?;
    let ast = parse(&text)?;        // text is borrowed, not moved
    print(ast.render());
}                                   // text drops here
```

Borrow rules:

1. A value has exactly one owner.
2. While borrowed, the owner cannot be moved or mutated.
3. Any number of shared borrows (`&T`); at most one mutable borrow (`&mut T`); shared and mutable exclude each other.
4. Borrows end at last use (non-lexical), not at scope end.
5. `Drop` runs at scope exit, reverse declaration order, after borrows end.

### Lifetime policy (the research bet)

**Lifetimes never appear in source.** The compiler computes the most conservative lifetime: a returned borrow lives only as long as *all* input borrows. That is always sound. When it is too tight, the error asks for a restructuring (split the borrow, pass an index, take ownership), never for an annotation.

The research question: **can the annotation burden be driven to zero on real code?** That is the paper.

### Tier 2 — arena

```zyl
fn build() -> string {
    arena a {
        let mut buf = Vec<u8>::new_in(&a);
        buf.extend(b"hello");
        buf.to_owned()               // the only way out: a copy
    }                                // everything else freed at once
}
```

Bulk allocation, bulk free, no per-object bookkeeping. Nothing escapes by reference; escaping requires an explicit copy. Freeing an arena value individually is an error.

### Tier 3 — `unsafe`

```zyl
unsafe fn read_raw(p: *const u8, n: int) -> &[u8]
    requires p.is_valid_for(n)
{
    // caller upholds the contract; the callee may rely on it
}
```

Operations that require `unsafe`: raw pointer dereference, calling an `unsafe fn`, reading `static mut`, `transmute`, `extern` call, union field access. `unsafe` does **not** disable the borrow checker; it is a separate, narrower door.

Every `unsafe fn` carries a written `requires` contract naming what the caller must guarantee.

---

## 9. Errors

```zyl
fn half(n: int) -> Result<int, string> {
    if n % 2 != 0 { return Err("odd"); }
    Ok(n / 2)
}

fn quarter(n: int) -> Result<int, string> {
    let h = half(n)?;
    half(h)
}
```

- `Result<T, E>` and `Option<T>` are ordinary enums in the fixed prelude.
- `?` returns the empty case from the enclosing function.
- No exceptions and no throw/catch. `Result` is the only recoverable failure path.

### Panic (**L**, Rust-like)

A panic is a fault, not a value:

- It unwinds the current thread's stack, running `Drop` for live values, then terminates the process with a message naming the fault and its span.
- It cannot be caught in Zyl code. There is no `catch` and no `catch_unwind` in v1.
- It cannot cross an FFI boundary: a panic inside an `extern "C"` call aborts immediately rather than unwinding into foreign frames.
- `fn main() -> Result<(), E>` is the one recoverable exit: the runtime prints the error and exits non-zero.
- Panic is **not** in the type system. A `@level(strict)` lint may flag functions that can fault, but no signature carries a "may panic" clause.
- Checked arithmetic, out-of-range indexing, and `unwrap()` on `None` are the standard faults.

---

## 10. Contracts and assurance levels

```zyl
fn div(a: int, b: int) -> int
    requires b != 0
    ensures result * b + a % b == a
{
    a / b
}
```

`requires` is the caller's obligation; `ensures` is the callee's promise; `result` names the return value. Loops carry `invariant`.

### How contracts are checked (**L**: Rust-like pragmatism)

Contracts default to **runtime checks**, the way Rust's `debug_assert!` does. They are not a proof obligation unless you ask for one.

| Level | Contract behaviour |
|---|---|
| `check` | runtime-checked at the function boundary |
| `strict` | runtime-checked at the boundary, plus every internal call |
| `prove` | statically discharged where the fragment allows; otherwise an error |

The **decidable fragment** the verifier accepts is deliberately small:

- boolean logic: `&&`, `||`, `!`
- integer and float comparisons
- linear arithmetic over parameters and `result`
- `min`, `max`, `abs`, and range membership
- pure calls to functions already marked `pure`

Anything outside the fragment is a runtime check, never an error at `check` or `strict`. At `prove`, an undischargeable clause is `E6xxx` and names the obligation, the missing fact, and the remedy (strengthen `requires`, add an `invariant`, or drop to `strict`).

### Levels apply to modules and items (**L**)

```zyl
@level(prove)            // whole module
mod parser;

@level(strict)           // one function overrides its module
fn hot_path(...) -> int { ... }
```

An item may tighten its module's level, never loosen it. Levels change how much is proven, never what a program means. Type safety and memory safety are never optional.

---

## 11. Modules and packages

**L** Rust-style `mod` tree, with one addition:

> Every `.zyl` file under `src/` must be reachable from the crate root. An undeclared file is an error.

```zyl
// src/main.zyl
mod parser;

fn main() -> Result<(), ParseError> {
    let program = parser::parse_path("in.zyl")?;
    print(program);
    Ok(())
}
```

```zyl
// src/parser.zyl
mod expr;

pub fn parse(src: &str) -> Result<crate::ast::Program, ParseError> { ... }
```

- `pub` = visible to importers; absence = this module only. No `pub(crate)`, no `pub(super)`.
- Imports: `import crate::ast::{Program, Node};` No globs.
- Paths are absolute from `crate::`. No `super::`, no `self::`.
- The crate root is `src/main.zyl` (binary) or `src/lib.zyl` (library).
- Fixed, non-extensible prelude: `Option`, `Result`, `Vec`, `Map`, `Range`. Nothing else is ambient.
- **`?` requires the same error type as the enclosing function.** No implicit `From` conversion, because that would be R1 applied to errors. Combining error types is explicit: `.map_err(AppError::Io)?` at the boundary.

### Package layout

```
myapp/
  zyl.toml
  zyl.lock
  src/
    main.zyl
    ast.zyl
    parser.zyl
    parser/
      expr.zyl
```

```toml
# zyl.toml
[package]
name    = "myapp"
version = "0.1.0"
edition = "2027"

[dependencies]
text = "1.2"
```

- `zyl.lock` pins every transitive dependency by content hash.
- The build cache is content-addressed: an unchanged module is never rechecked or re-emitted.
- Builds are reproducible by default; the artifact records the compiler version, input hashes, and the level at which obligations were discharged.
- No build scripts, no `postinstall`, no arbitrary code execution at resolve time.

---

## 12. Diagnostics

Every diagnostic is a data structure first and a paragraph second.

```text
error[E0311]: cannot borrow `text` as mutable because it is already borrowed as shared
  --> src/main.zyl:7:18
   |
 6 |     let view = text.chars();
   |                ---- shared borrow starts here
 7 |     text.push('x');
   |         ^^^^ mutable borrow here
   |
   = help: end the shared borrow first, or collect the characters into a new string
   = fix: insert `collect()` at 6:31
```

Rules:

1. **Stable code.** Never renumbered. Docs are generated from codes. `zyl explain E0311`.
2. **Four parts:** what you wrote, what was expected, why, smallest fix.
3. **One root cause, one primary error.** No cascades.
4. **Smallest responsible span**, plus a secondary label at the origin.
5. **No internal names** leak into messages.
6. **Fix is a repair**, expressed as a structured edit, not advice.

### Code space

| Range | Area |
|---|---|
| `E0xxx` | Lexing, parsing |
| `E1xxx` | Names, scope, visibility |
| `E2xxx` | Types, inference |
| `E3xxx` | Traits, generics, coherence |
| `E4xxx` | Ownership, borrows, lifetimes |
| `E5xxx` | `unsafe`, FFI |
| `E6xxx` | Contracts, refinement |
| `E7xxx` | Modules, packages, build |
| `E8xxx` | Patterns, exhaustiveness |

Machine-readable output is deferred, but the discipline that enables it (codes, spans, structured fixes, determinism) is present from day one.

---

## 13. Compiler architecture

One crate per pipeline stage, so each stage is testable alone.

| Crate | Job |
|---|---|
| `zyl-common` | `Span`, `SourceMap`, `Diagnostic`, rendering |
| `zyl-lexer` | bytes → tokens with spans |
| `zyl-ast` | syntax tree, lossless (formatter + LSP) |
| `zyl-parser` | tokens → AST, with error recovery |
| `zyl-hir` | name resolution, types, exhaustiveness |
| `zyl-mir` | desugared, monomorphized core IR |
| `zyl-borrow` | ownership and borrow checking over MIR |
| `zyl-verify` | contracts, refinement, arena escape |
| `zyl-interp` | tree-walk execution over MIR |
| `zyl-codegen` | MIR → textual LLVM IR |
| `zyl-runtime` | small C shim (panic, print, alloc) linked into binaries |
| `zyl-std` | standard library, written in Zyl |
| `zyl-driver` | CLI, pipeline, module loader, toolchain lookup |
| `zyl-fmt` | canonical formatter |
| `zyl-lsp` | language server |

Pipeline:

```
source → lexer → AST → HIR → MIR → (interp | LLVM IR → clang → binary)
                              ↑
                          borrow / verify
```

### Backend decision

**Native target: LLVM, via textual IR assembled by `clang`.** This is the path Yashy proved: no LLVM linking, no build-time LLVM dependency, one external tool. It gives real optimized binaries early, and it keeps the ABI and struct-layout questions honest from the first working program.

**First execution engine: an interpreter over MIR.** Not as a substitute for LLVM, but because the checker is the research and a sub-100 ms edit→answer loop is worth more than codegen while the borrow checker is being built.

Both consume the same MIR. Milestone 3 ships both for the same subset, which proves the IR is genuinely backend-neutral. After that, LLVM is the only backend that matters for performance.

---

## 14. Milestones

| # | Deliverable | Exit criterion |
|---|---|---|
| M0 | This document + grammar + 20 example programs | The examples are internally consistent |
| M1 | Lexer, parser, formatter | `fmt` round-trips every M0 example byte-for-byte |
| M2 | HIR: names, types, exhaustiveness | Type errors are precise on the example corpus |
| M3 | MIR + interpreter + LLVM emitter | `zyl run` and `zyl build` produce identical output on the corpus |
| M4 | Ownership, moves, `Drop` | Leak/double-free programs are rejected |
| M5 | Borrow checker, no lifetime syntax | Borrow errors ask for restructuring, never annotations |
| M6 | Traits, generics, `dyn` | A generic container and a trait-object program work |
| M7 | Arenas, `unsafe`, FFI | A program links against a C library |
| M8 | Contracts, `@level`, verifier | A `prove`-level module discharges its contracts |
| M9 | Modules, packages, incremental cache | 10k-line module checks in < 100 ms |
| M10 | JSON diagnostics, `zyl query` | An agent can locate and fix a seeded bug without prose |

---

## 15. Standard library, v1 minimum (proposed)

Small enough to specify, large enough to write real programs:

| Module | Surface |
|---|---|
| `std::io` | `print(x)` (adds a newline), `eprint(x)`, `read_line() -> Option<string>`, `read_file(path: &str) -> Result<string, IoError>`, `write_file(path: &str, data: &str) -> Result<(), IoError>` |
| `std::string` | `len`, `is_empty`, `push`, `push_str`, `chars`, `bytes`, `split`, `trim`, `find`, `replace`, `parse<T> -> Result<T, ParseError>` |
| `std::vec` | `new`, `with_capacity`, `push`, `pop`, `len`, `get`, `iter`, `extend`, `sort_by`, `map`, `filter`, `fold` |
| `std::map` | `new`, `insert`, `get`, `remove`, `contains`, `iter` |
| `std::mem` | `size_of<T>()`, `align_of<T>()` |

Every public item is documented in the compiler's own doc tables, and `zyl doc` generates the reference from them, so the catalogue cannot drift from the code.

---

## 16. Future surface

Explicitly planned, deliberately not v1. Each has a design cost; none is allowed to compromise R1–R15.

| Feature | Notes |
|---|---|
| **Array methods** | `map`, `filter`, `fold`, `sort_by`, `windows`, `chunks`, `iter`. On `[T]` and `[T; N]`, defined in `zyl-std`. |
| **String methods** | `.chars()`, `.bytes()`, `.split()`, `.trim()`, `.parse::<T>()`, `.find()`, `.replace()`. No numeric indexing. |
| **`else if`** | In v1 as an `if` chain. |
| **Objects** | `struct` + `impl` + `trait` + `dyn` already give the object model. A Yashy-style `object` bundling keyword is *not* planned, because it is a second spelling for one construct; revisit if the ergonomics prove it. |
| **Method catalog** | A generated reference of every method on every built-in type, so discovery does not require reading std. |
| **Concurrency** | Structured concurrency (nurseries) as the default; `Send`/`Share` auto traits; no detached spawn without an explicit handle. |
| **Async** | Built on the same ownership rules; no `Pin`, because the borrow checker should handle self-reference. |
| **Effects** | Inferred, printed in docs, enforced only at `strict`/`prove`. Not in v1 signatures. |
| **FFI** | `extern "C"` blocks; a bindgen that emits checkable declarations plus layout probes. |
| **Macros** | Hygienic, syntactic, expansion before parsing. Only if a real need survives v1. |
| **Traits** | Default methods in v1; associated types and const generics after M6. |

---

## 17. Resolved in v0.2

| # | Question | Decision |
|---|---|---|
| 1 | Binding keywords | `let` immutable, `let mut` mutable, `const` compile-time. **L** |
| 2 | `Drop` | Yes. RAII is the only release path for owned values; no `defer`. **L** |
| 3 | Trait default methods | Yes. **L** |
| 4 | Operator overloading | Closed trait set only: `Add`, `Sub`, `Mul`, `Div`, `Rem`, `Neg`, `Eq`, `Ord`, `Index`, `IndexMut`. No `Deref`. **L** |
| 5 | Tuples | Kept, arity ≥ 2; `()` is unit. **L** |
| 6 | Panic | Rust-like: unwinds the thread, runs `Drop`, terminates; not catchable; aborts across FFI; `main -> Result` is the recoverable exit. **L** |
| 7 | Contract fragment | Rust-like pragmatism: runtime checks by default; static discharge only at `prove`, over a small decidable fragment. **L** |
| 8 | Manifest | `zyl.toml` + `zyl.lock`; content-addressed cache; no build scripts. **L** |
| 9 | `@level` scope | Both module and item; items may tighten, never loosen. **L** |
| 10 | First slice | Defined below. **L** |

### M1–M3 vertical slice

The smallest program family that exercises the whole pipeline without touching traits, generics, arenas, or `unsafe`:

- functions and recursion; `main -> Result<(), E>`
- `let` / `let mut` / `const`; every primitive except the width types
- checked arithmetic, comparisons, `&&` / `||`
- `if` / `else if` / `else`, `while`, `loop`, `match` on enums
- `struct`, `enum`, inherent `impl`
- `Result`, `Option`, `?` (same error type)
- `print`
- `&str` and `&[T]` as parameters only — no user-defined borrows until M5

Target programs: an expression evaluator, a line/word counter, and a JSON tokenizer. If all three run identically under the interpreter and under `zyl build`, M3 is done.

---

## 18. Still open

Genuinely undecided; each needs its own argument.

1. Borrow-checker algorithm (NLL-style vs a simpler region analysis) and the wording of "restructure this" errors.
2. How `Drop` interacts with arena-owned values that are also `Drop`-typed.
3. Whether same-type `?` survives contact with real code, or needs an explicit `map_err` sugar.
4. Trait-object safety rules (`dyn`), and whether it lands with traits or after them.
5. Which `Display`-like trait the runtime uses to print a `Result` error from `main`.
6. Concurrency primitives and the nursery API.
7. FFI bindgen scope and layout probing.
8. Associated types and const generics: before or after the borrow checker.
9. The M0 example corpus (the 20 programs the formatter round-trips).
10. Edition policy: how `edition = "2027"` interacts with R13 and the formatter.
