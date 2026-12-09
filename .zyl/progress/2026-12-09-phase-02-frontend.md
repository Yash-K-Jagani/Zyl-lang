# Phase 2 progress

**Started:** 2026-12-09
**Status:** in progress. Tasks 1 (lexer) and 2 (lossless tree) complete;
Task 3 (parser and precedence) next.
**Measurement:** `cargo test -p zyl-lexer` 18 tests in 0.05 s;
`cargo test -p zyl-parser` 5 tests in 0.02 s; corpus losslessness over all 100
Phase 1 inputs in both crates.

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

## Open

- Parser decomposition of interpolated strings (Task 3).
- The 100-case driver corpus still exercises the Phase 1 spine; it is replaced
  by the 30-lexer/30-parser split once `zyl check` runs the front end.
- Diagnostics are not yet wired into `zyl check`; the lexer crate is tested
  directly until the parser exists.

## Next

Task 2: the lossless syntax tree. Failing test first: `parse("fn f() {}")`
keeps every token, and `node.text() == source`.
