# Self-hosting bootstrap

**Status:** started 2026-12-13. Stage 1a (lexer) landed with a
differential gate. Stages 1b–1f and the stage-2 fixpoint are open.

## Terms

- **Stage 0** — the Rust implementation in `crates/`. It defines the
  language and is the reference for every observable behavior.
- **Stage 1** — the compiler written in Zyl (`bootstrap/src/`). It grows
  one pipeline slice at a time; each slice is differentially tested
  against stage 0 on the checked-in corpus.
- **Bootstrap binary (B1)** — stage 0 compiling `bootstrap/src/main.zyl`.
- **Fixpoint (stage 2)** — B1 compiling its own source to B2, B2
  compiling its own source to B3, with B2 and B3 byte-identical on the
  corpus and on their own sources. That is the self-hosting proof.

The compiler is a normal Zyl program. It must only use surface the
language already has; a slice that would need new language features is
a bug in the slice, not a reason to extend stage 0 (the prerequisite
slices for raw pointers, `std::fs`/`io`, `std::process`, fn pointers,
wrapping arithmetic and `HashMap` shipped 2026-12-12).

## Ladder

| Slice | Artifact | Gate |
| --- | --- | --- |
| 1a | `bootstrap/src/lexer.zyl` — lossless token stream | Token kind + boundary equality with `zyl_lexer` over `tests/std`, `crates/zyl-stdlib/src`, `bootstrap/src` (`bootstrap_lexer_matches_stage0`) |
| 1b | AST + parser for the full grammar | Parse the corpus; syntax tree dump equality with stage 0 (or, where node ids are internal, a canonical structural dump) |
| 1c | Name resolution + type checking | Diagnostics equality on `tests/corpus` (codes and spans), and no false errors on the clean corpus |
| 1d | MIR lowering | MIR text equality on the corpus (stage 0's `--emit=mir` format is already stable and tested) |
| 1e | LLVM IR text emission + driver | `--emit=llvm-ir` output compiles with `llc`; native binaries pass `tests/std` like stage-0 binaries |
| 1f | Lexer/parser diagnostics | Error corpus parity: codes, spans, and messages for malformed inputs |
| 2 | Fixpoint | B1 → B2 → B3, B2 and B3 byte-identical; corpus outputs identical to stage 0 |

Each slice is committed only when its gate is green on Windows and
Linux, like every stage-0 change.

## Stage 1a — lexer (landed)

`bootstrap/src/lexer.zyl` is a direct port of
`crates/zyl-lexer/src/lexer.rs`. It keeps trivia, tracks UTF-8 by byte
width (no decoding is needed for boundaries), and prints one
`Kind<TAB>start<TAB>end` line per token plus `Eof`, preceded by
`@@ path`. The Rust test lexes the same files with `zyl_lexer` and
requires byte-identical output, so token boundaries and `TokenKind`
classification are pinned over the whole corpus.

Deliberate stage-1a limits, each with a later home:

- **No diagnostics.** Malformed literals still produce the same token
  boundary but no error is reported. Diagnostics are 1f.
- **ASCII identifiers only.** A non-ASCII scalar outside a
  string/comment becomes `Unknown`; stage 0 reports `E0009` and keeps
  an ASCII-letter-prefixed identifier together. The valid corpus
  contains non-ASCII only inside comments, so this is invisible to the
  gate; 1f restores the Unicode classification when diagnostics land.
- **The interpreter cannot run it.** It reads files through
  `std::io`, which the interpreter refuses by design. The gate builds
  and runs a native binary, which is what the bootstrap ultimately is.

## Why the corpus gate is honest

Stage 0's lexer is itself pinned by unit tests, and the corpus includes
the stage-1 source (`bootstrap/src`), so the Zyl lexer lexes its own
source and must agree with stage 0 there too. No expected files are
checked in: the expectation is computed by stage 0 at test time, so a
stage-0 lexer change automatically re-pins stage 1.

Next: 1b (parser). The AST lives in `bootstrap/src/syntax.zyl`; the
parser gate reuses the same corpus and the same "compute expectation
from stage 0" shape.
