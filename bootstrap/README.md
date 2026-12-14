# bootstrap

The self-hosted Zyl compiler, written in Zyl.

- `src/tokens.zyl` — the shared lossless tokenizer (stage 1a), used by
  both front ends.
- `src/lexer.zyl` — stage 1a: prints the token stream.
- `src/parser.zyl` — stage 1b: the parser and green tree builder, a port
  of `crates/zyl-parser`.
- `src/nodes.zyl` — `NodeKind` integer tags (generated from
  `crates/zyl-parser/src/node.rs`).
- `src/parse_dump.zyl` — stage 1b: prints the parsed syntax tree.
- `src/sema.zyl` — stage 1c-i: the module/scope tables and the `E1xxx`
  name diagnostics.
- `src/check_dump.zyl` — stage 1c-i: prints a canonical diagnostic dump
  (`--std <dir>` mounts `<dir>/*.zyl` as `std::<stem>`).
- The plan, the slice ladder and the stage-1 limits live in
  `docs/plans/2026-12-13-self-hosting-bootstrap.md`.
- Stages 1a, 1b and 1c-i are differentially gated by
  `cargo test -p zyl-driver --test bootstrap`.

Run one front end directly on one file (native; stage 0 compiles and
executes it):

```sh
zyl run --engine=native bootstrap/src/lexer.zyl -- tests/std/sync.zyl
zyl run --engine=native bootstrap/src/parse_dump.zyl -- tests/std/sync.zyl
zyl run --engine=native bootstrap/src/check_dump.zyl -- --std crates/zyl-stdlib/src tests/std/sync.zyl
```

The lexer prints `@@ <path>` followed by `Kind<TAB>start<TAB>end` per
token, ending with `Eof`. The parser prints, under the same header, one
`<depth> N <NodeKind><TAB>start<TAB>end` line per node and
`<depth> T <TokenKind><TAB>start<TAB>end` per token leaf, in pre-order.
