# Phase 2 — Front End

**Goal:** Turn bytes into a lossless syntax tree, recover from malformed input without panicking, and print a canonical form.

**Outcome:** A lexer with byte spans, a lossless parser for the entire grammar in the design, error recovery that produces one diagnostic per mistake, and `zyl fmt` that round-trips the twenty-program corpus byte-for-byte.

**Time:** ~6 weeks.
**Depends on:** Phase 1 gate.
**Spec:** [`../DESIGN.md`](../DESIGN.md) §3, §4, §5, §6, §12, R13, R14.

## Why this phase

The formatter is the first test oracle: if `parse(fmt(parse(src)))` equals `parse(src)`, the surface syntax is unambiguous enough to build on. Every later phase uses this corpus. The parser must accept the *whole* grammar here, including traits, generics, `unsafe`, and contracts, even though semantics arrive later, so the syntax is frozen before it is buried under type checking.

## Starting point

Phase 1: diagnostic spine, driver skeleton, corpus harness. No tokens, no tree, no formatter.

## The twenty-program corpus

One program per feature family. Parsing is required for all twenty; type checking is not.

| # | Family | Exercises |
|---|---|---|
| 1 | hello | `fn main`, string literal, `print` |
| 2 | arithmetic | all operators, precedence, checked forms, casts |
| 3 | bindings | `let`, `let mut`, `const`, `+=`, no-uninitialized |
| 4 | control | `if` / `else if` / `else`, `while`, `loop`, `break`, `continue` |
| 5 | match | enum patterns, guards, ranges, wildcard, binding |
| 6 | structs | named fields, defaults, spread, method call |
| 7 | enums | positional and named variants, `match` |
| 8 | impl | inherent methods, `self`, `&mut self` |
| 9 | traits | trait decl, default method, `impl Trait for T` |
| 10 | generics | generic fn, generic struct, bounds, `where` |
| 11 | dyn | `dyn Trait`, trait object call |
| 12 | borrows | `&`, `&mut`, slices, returned borrow |
| 13 | arena | `arena` block, `new_in`, `to_owned` |
| 14 | unsafe | `unsafe fn`, raw pointer, `requires` contract |
| 15 | errors | `Result`, `Option`, `?`, `match` on both |
| 16 | contracts | `requires`, `ensures`, `invariant`, `@level` |
| 17 | modules | `mod`, `pub`, `import`, `crate::` path |
| 18 | strings | interpolation, raw string, byte string, escapes |
| 19 | closures | `|x| expr`, `|x| { }`, capture |
| 20 | operators | `impl Add`, `impl Eq`, `impl Index` |

## Deliverables

### Task 1: Lexer

**Files:**
- Create: `crates/zyl-lexer/src/{lib,token,lexer,literal}.rs`
- Test: `crates/zyl-lexer/tests/lex.rs`

**Interfaces:**
```rust
pub fn lex(source: &str, file: FileId) -> (Vec<Token>, Vec<Diagnostic>);
pub struct Token { pub kind: TokenKind, pub span: Span }
```

- [x] **Step 1:** Failing test: `lex("let x: int = 1;")` yields the exact token sequence with spans.
- [x] **Step 2:** Keywords, primitives, identifiers (ASCII only), punctuation. Longest-match for `::`, `->`, `=>`, `..=`, `..`, `&&`, `||`.
- [x] **Step 3:** Literals: decimal/hex/bin/oct with `_`, floats, chars with escapes, strings with `${}` sections, raw strings, byte strings. Unterminated forms produce one diagnostic and recover at the next delimiter.
- [x] **Step 4:** Comments: `//`, nestable `/* */`, `///` doc. The lexer classifies a doc comment; attaching it to the next item is the parser's job (Task 3).
- [x] **Step 5:** Property test: for random ASCII, `lex` never panics and every token span is within the source.
- [x] **Step 6:** Commit.

**Status 2026-12-09:** landed. The lexer emits an interpolated string as
one `Str` token, scanning `${...}` with nested braces, strings, characters
and comments to find the string's true end. The parser decomposes it into
an `InterpolatedString` node (Task 3, completed 2026-12-12): the token is
spliced in place into chunk tokens and re-lexed expression tokens with
rebased spans, partitioning the original span. Tests:
15, including 100-file losslessness, every prefix of every corpus file, and
3000 random ASCII/Unicode inputs span-checked.

### Task 2: Lossless syntax tree

**Files:**
- Create: `crates/zyl-parser/src/{tree,node,builder}.rs`

**Interfaces:**
- A green tree that keeps every token, including whitespace trivia, so the formatter can reproduce comments and blank lines.
- Typed accessors over the green tree for parser tests.

- [x] **Step 1:** Failing test: parse `fn f() {}` and assert the tree's text equals the input.
- [x] **Step 2:** Implement rowan-style green/red trees or an equivalent arena. Every token is present.
- [x] **Step 3:** Assert `node.text() == source` for every corpus file, even malformed ones.
- [x] **Step 4:** Commit.

### Task 3: Parser and precedence

**Files:**
- Create: `crates/zyl-parser/src/{lib,item,ty,expr,pat,stmt,prec}.rs`
- Test: `crates/zyl-parser/tests/parse.rs`

**Interfaces:**
- `parse(source: &str, file: FileId) -> (Tree, Vec<Diagnostic>)`
- Precedence table in one place, matching the design: `||` < `&&` < `|` < `^` < `&` < equality < comparison < shift < `+ -` < `* / %`.

- [x] **Step 1:** Failing tests for one item of each kind: `fn`, `struct`, `enum`, `trait`, `impl`, `type`, `mod`, `import`, `const`.
- [x] **Step 2:** Types: paths, generics, references, arrays, slices, tuples, `dyn`, `()`.
- [x] **Step 3:** Expressions: blocks, `if`/`else if`, `match`, `loop`, `while`, `for`, closures, calls, field, index, paths, unary, binary, `unsafe` and `arena` blocks, `return`/`break`/`continue` with labels.
- [x] **Step 4:** Patterns: literals, ranges, paths, tuples, structs, `_`, bindings, `|` alternatives, `@` bindings.
- [x] **Step 5:** Assert `Vec<i32>` parses as a type and `a < b` parses as a comparison. There is no turbofish, so this must be unambiguous without lookahead heuristics.
- [x] **Step 6:** Commit.

### Task 4: Error recovery

**Files:**
- Modify: `crates/zyl-parser/src/*`
- Test: `crates/zyl-parser/tests/recovery.rs`

- [x] **Step 1:** Define recovery sets: at `;`, `}`, and at any item keyword.
- [x] **Step 2:** One diagnostic per mistake. A missing `;` does not also produce "unknown type" and "unexpected token".
- [x] **Step 3:** The `never_panics` loop from Phase 1 runs the parser over every prefix of every corpus file.
- [x] **Step 4:** Commit.

### Task 5: Canonical formatter

**Files:**
- Create: `crates/zyl-fmt/src/{lib,printer,layout}.rs`
- Test: `crates/zyl-fmt/tests/roundtrip.rs`

- [x] **Step 1:** Failing test: format each corpus file, format the output again, assert the two are identical (idempotence).
- [x] **Step 2:** Assert `parse(fmt(x))` and `parse(x)` have equal typed trees (meaning preservation).
- [x] **Step 3:** Canonical choices: four-space indent, no trailing whitespace, one blank line between items, braces on the same line, configurable width defaulting to 100 columns.
- [x] **Step 4:** `zyl fmt --check` exits 1 when a file is not canonical. `zyl fmt` rewrites in place.
- [x] **Step 5:** Commit.

## Gate

```console
$ for f in corpus/*.zyl; do
    zyl fmt "$f" --stdout > /tmp/a.zyl
    zyl fmt /tmp/a.zyl --stdout > /tmp/b.zyl
    diff /tmp/a.zyl /tmp/b.zyl
  done
# no output
$ cargo test -p zyl-fmt roundtrip
... 20/20 ok, meaning preserved ...
$ cargo test -p zyl-parser recovery
$ cargo test -p zyl-driver never_panics
```

All twenty round-trip byte-for-byte, idempotently, with the typed tree preserved. Every prefix of every corpus file produces a `Result`.

**Status 2026-12-09:** **Complete.** Parser at `6ac2f59`, formatter and
corpus at `1e7953a`, gate green in CI at `561b2a3` (run 48299843653, all six
jobs, Windows and Linux). Reference grammar: [`../GRAMMAR.md`](../GRAMMAR.md).
A local WSL run over the `/mnt/d` 9P mount matched every corpus byte but took
10.9 s for the 100-case timing gate; CI on native filesystems passes it, so
the authoritative number is CI's.
A former simplification — an interpolated string stayed one `Str` token —
was closed 2026-12-12: the parser decomposes it (see Task 1 status), and
`zyl check` runs the real parser+semantics (Phase 3), so the Phase 1 corpus
contract is untouched.

## Demo

```console
$ zyl fmt --check corpus/05-match.zyl
corpus/05-match.zyl: would reformat (3 hunks)
$ zyl fmt corpus/05-match.zyl
formatted 1 file
```

## Risks

- **Green-tree complexity.** If rowan-style trees cost more than a week, fall back to a typed AST plus a `Vec<Trivia>` side table; the formatter contract is what matters, not the representation.
- **Interpolation lexing.** `${` must nest braces inside the expression. Treat the string as a list of literal and expression parts, not one token.
- **Formatter scope creep.** Alignment, comment reflow and line breaking beyond a simple width rule are Phase 10.
