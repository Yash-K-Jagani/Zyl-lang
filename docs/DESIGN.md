# Zyl — Design v1.0

> **Status:** approved for implementation. This is the identity authority for Zyl 1.0.
> **1.0 is a milestone, not a freeze.** The roadmap after it is in §19; the tag opens 1.1 planning.
> **Locked** (marked **L**) decisions are part of the language contract; change them deliberately, through a new design revision.
> **Backend:** LLVM with the full optimization pipeline, in-process through its C API. `clang` is allowed, never required; `rust-lld` is the default linker. Users install nothing extra.
> Implementation order and gates live in [`docs/plans/`](plans/).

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
| R9 | Checked arithmetic by default; overflow is a fault, not a wrap. An explicit `unchecked { }` block disables overflow checks in measured hot paths. | A wrong answer that looks like an answer is the worst outcome; speed is opt-in and visible. |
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
arena  as  break  const  continue  crate  dyn  else  enum  extern  false
fn  for  if  impl  import  in  let  loop  match  mod  mut  pub
return  self  Self  static  struct  trait  true  type  unchecked  unsafe  where  while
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
             | ArenaBlock | UncheckedBlock ;

IfExpr       = "if" Expr Block ( "else" ( IfExpr | Block ) )? ;
MatchExpr    = "match" Expr "{" { MatchArm } "}" ;
MatchArm     = Pattern ( "if" Expr )? "=>" Expr "," ;
LoopExpr     = "loop" Block ;
WhileExpr    = "while" Expr Block ;
ForExpr      = "for" Pattern "in" Expr Block ;
Closure      = "|" Params? "|" Expr | "|" Params? "|" Block ;
UnsafeBlock  = "unsafe" Block ;
ArenaBlock   = "arena" Ident Block ;
UncheckedBlock = "unchecked" Block ;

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
- Named-field variants are constructed with struct-literal syntax:
  `Shape::Rect { w: 2.0, h: 3.0 }`, with shorthand `Shape::Rect { w, h }`.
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
- `if let` / `while let` are `match` sugar (**L**).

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

- Signatures follow the Rust shapes: arithmetic takes `self` and `other: Self` by value and returns `Self`; `Eq::eq` and `cmp` borrow; `Ord` is `cmp`-based (`<`/`<=`/`>`/`>=` compare its sign against 0, so `Ord: Eq` holds by construction); `Index<Elem>`/`IndexMut<Elem>` carry the element type as a trait parameter.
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
5. `Drop` runs at scope exit, reverse declaration order, after borrows end. Assigning to a live place also drops the replaced value first (see "Assignment: overwriting a binding").
6. A user type joins the drop path by implementing the prelude `Drop` trait (`fn drop(&mut self) -> ()`). Types without an impl are dropped trivially — except transparent aggregates: `Vec`/`Map`/`ArenaVec` elements, tuple fields, and enum payloads drop with their container. A struct's *fields* do not drop unless the struct itself implements `Drop`. `Drop` types cannot be `Copy` or arena-allocated (R8, `E4009`).

#### Assignment: overwriting a binding (open decision, 2026-12-13)

Before drop-on-assign, assignment never dropped the value it replaced (probed on all three engines): `x = new`, `h.field = new`, `v[i] = new`, and compound assignment leaked the old value (its `Drop` never ran; its heap buffer was never freed). Consequences found in-tree: `HashMap::rehash`'s `self.buckets = fresh` leaked the old bucket buffers (elements are popped out first, so nothing observable dropped late; fixed by phase 2, which drops the replaced field value), and `HashMap::remove` had to bind its discarded key in a block scope to drop it at all.

Options:

- **A. Drop-on-assign (Rust-like).** Before storing, if the target place is initialized, not moved-from, and non-`Copy`, drop the old value. Phased: locals first (one site, `lower_assignment`), then field/index/deref places. `rehash` becomes leak-free with no stdlib change; the `clear()`-then-rebuild idioms are unaffected.
- **B. Keep and document.** Scope-exit stays the only trigger; the block-binding idiom is required wherever a value is deliberately discarded. Silent leaks remain one forgotten `clear()` away.
- **C. Locals only.** Option A restricted to whole-local assignment; field/index overwrites keep leaking.

Decision (2026-12-13): **A, phased. Phases 1–2 landed** — `=` assignment drops the replaced value when its place was not moved-from anywhere in the function (flow-insensitive moved tracking: whole locals via the `moved` set, fields/index/deref via recorded by-value reads, shape-matched ignoring index temporaries) and the type is not `Copy`. That one mechanism settles the sketched questions conservatively: self-assignment `x = x` moves `x` during RHS lowering, so the drop is skipped and the value survives; move-then-reassign (`z = take(z)`) likewise skips; a field moved out earlier (`let y = h.item; h.item = new`) skips because the field place is recorded moved. The same moved set already skips such locals' scope-exit drops (leaking beats double-dropping in v1, unchanged). Panic during RHS: the drop is emitted after RHS lowering, before the store, so a panicking RHS leaves the old value initialized for unwind to drop exactly once. Compound assignment needed no rule of its own: the old value copies out into the operator's by-value `self` and drops with that frame — which exposed and fixed a fallthrough bug where by-value parameters in the outermost scope never dropped at function/closure exit (explicit `return` dropped them; fallthrough did not). Edition compatibility (§19): phases 1–2 landed in-edition because the change is observable only through `Drop` side effects and no previously-legal program becomes illegal.

**Partial-move precision (landed, 2026-12-25).** Drops now inspect the recorded moved subplaces instead of blanket-skipping the root. An untouched place still drops as one whole value (unchanged MIR). A partially moved tuple recurses front-to-back into its still-live non-Copy fields, so `let g = t.0` drops only `t.1` at scope exit and `t = new_tuple` drops only the untouched fields of the replaced tuple. Arrays keep a whole-place drop: for large heap arrays that only frees the buffer, and elements never drop individually. Enums, structs (whose `Drop` cannot run on a partially moved value), containers (`Vec`/`Map`/`ArenaVec`), and `Box` stay conservative and skip the root drop rather than risk a double-drop. The same helper drives scope-exit drops and drop-on-assign in both stage-0 and stage-1 lowerers.

**Pattern ownership (landed, 2026-12-25).** Destructuring `let` initializer temps, `let _` wildcards, match scrutinee temps, enum payload temps (including wildcard and named-field payloads), and match arm bindings are tracked as owned values. By-value enum payload extraction records the moved payload place on its root so tracked roots never drop it twice; wildcard patterns over a projected place move the value into a fresh temp. Match arm scopes emit drops on normal exit, and the scrutinee temp drops at match exit; a failed guard abandons its arm without dropping bindings because a later arm may extract the same payload from the scrutinee (leaking conservatively avoids double-dropping). This closes leaks from `let _ = make()`, destructuring wildcards, unused arm bindings, and wildcard enum payloads without changing drop order for existing fixtures.

**Tuple panic-cleanup parity (landed, 2026-12-26).** Panic unwind in both LLVM emitters now drops the same live tuple fields as normal scope exit, without changing MIR lowering. Tuple locals and parameters register one cleanup entry per cleanup-typed leaf (user-`Drop` ADT, `Vec`/`Map`/`ArenaVec`, or large heap array) at the leaf's GEP field address, recursively through nested tuples and in reverse leaf order so LIFO unwind drops fields front-to-back. Whole tuple moves/consumptions and `drop` on a tuple root remove every leaf entry; non-Copy field moves and `drop` projections remove exactly the entries under the moved field path, keeping sibling leaves live; large-array element moves retain the buffer cleanup entry so unwind frees the buffer. The interpreter mirrors this by clearing moved tuple fields and recursively dropping live tuple fields during frame unwind. Enum/`Box`/container panic-cleanup gaps, plain struct fields without `Drop`, and `if let`/`while let` deferred bindings remain out of scope.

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

### The `unchecked` block

```zyl
unchecked {
    sum = sum + term;   // no overflow check here
}
```

`unchecked` is a fourth, narrower opt-out: it removes integer overflow checks inside the block and nothing else. It does not permit raw pointers, does not remove bounds checks, and does not weaken the borrow checker. It exists so a measured hot loop can reach C-level arithmetic cost without `unsafe`. Every use is visible in the source, in review, and in `zyl explain`.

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
- linear integer comparisons over parameters and `result`
  (nonlinear terms, calls and field accesses are opaque atoms:
  identical texts share one, different ones are unrelated)
- float *comparisons* over variables/atoms and literals that are
  exactly representable as `f64` (dyadic rationals such as `0.5`),
  including affine arithmetic (`+`, `-`, `*`/`/` by constants) for
  non-strict goals only — strict/equality float goals over arithmetic
  stay runtime-checked, since rounding can flip them
- branch-sensitive `ensures`: an `if`/`else` or literal-pattern
  `match` tail is proved per arm under the branch condition (or its
  negation for later arms)
- call-site discharge for generic callees as well as monomorphic ones

Anything outside the fragment is a runtime check, never an error at `check` or `strict`. At `prove`, a clause the hypotheses refute is `E6004` naming the obligation and remedy (strengthen `requires`, add an `invariant`, or drop to `strict`); a clause outside the fragment or beyond solver fuel stays runtime-checked and is reported as the `E6005` warning, visible as `severity: "warning"` in `--json`.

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
- **Registry.** `zyl registry publish <dir> --key <seed>` writes a per-version index signed with Ed25519 (`zyl-registry-index 1`) carrying a SHA-256 and size for every file. `zyl registry serve <dir>` exposes `GET /index/<name>/<version>`, `GET /files/<name>/<version>/<path>`, `GET /versions/<name>` and `GET /health`; `zyl registry yank <name@version>` writes a marker and the server answers `410` while retaining the bytes, so versions are immutable and never deleted. `zyl add name@version` with `ZYL_REGISTRY_URL` fetches the index, verifies its signature, verifies every file hash, and installs into `.zyl/registry/<name>/<version>`. Trust is pinned: `ZYL_TRUSTED_KEYS` or `.zyl/trusted_keys` when configured, otherwise the first-use key is recorded in `.zyl/registry_keys/<name>`. Plain HTTP is intentional — signatures carry trust, and a public deployment sits behind a TLS reverse proxy.

---

## 12. Diagnostics

Every diagnostic is a data structure first and a paragraph second.

```text
error[E4003]: cannot borrow `text` as mutable because it is already borrowed as shared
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

1. **Stable code.** Never renumbered. Docs are generated from codes. `zyl explain E4003`.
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

Machine-readable output is a first-class surface, not an afterthought: `zyl check --json` ships with the first driver, the schema is versioned and additive, and every later verb answers in the same shape. The broader query and LSP surface arrives in Phase 10. The contract is [`DIAGNOSTICS.md`](DIAGNOSTICS.md).

---

## 13. Compiler architecture

One crate per pipeline stage, so each stage is testable alone. The organisation mirrors the language's own module rule: a stage owns one job and one fact.

| Crate | Job |
|---|---|
| `zyl-common` | `Span`, `SourceMap`, `Diagnostic`, rendering |
| `zyl-lexer` | bytes → tokens with spans |
| `zyl-parser` | tokens → lossless AST, with error recovery |
| `zyl-sema` | name resolution, types, inference, exhaustiveness |
| `zyl-hir` | the typed tree the verifier and back ends consume |
| `zyl-mir` | desugared, monomorphized core IR |
| `zyl-borrow` | ownership, moves, borrow checking, `Drop` insertion |
| `zyl-verify` | contracts, refinement, arena escape |
| `zyl-interp` | MIR interpreter — the differential oracle, not the default engine |
| `zyl-codegen` | MIR → LLVM IR (C API) → object file, and the ORC JIT session |
| `zyl-runtime` | Rust `staticlib`: entry, panic, allocator, print |
| `zyl-stdlib` | standard library, written in Zyl |
| `zyl-driver` | CLI, pipeline, module loader, linker |
| `zyl-fmt` | canonical formatter |
| `zyl-lsp` | language server |
| `zyl-manifest` | `zyl.toml`, lockfile, local store |
| `zyl-cache` | content-addressed cache for objects and diagnostics |
| `zyl-query` | memoised, parallel front end |
| `zyl-sdk` | structured library surface for editors and agents |
| `zyl-bench` | benchmark harness and CI gates |

Pipeline:

```
source → lexer → AST → sema → HIR → MIR → (LLVM ORC JIT  → run)
                                  │   └→ LLVM object → rust-lld → binary
                                  │
                                  └→ interp (test oracle)
                                  ↑
                             borrow / verify
```

### Backend decision

**Native target: LLVM, called in-process through its C API (a thin in-tree binding, not an external process), running LLVM's full optimization pipeline. `clang` is allowed; `rust-lld` is the default linker.**

No `clang` is *required*. No LLVM *installation* for users. No C compiler is needed to build or run a Zyl program.

- `zyl-codegen` lowers MIR to LLVM IR with the C API, then either hands it to `LLVMOrcCreateLLJIT` for `zyl run` or to the target machine to emit an object file. There is no textual IR round trip and no external optimizer.
- **Optimization levels.** `-O0` for `zyl run`, `zyl test` and debug builds; `default<O2>` for `zyl build`; `--release` selects `default<O3>` plus cross-crate LTO, so generic and trait-object code inlines across module boundaries.
- **`clang` is permitted, never required.** It is used when present for sanitizer and coverage builds (ASan, UBSan, TSan have no other driver), for PGO profile merging when `llvm-profdata` is absent, and as an optional linker driver. The default path — in-process LLVM plus `rust-lld` — must work with `clang` absent or broken.
- **Windows linking without a C compiler.** `ZYL_LINKER=auto|gcc|gnu-lld|msvc` selects the driver. The `gnu-lld` path runs `rust-lld -flavor gnu` with the Rust toolchain's `self-contained` CRT (`crt2.o`, MinGW import libraries; override with `ZYL_CRT_DIR`), passing `-m i386pep` for x86-64 COFF and `mainCRTStartup` as the entry; the `msvc` path uses `rust-lld -flavor link` with MSVC/Windows SDK libraries found through `vswhere` or `LIB`, targets `x86_64-pc-windows-msvc` even from a GNU-built driver, and requires a runtime archive built by the MSVC toolchain (`zyl_runtime.lib`, `cargo +stable-x86_64-pc-windows-msvc build -p zyl-runtime --features crt-main`). Verified on Windows: `ZYL_LINKER=gnu-lld zyl build hello.zyl` and `ZYL_LINKER=msvc` (with the MSVC runtime) both link and run with no gcc on the link line. `auto` still prefers gcc when one is installed.
- **PGO.** `zyl build --pgo-generate[=<path>]` instruments block entries with atomic counters dumped at exit (`<fn>#<block> <count>` lines; default `default.profdata`); `--pgo=<path>` attaches them as `!prof` branch weights (a missing profile is a hard error). The format is Zyl's own because LLVM's C API exposes no InstrProf surface. BOLT is a post-1.0 experiment, not a 1.0 gate.
- **Allocator.** The runtime ships a fast allocator (mimalloc) behind `std::alloc`, swappable at build time. `Vec` growth and string building are the hot paths the benchmark suite watches.
- **Runtime target: Rust-class.** On the twelve-program benchmark suite, geometric mean **≤ 1.05× Rust and ≤ 1.15× C** at `-O3` + LTO, with checked arithmetic on. A benchmark that needs `unchecked` to hit the number is reported with and without it.
- **Compile-speed target (re-scoped from 1.0 measurements).** On the 56k-line / 8,000-function synthetic workspace, `zyl check` measures 1.58s cold and 0.43s after a one-body edit in release (5.3s and 1.3s debug), with the on-disk body cache. The cache covers every non-`std` file in a crate: all module skeletons must match a stored entry, a signature change anywhere forces a cold run, and a body-only edit in any module is rechecked on the warm path. Load+parse alone is 85–103ms in release and one-shot process start is 85–110ms on the reference Windows machine, so the original edit→diagnostic p50 ≤ 50ms / p95 ≤ 150ms target is unreachable for a one-shot CLI at this size: the floor is already above 150ms before any analysis. The gate is now warm ≤ 1s p50 and cold ≤ 2s at 56k lines, printed by `scripts/bench.ps1 --feedback-only`; the 50ms target is met by the resident LSP's owned incremental splice, which re-parses only the edited item (1.9ms), reuses the skeleton hash and body-pair set, and measures 40ms edit→diagnostics / 38ms hover in release at 926 KB / 8,000 functions. Release codegen of 100k lines stays ≤ 10s.
- **Checked arithmetic.** `llvm.*.with.overflow` intrinsics; LLVM removes the check when it proves the range. For measured hot loops, an explicit `unchecked { ... }` block disables overflow checks only — not bounds checks, not memory safety — and is visible in review and in `zyl explain`.
- **LLVM delivery.** The compiler bundles the LLVM-C shared library; users do not install LLVM. Building the compiler from source requires LLVM development libraries; the build finds them through `ZYL_LLVM_DIR`, `ZYL_LLVM_CONFIG`, the legacy `LLVM_SYS_<n>_PREFIX`, or a standard install location. The binding is in-tree because Windows LLVM distributions ship no `llvm-config`, so a `llvm-config`-dependent wrapper cannot build there.
- **Version pinning.** One LLVM major version, recorded in a checked-in `LLVM_VERSION` file (1.0 targets 23.x). Minor and patch releases within that major are accepted, because the C ABI moves only between majors. Bumping the major is a deliberate commit with a conformance and benchmark run, never a floating dependency.
- **Determinism.** The target triple is fixed by the compile target; the CPU defaults to the triple's baseline, never `native`, so two machines produce the same object. `--target-cpu=native` is an explicit opt-in flag.
- **Debug info.** DWARF on Linux, PDB on Windows, from LLVM; every instruction carries a `DILocation` so a panic points at a source line.

**Differential rule.** The interpreter and the JIT consume the same MIR and must agree on every corpus program. Any disagreement is a codegen bug until proven otherwise. Phase 4 ships both, which is what makes that rule enforceable.

**Performance is a gate, not a phase.** `zyl-bench` compares against equivalent Rust and C programs, run with `hyperfine` on pinned cores on both operating systems. A change that regresses the geomean by more than 5% fails CI, and the row is recorded in the phase notes.

---

## 14. Phases

The implementation is thirteen phases with one gate each. The index is [`docs/plans/2026-12-09-zyl-1.0-master-plan.md`](plans/2026-12-09-zyl-1.0-master-plan.md); the rules are in [`docs/plans/README.md`](plans/README.md).

| # | Phase | Outcome | Gate | ~wks |
|---|---|---|---|---|
| 1 | Foundation and feedback | workspace, diagnostic spine, driver skeleton, test harness, CI | `zyl doctor`; 100 diagnostic tests < 2 s; malformed input never panics | 4 |
| 2 | Front end | lexer, lossless parser with recovery, `zyl fmt` | 20-program corpus round-trips byte-for-byte | 6 |
| 3 | Semantics | names, modules, types, inference, exhaustiveness | type-error corpus precise; zero cascades | 8 |
| 4 | Execution | MIR, LLVM codegen/JIT, interpreter oracle, `rust-lld` link, benchmark suite | run/build/interp agree on three programs; bench suite within budget on both OSes | 8 |
| 5 | Ownership | moves, `Drop`, NLL borrow checker, lifetime inference | leak/double-free/use-after-move rejected; no annotation ever demanded | 12 |
| 6 | Generics | traits, bounds, coherence, `dyn`, operator traits | generic container + trait object + operator impl | 8 |
| 7 | Unsafe and FFI | arena, raw pointers, `unsafe`, `extern "C"`, bindgen | a program calls a C library through generated declarations | 8 |
| 8 | Contracts | `requires` / `ensures` / `invariant`, `@level`, verifier | `prove` module discharges its contracts | 6 |
| 9 | Standard library | collections, text, JSON, IO, generated catalogue | stdlib passes its own tests; catalogue generated | 8 |
| 10 | Tooling and machine surface | LSP, `zyl query`, JSON diagnostics, structured fixes, `zyl doc` | a seeded bug is located and fixed through JSON only | 6 |
| 11 | Packages | manifest, lock, cache, registry, SBOM, reproducible builds | publish → add → build; byte-identical rebuild | 6 |
| 12 | Concurrency | threads, `Mutex`, channels, `Send`/`Share`, nurseries | race corpus clean; safe code has no data races | 6 |
| 13 | Release | hardening, never-panics, fuzz, conformance, book, 1.0 | every gate green on both OSes; perf budgets met with published numbers; 1.0 tagged | 8 |

**Why this order.** Feedback before anything else, because every later phase is developed on that loop. Front end before semantics so errors have spans and the formatter can become a test oracle. Semantics before execution so the interpreter runs a *checked* program, not a guess. Ownership immediately after execution, before traits, because generic code multiplies every borrow bug. Generics before unsafe, because FFI needs generics for slices and callbacks. Contracts after unsafe, because the verifier must see raw pointers before it can reason about them. Stdlib after the language is stable enough that the stdlib is not rewritten. Tooling before packages, because the package manager is built on the same JSON surface. Concurrency last of the language features, because `Send`/`Share` are auto traits and need the full type system. Release last because it is a check on a language that has stopped moving.

---

## 15. Standard library, v1 minimum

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

## 16. Planned surface

What ships in 1.0 and what waits. Each item has a design cost; none is allowed to compromise R1–R15.

| Feature | When | Notes |
|---|---|---|
| **`else if`** | 1.0 (Phase 2) | An `if` chain. |
| **Array methods** | 1.0 (Phase 9) | `map`, `filter`, `fold`, `sort_by`, `windows`, `chunks`, `iter` on `[T]` and `[T; N]`. |
| **String methods** | 1.0 (Phase 9) | `chars`, `bytes`, `split`, `trim`, `find`, `replace`, `parse<T>`. No numeric indexing. |
| **Method catalog** | 1.0 (Phase 9) | Generated from doc tables, so discovery does not require reading source. |
| **Traits** | 1.0 (Phase 6) | Default methods, associated types, coherence, `dyn`. |
| **Operator traits** | 1.0 (Phase 6) | The closed set in §7; no `Deref`. |
| **Arena tier** | 1.0 (Phase 7) | Bulk-free data with no destructor. |
| **FFI** | 1.0 (Phase 7) | `extern "C"`, a bindgen for a restricted header subset, layout probes. |
| **Contracts** | 1.0 (Phase 8) | Runtime checks by default; static discharge at `prove`. |
| **Packages** | 1.0 (Phase 11) | Manifest, lock, cache, SBOM, reproducible builds. |
| **Performance** | 1.0 (Phase 4) | `-O2`/`-O3`, LTO, PGO, fast allocator, `unchecked { }` for measured hot loops. |
| **Concurrency** | 1.0 (Phase 12) | Threads, `Mutex`, channels, `Send`/`Share`, nurseries. No detached spawn. |
| **Objects** | n/a | `struct` + `impl` + `trait` + `dyn` is the object model. A bundling `object` keyword is not planned: it is a second spelling for one construct. |
| **Async** | post-1.0 | Built on the same ownership rules; no `Pin`. |
| **Effects** | post-1.0 | Inferred, printed in docs, enforced only at `strict`/`prove`. |
| **Macros** | post-1.0, if ever | Hygienic and syntactic only. |
| **Const generics** | post-1.0 | Fixed arrays only in 1.0. |

---

## 17. Interview decisions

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

### The first slice (Phases 1–4)

The smallest program family that exercises the whole pipeline without touching traits, generics, arenas, or `unsafe`:

- functions and recursion; `main -> Result<(), E>`
- `let` / `let mut` / `const`; every primitive except the width types
- checked arithmetic, comparisons, `&&` / `||`
- `if` / `else if` / `else`, `while`, `loop`, `match` on enums
- `struct`, `enum`, inherent `impl`
- `Result`, `Option`, `?` (same error type)
- `print`
- `&str` and `&[T]` as parameters only — no user-defined borrows until Phase 5

Target programs: an expression evaluator, a line/word counter, and a JSON tokenizer. If all three run identically under the interpreter and under `zyl build`, Phase 4 is done.

---

## 18. Resolved for v1.0

These were open in the interview; v1.0 closes them along Rust's lines, adjusted where Zyl's identity differs.

1. **Borrow checker.** NLL-style, two-phase borrows, region inference at MIR. A borrow that cannot be expressed asks the programmer to restructure (split the borrow, take an index, take ownership); it never asks for a lifetime. `zyl explain E4xxx` enjoys a worked example for each shape.
2. **`Drop` and arenas.** Arena-allocated types must not implement `Drop`. An arena is for data with no destructor, so its exit is O(1) and true. Allocating a `Drop` type in an arena is `E4xxx` at the allocation, with the fix "move it out of the arena or remove `Drop`".
3. **Same-type `?`.** Kept. `?` never converts. Application code defines one `AppError` and converts at the boundary with `map_err`. If this proves painful on real code, the revision is an explicit `.or(AppError::X)?`, not an implicit `From`.
4. **`dyn` object safety.** A trait is object-safe when it has no generic methods, no associated functions returning `Self`, and no `where Self: Sized` requirement on a used method. `dyn` ships with traits in Phase 6, not after.
5. **Printing a `main` error.** The prelude trait is `Error { fn message(self) -> string }`. `fn main() -> Result<(), E>` requires `E: Error`; the runtime prints `message()` and exits non-zero. No `Debug`-only fallback.
6. **Concurrency.** Phase 12: OS threads, `Mutex`, `RwLock`, channels, and `Send`/`Share` as auto traits. Structured concurrency (a nursery owning its children) is the only spawn form. No detached spawn. No async in 1.0.
7. **FFI.** `extern "C"` blocks with generated declarations (`zyl bindgen`), layout probes for every struct that crosses the boundary, and an explicit ownership annotation on every pointer parameter. No implicit transfer.
8. **Associated types and const generics.** Associated types in Phase 6. Const generics only for fixed arrays in 1.0; general const generics are post-1.0.
9. **Corpus.** Twenty programs, one per feature family, defined in [`docs/plans/2026-12-09-phase-02-frontend.md`](plans/2026-12-09-phase-02-frontend.md). The formatter must round-trip all twenty byte-for-byte.
10. **Editions.** 1.0 has exactly one edition, `2027`. Editions are additive; the formatter never changes meaning; `zyl fmt --edition` is the only migration tool. A new edition requires a design revision, not a patch.

---

## 19. After 1.0

1.0 is the first stability milestone, not the end of the language. The next slices, in order: **1.1** async and effects; **1.2** macros; **1.3** const generics beyond fixed arrays and specialization; **1.4** self-hosting (the compiler written in Zyl); **1.5** a signed package ecosystem at scale; **2.0** distributed and embedded profiles. Compiler-internal workstreams run alongside: MIR range analysis for checked-arithmetic elision is designed in [`plans/2026-12-13-range-analysis.md`](plans/2026-12-13-range-analysis.md); 1.1 async/effects (structured, eager tasks under nursery ownership, no `Pin`) is designed in [`plans/2026-12-13-async-effects.md`](plans/2026-12-13-async-effects.md).

Everything after 1.0 is additive within an edition. A change that breaks code waits for a new edition and a design revision. The full table, with reasons, is in the master plan under "After 1.0".
