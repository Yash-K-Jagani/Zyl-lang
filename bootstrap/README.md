# bootstrap

The self-hosted Zyl compiler, written in Zyl.

- `src/lexer.zyl` — stage 1a: lossless token stream (differential gate:
  `cargo test -p zyl-driver --test bootstrap`).
- The plan, the slice ladder and the stage-1a limits live in
  `docs/plans/2026-12-13-self-hosting-bootstrap.md`.

Run it directly on one file (native; stage 0 compiles and executes it):

```sh
zyl run --engine=native bootstrap/src/lexer.zyl -- tests/std/sync.zyl
```

Output is `@@ <path>` followed by `Kind<TAB>start<TAB>end` per token,
ending with `Eof`.
