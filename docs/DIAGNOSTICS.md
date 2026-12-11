# Diagnostic contract

A diagnostic is a data structure that a renderer turns into a paragraph. The
same data feeds the terminal, `--json`, the LSP, CI and any agent consuming the
compiler. This page is the contract; changing it is a schema revision.

## Human form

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

Four parts, in order: what you wrote, what was expected, why, and the smallest
repair. One root cause produces one primary error. No cascades.

## JSON form

One diagnostic is one line, one JSON object, no pretty printing:

```json
{"code":"E0001","severity":"error","message":"unexpected token `}`","primary":{"span":{"file":"broken.zyl","start":0,"end":1},"message":"this build has no parser yet"},"secondary":[],"help":"the parser arrives in Phase 2; until then only an empty file is accepted","fix":null,"schema":1}
```

Field order is fixed as shown. Consumers must not depend on whitespace, but may
depend on the names, types and meaning below.

| Field | Type | Meaning |
|---|---|---|
| `code` | string | Stable code, e.g. `E0001`. Never renumbered. |
| `severity` | `"error" \| "warning" \| "note"` | How the driver should treat it. |
| `message` | string | One sentence, no internal names. |
| `primary` | label | The smallest span responsible for the diagnostic. |
| `secondary` | label[] | Supporting spans, usually the origin of a value or borrow. |
| `help` | string \| null | What to do, when a fix cannot be expressed as an edit. |
| `fix` | fix \| null | The smallest structured repair. |

A **label** is `{ "span": span, "message": string }`.

A **span** is `{ "file": string, "start": integer, "end": integer }`:

- `file` is the path the compiler was given, not a canonicalised absolute path.
- `start` and `end` are zero-based UTF-8 **byte** offsets, half-open: `start <= offset < end`.
- `start == end` is an insertion point.
- Human columns are one-based and are computed from `SourceMap`, never from text
  arithmetic in a renderer.

A **fix** is `{ "description": string, "edits": edit[] }`. An **edit** is
`{ "span": span, "expected": string, "expected_hash": string, "replacement": string }`.
`expected` is the text currently at the span (empty for an insertion) and
`expected_hash` is its FNV-1a 64-bit hash as 16 hex digits: a fix applier
validates both before writing, so a file changed since the check is refused,
never corrupted. Applying every edit yields the smallest repair the compiler
knows. Edits do not overlap.

### Schema version

Every diagnostic object ends with `"schema": 1`. Changes to this form are
additive-only within a schema version; a breaking change bumps the version
and is recorded here with a migration note.

## Code space

| Range | Area | Phase |
|---|---|---|
| `E0xxx` | Lexing, parsing | 2 |
| `E1xxx` | Names, scope, visibility | 3 |
| `E2xxx` | Types, inference | 3 |
| `E3xxx` | Traits, generics, coherence | 6 |
| `E4xxx` | Ownership, borrows, lifetimes | 5 |
| `E5xxx` | `unsafe`, FFI | 7 |
| `E6xxx` | Contracts, refinement | 8 |
| `E7xxx` | Modules, packages, build | 3, 11 |
| `E8xxx` | Patterns, exhaustiveness | 3 |

`E0001` is the first reserved code: an unexpected token or end of file. New
codes are appended to their range; a code is never reused for a different
cause.

### Lexical codes

The lexer reports one of these per mistake. Every one of them keeps the bytes
in the token stream, so the tree remains lossless and `zyl fmt` can still run.

| Code | Cause |
|---|---|
| `E0001` | Unexpected token or end of file (parser). |
| `E0002` | A character that starts no token, outside any literal or comment. |
| `E0003` | A string literal is not closed before the end of its line or the file. |
| `E0004` | A character literal is not closed. |
| `E0005` | A block comment is not closed; block comments nest. |
| `E0006` | A numeric literal has no digits, or a `_` is not between digits. |
| `E0007` | An escape sequence the language does not define. |
| `E0008` | A `\u{...}` escape is malformed or not a Unicode scalar value. |
| `E0009` | A non-ASCII character appears in an identifier (rule R14). |
| `E0010` | A digit is not valid in the literal's base, for example `0b102`. |
| `E0011` | A string interpolation `${` is not closed. |
| `E0012` | A character literal does not contain exactly one character. |
| `E0013` | A raw string literal is not closed. |

### Development-only codes

| Code | Cause |
|---|---|
| `E0000` | A construct the parser accepts but semantics does not yet implement. Development-only; not part of the released code space (currently unused). |

### Name codes (E1xxx)

| Code | Cause |
|---|---|
| `E1002` | Unknown name (suggestion and rename fix when a near name exists). |
| `E1003` | Item is private to its defining module. |
| `E1004` | A prelude name (`Option`, `Result`, `Vec`, `Map`, `Range`) is redefined. |
| `E1005` | Duplicate definition in one module (no overloading, R4). |
| `E1006` | Shadowing in the same block (R6). |

### Type codes (E2xxx)

| Code | Cause |
|---|---|
| `E2001` | Integer/float literal out of range for its context type; both bounds are in the message (R3). |
| `E2002` | Operator operands have different types, or the operator is undefined for them; a numeric mismatch carries an `as`-cast fix (R1). |
| `E2003` | A block ends with `;` so it yields `()`, where a value was expected; the fix deletes the `;`. |
| `E2004` | Missing explicit return type (R15). |
| `E2005` | `?` on a non-`Result`/`Option`, or error type differs from the enclosing function's. |
| `E2006` | Wrong number of call arguments (R5). |
| `E2007` | Condition (or guard, or `&&`/`||` operand) is not `bool` (R2). |
| `E2008` | Assignment to an immutable binding. |
| `E2009` | Type mismatch: expected one type, found another (annotations, arguments, returns, fields, casts). |
| `E2010` | Expression is not callable. |
| `E2011` | Unknown field, or a field set twice in a struct literal. |
| `E2012` | Struct literal is missing a field (and has no `..` spread). |
| `E2013` | Wrong number of generic type arguments. |
| `E2014` | Array length is not a constant literal. |
| `E2015` | Unsized `[T]` used anywhere but behind a reference. |
| `E2016` | `main` does not return `()` or `Result<(), E>` with `E: Error`. |
| `E2017` | `break`/`continue` outside a loop, or `break <value>` outside `loop`. |
| `E2019` | No inherent or trait method with that name on the receiver type. |
| `E2021` | Type cannot be indexed (including `str`, per R10). |

### Trait and generic codes (E3xxx)

| Code | Cause |
|---|---|
| `E3001` | Orphan implementation: neither the trait nor the self type is defined in this crate. |
| `E3002` | Conflicting implementations of one trait for one type (both impl spans shown). |
| `E3003` | A required trait method is not implemented. |
| `E3004` | A method is implemented that the trait does not declare. |
| `E3005` | An impl method's signature disagrees with the trait's declaration. |
| `E3006` | A method name is provided by more than one implemented trait for the receiver. |
| `E3007` | `impl` was followed by something that is not a trait. |
| `E3008` | A blanket impl (`impl<T> Trait for T`), or a trait implemented without its supertrait. |
| `E3009` | A supertrait name does not resolve to a trait. |
| `E3010` | Monomorphization exceeded the instance cap (100k per crate); a recursive instantiation grows the type each cycle. The message names the function and its type arguments; compilation stops instead of hanging. |
| `E3011` | A declared type parameter is used by no field or signature. |
| `E3012` | A trait declares the same method twice. |
| `E3013` | A type argument does not satisfy a declared bound. |
| `E3014` | A bound names something that is not a trait. |
| `E3015` | A required associated type is not defined by the impl. |
| `E3016` | An associated type is defined that no trait declares (or it sits in an inherent impl). |
| `E3017` | An associated type is declared or defined twice. |
| `E3018` | A trait used as `dyn` is not object-safe (the offending method is named). |
| `E3019` | `dyn` was followed by a non-trait, or by more than one trait. |
| `E3020` | An associated-type projection `T::Item` does not resolve: no bound/impl trait declares it, it is ambiguous, or no implementation exists for a concrete base. |

### Ownership codes (E4xxx)

| Code | Cause |
|---|---|
| `E4001` | Use of a moved value (move and use spans both shown). |
| `E4002` | Use before initialization on some path. Reserved/defensive: `let` requires an initialiser (R7 is enforced as E0001), so source code cannot leave a user local uninitialized; the borrow checker still reports this for malformed/partial MIR paths. |
| `E4003` | Mutable borrow (or mutation) while a shared/mutable borrow is still live. |
| `E4004` | Shared borrow while a mutable borrow is live. |
| `E4005` | Move out of borrowed content. |
| `E4006` | Returning a borrow of a local value. |

Messages in this range never suggest writing an annotation; they propose a
restructuring (split the borrow, copy, pass a borrow, take ownership).

### Arena codes (E4xxx, continued)

| Code | Cause |
|---|---|
| `E4007` | An arena value escapes its block by reference (copy with `to_owned()`/`into_owned()`). |
| `E4008` | An arena value is freed individually; the block owns it. Reserved: no per-value free operation exists in the language yet. |
| `E4009` | A type with `Drop` cannot be arena-allocated. |
| `E4010` | `new_in` names an arena that does not enclose the call. |
| `E4011` | A non-`Send` value (e.g. `Rc<T>`, a raw pointer, a nursery) is captured by a spawned thread or sent through a channel. |

### `unsafe` and FFI codes (E5xxx)

| Code | Cause |
|---|---|
| `E5001` | Raw pointer dereference outside `unsafe`. |
| `E5002` | Raw pointer created (or a reference forged) in safe code. |
| `E5003` | Call to an `unsafe fn` outside `unsafe`. |
| `E5004` | `unsafe fn` without a `requires` contract. |
| `E5005` | Call to an `extern` function outside `unsafe`. |
| `E5006` | `transmute` outside `unsafe`. Reserved: `transmute` has no surface syntax yet, so the safe subset cannot express it. |
| `E5007` | An `extern` pointer parameter has no ownership annotation (`borrowed`, `owned`, `out`). |
| `E5008` | An `extern` declaration uses a type that is not FFI-safe. |
| `E5009` | Ownership annotation on a parameter that is not a pointer. |
| `E5010` | An `extern` declaration has a Zyl body (exported C-ABI definitions are not supported yet). |
| `E5011` | `zyl bindgen` cannot represent a C declaration in the restricted subset. |

## Contracts (`E6xxx`)

| Code | Meaning |
|---|---|
| `E6001` | A contract clause is not a `bool` proposition. |
| `E6002` | Unknown `@level(...)` value (expected `check`, `strict` or `prove`). |
| `E6003` | A refinement literal is outside its range, or the refinement declaration is malformed. |
| `E6004` | A contract obligation cannot be discharged at `@level(prove)`; the diagnostic names the clause and the missing fact. |
| `E6005` | Warning: a contract clause is outside the decidable fragment (or the solver ran out of fuel) at `@level(prove)`; it stays runtime-checked rather than unproven. Severity is `warning`, so `--json` distinguishes it from `E6004`. |
| `E6006` | A `@pure` function allocates, prints/performs IO, mutates through a parameter, or can fault (indexing, division by a non-constant, checked arithmetic outside `unchecked`, `?`, unbounded loops, or a call to a non-`pure` function). |

### Module codes (E7xxx)

| Code | Cause |
|---|---|
| `E7001` | A `.zyl` file in a crate layout is not declared by any `mod`. |
| `E7002` | Both `name.zyl` and `name/mod.zyl` exist for one module. |
| `E7003` | Glob import (`import crate::a::*;`). |
| `E7004` | Module file (or crate root) not found / unreadable. |

### Pattern codes (E8xxx)

| Code | Cause |
|---|---|
| `E8001` | Match is not exhaustive; the message names the missing cases (R11). |
| `E8002` | Overlapping unguarded arms. |
| `E8003` | Unreachable arm (covered by an earlier arm). |
| `E8004` | Pattern shape/literals incompatible with the scrutinee type. |
| `E8005` | Warning: a `_` arm on an enum/bool match hides future variants. |

## Invariants

1. **Stable.** A code means one thing forever.
2. **Deterministic.** The same input produces byte-identical human and JSON
   output. No addresses, timings or hash-map iteration order in a message.
3. **One cause.** A later stage does not re-report a span an earlier stage has
   already failed.
4. **No prose parsing.** A consumer never has to read the human form to recover
   a code, a span or an edit.
5. **Additive.** Within schema v1, fields may be added; fields are never
   removed or renamed. A breaking change needs a new schema version.
6. **No colour in the data.** Colour belongs to the human renderer.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Success, including warnings only. |
| `1` | Diagnostics contain at least one error. |
| `2` | Usage error: unknown command, bad flag, missing path. |
| `3` | Internal error: the compiler could not do its job (missing linker, broken LLVM, unreadable toolchain). |

The same table applies to every command.

## Determinism test

`zyl check --json` is run twice on every corpus case; the bytes must match.
`crates/zyl-common/tests/render.rs` also asserts the exact human text, including
the caret line and one-based location.
