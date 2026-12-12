# Phase 2 progress

**Started:** 2026-12-09
**Status:** complete. Parser `6ac2f59`, formatter/corpus `1e7953a`, gate
`561b2a3` — CI run 48299843653 green on Windows and Linux (all six jobs).
Local WSL (`/mnt/d` 9P) matched every corpus byte; its 2-second timing gate
read 10.9 s over the 9P mount, while CI on native filesystems passes.
**Measurement:** `zyl-parser` 50 tests, `zyl-fmt` 10 tests, `zyl-driver` CLI
incl. 4 new `fmt` tests; 20/20 corpus programs format idempotently.

## Done — Task 1, lexer

- `crates/zyl-lexer/src/token.rs`: `TokenKind`, `Keyword` (35 reserved words),
  `PrimitiveType` (18 names), `Token`, and `kind_of_ident`.
- `crates/zyl-lexer/src/lexer.rs`: UTF-8 scanner. Trivia is kept: whitespace
  (including BOM at offset 0), line comments, nestable block comments and
  `///` doc comments are tokens, so `concat(token.text(source)) == source`.
- Longest-match punctuation: `::`, `->`, `=>`, `..=`, `..`, `&&`, `||`, shifts
  and every compound assignment.
- Numbers: decimal, hex, binary, octal, `_` separators, floats with exponents.
  Bad digits and misplaced underscores are diagnosed without cascading.
- Characters: one Unicode scalar, simple escapes and `\u{...}`.
- Strings: escapes, `${...}` interpolation with nested braces, strings,
  characters and comments, raw strings (`r"..."`, `r#"..."#`) and byte strings
  (`b"..."`, `br"..."`).
- `crates/zyl-lexer/src/literal.rs`: `parse_int`, `parse_float`, `char_value`,
  `simple_escape`, `digit_value` for the parser and constant evaluator.
- Codes `E0002`–`E0013` are documented in `docs/DIAGNOSTICS.md`.
- `zyl-common` gained `Diagnostic::set_help` so a lexer can attach help text to
  the diagnostic it just pushed.

## Tests — 15 integration + 3 unit

- Exact sequence and spans for `let x: int = 1;`.
- Every keyword and primitive is reserved; `_` is an identifier.
- Longest-match table for all 42 punctuation tokens.
- Numbers in every base, floats, ranges (`1..2`), `1.foo`.
- Strings: interpolation, nested interpolation, escaped brace in a char inside
  interpolation, raw/byte strings, unterminated forms.
- Characters: arity, escapes, unterminated.
- Comments: nesting, doc vs `////`, unterminated.
- Unicode: `café` is one ident plus `E0009`; emoji is `E0002`; BOM is trivia.
- All 100 corpus files round-trip through the token stream; spans are ordered,
  in bounds and on char boundaries.
- Every prefix of every corpus file lexes.
- 3000 pseudo-random ASCII/Unicode inputs never panic and keep spans sound.

## Decisions

- **Lossless by construction.** Trivia is not skipped. The parser will filter
  it; the formatter needs it.
- **Strings are one token.** An interpolated string is a single `Str` token
  whose span covers `${...}`. The lexer scans interpolation structurally so a
  quote or brace inside it does not end the string. The parser will decompose
  the expression parts with a span-rebasing lex helper (Task 3). This keeps the
  green tree simple now; a part stream is not needed until the parser.
- **No lookahead heuristics.** `<` is always `Lt`. Generics are only parsed in
  type position, matching the design's no-turbofish rule.
- **One diagnostic per lexical mistake.** Unterminated interpolation does not
  also produce "unterminated string"; the scanner returns early.
- **ASCII identifiers (R14).** A non-ASCII alphanumeric is reported at its own
  span and folded into the surrounding `Ident`, so the bytes stay in the tree.

## Done — Task 2, lossless tree

- `crates/zyl-parser/src/node.rs`: `NodeKind` (items, types, statements,
  expressions, patterns), `NodeId`, `Element` (node or token), `Node`.
- `crates/zyl-parser/src/tree.rs`: arena-backed `Tree` with ordered children.
  `text()` reconstructs the input; `node_text()` works on any subtree;
  `first_token`; `significant_children`; `check_invariants` verifies that every
  token appears exactly once, in order, inside its parent's span.
- `crates/zyl-parser/src/builder.rs`: `TreeBuilder` with `start_node`,
  `token`, `finish_node`, `finish`. Tokens must arrive in source order; spans
  are computed from leaves; an empty node gets an insertion span.
- Tests: hand-built `fn f() {}` tree keeps trivia and nests `ParamList` and
  `Block`; flat trees for all 100 corpus files are byte-lossless; empty file
  and empty node spans.

## Decisions — tree

- **Arena, not `rowan`.** No dependency, no red/green split yet. Nodes own a
  `Vec<Element>`; a later query layer can add parent pointers without changing
  the lossless contract.
- **Spans from leaves.** A node's span is the range it covered, so malformed
  constructs still have a real span for diagnostics.
- **Trivia is in the tree.** The formatter gets comments and blank lines for
  free; the parser filters them when it looks ahead.

## Done — Task 3, parser and precedence

- `crates/zyl-parser/src/prec.rs`: the whole precedence table as binding
  powers, unit-tested (assignment right-assoc and loosest, then range, `||`,
  `&&`, `|`, `^`, `&`, equality, comparison, shift, `+ -`, `* / %`, cast).
- `parser.rs` cursor: lookahead never emits; consumption emits trivia first,
  so losslessness is structural. `TreeBuilder` gained checkpoints
  (`start_node_at`) so a Pratt loop can wrap an already-parsed left-hand side
  in `Binary`/`Call`/`FieldExpr`/`Index`/`Range`/`StructLiteral` nodes.
- `ty.rs`: every type shape; nested generic closers split a fused `>>` token
  (`Vec<Vec<int>>`) only in type position — `<` in expressions stays
  comparison (no turbofish, no lookahead heuristics).
- `expr.rs`: blocks, if/else-if, if-let, match + guards, loop/while/for with
  labels, closures (single-pattern params so the closing `|` is not eaten as
  an or-pattern), calls, fields, indexing, `?`, borrows, unary, casts,
  ranges, tuples, arrays, struct literals with `..spread`, `unsafe`/`arena`/
  `unchecked` blocks, return/break/continue. Struct literals are suppressed
  where a block follows (conditions, scrutinees, contracts).
- `pat.rs`: literals, negative numerics, ranges, paths, tuple/struct
  patterns with `..`, bindings, `p @ pat`, `|` alternatives.
- `item.rs`: fn/struct/enum/trait/impl/type/mod/import/const, `pub`,
  `unsafe fn`, `extern "C" fn ...;`, attributes, generics with inline bounds,
  `where` predicates, refinement `where` on type aliases, parameter forms
  `self` / `&self` / `&mut self` / `mut x: T`, contracts between signature
  and body.
- `docs/GRAMMAR.md`: the reference grammar, as the design promised.
- Tests: 30 in `tests/parse.rs`, including the DESIGN.md examples verbatim.

One bug the tests caught twice: lookahead offsets. `peek_nth(0)` is the
cursor token, so "after `{`" is `peek_nth(1)`, not `(2)` — that broke struct
literals and import trees on first run.

## Done — Task 4, error recovery

- Recovery sets: `;` (consumed), `}`, closing delimiters, item keywords.
  Failed expectations report one `E0001`, leave the token, and constructs
  synchronise locally — a missing `;` or `=` produces exactly one diagnostic
  and the following statement/item still parses.
- Depth guard (200) reports instead of overflowing on `((((...`.
- Tests: 12 in `tests/recovery.rs` — one-diagnostic guarantees, every prefix
  of the 100 Phase 1 corpus files and of a representative program, deep
  nesting, 800 random token-soup inputs: always lossless, invariants hold.

## Done — Task 5, formatter

- `crates/zyl-fmt`: `format_source` refuses broken input (returns the
  diagnostics instead of rewriting). Canonical choices: 4-space indent, no
  trailing whitespace, one blank line between items, attributes glued to
  their item, braces on the header line, width default 100 — a bracketed
  list stays inline iff it fits and has no line comment, else one member per
  line with a trailing comma. Blocks always expand except `{}`.
- `corpus/` at the repo root: the twenty programs from the plan, formatted
  with the formatter itself (dogfooded; `--check` clean on all twenty).
- `zyl fmt <file> [--check] [--stdout]` in the driver: `--check` prints
  `<file>: would reformat (<n> hunks)` and exits 1; in-place prints
  `formatted 1 file`; `--stdout` never touches the file.
- Meaning preservation is tested as node-kind preorder equality between
  `parse(src)` and `parse(fmt(src))`, plus byte idempotence — stronger than
  a token comparison, since trailing commas are re-emitted canonically.

## Open — all closed by later phases (status 2026-12-12)

- Interpolated-string decomposition: **closed 2026-12-12.** The parser
  splices the `Str` token into chunk + expression tokens and builds an
  `InterpolatedString` node (lossless); sema restricts parts to
  formattable types (`E2009` otherwise) and MIR desugars to
  concatenation. Pinned by `interpolated_strings_decompose_losslessly`,
  `interpolated_strings_are_typed_and_restricted`, the MIR
  concatenation test, and `tests/std/string.zyl` on both engines.
- `zyl check` runs the Phase 1 spine checker: **closed in Phase 3** —
  it runs lexer+parser+sema.
- `i64` → `int` spelling normalisation: **decided against** 2026-12-12
  (see GRAMMAR.md): the spellings are the same type; the formatter
  preserves the author's spelling.
- Comments inside blocks become standalone lines (same-line trailing
  comments lose their line): **closed** — trailing comments stay on
  their line (`comments_survive_formatting`, `zyl-fmt`).

## Next

Phase 3 (semantics): wire `zyl check` to lexer+parser (replacing the Phase 1
spine corpus with the 30-lexer/30-parser split), then names, modules, types,
inference, exhaustiveness.
