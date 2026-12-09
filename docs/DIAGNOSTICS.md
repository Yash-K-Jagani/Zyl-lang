# Diagnostic contract

A diagnostic is a data structure that a renderer turns into a paragraph. The
same data feeds the terminal, `--json`, the LSP, CI and any agent consuming the
compiler. This page is the contract; changing it is a schema revision.

## Human form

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

Four parts, in order: what you wrote, what was expected, why, and the smallest
repair. One root cause produces one primary error. No cascades.

## JSON form

One diagnostic is one line, one JSON object, no pretty printing:

```json
{"code":"E0001","severity":"error","message":"unexpected token `}`","primary":{"span":{"file":"broken.zyl","start":0,"end":1},"message":"this build has no parser yet"},"secondary":[],"help":"the parser arrives in Phase 2; until then only an empty file is accepted","fix":null}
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
`{ "span": span, "replacement": string }`. Applying every edit yields the
smallest repair the compiler knows. Edits do not overlap.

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
