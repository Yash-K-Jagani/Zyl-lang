# Phase 10 progress — tooling and machine surface

**Started:** 2026-12-10 (after the Phase 9 gate evaluation)

## Done — diagnostics as data, first slice

- JSON diagnostics are schema v1: every object ends with `"schema":1`
  (additive-only within the version, recorded in `docs/DIAGNOSTICS.md`).
- Fix edits carry `expected` text and `expected_hash` (FNV-1a 64) next
  to the span and replacement, in JSON and in the `Edit` structure.
  Constructors fill `expected` from the actual source text.
- `zyl fix <file>`: re-checks, applies the first structured fix whose
  edits still match the file bytes and hashes, writes, and repeats
  (max 16) until no fix applies. Refuses stale text, overlapping
  edits, and any path outside the workspace (cwd). Exit 0 only when
  the final check is clean.
- `zyl explain <CODE>`: prints the code's contract row under its
  section heading, from `docs/DIAGNOSTICS.md` embedded at build time;
  unknown codes exit 1.
- `tests/tool/seeded_bug.zyl` is the gate fixture: `zyl fix` on it
  removes the stray `;` (E2003) using only the structured fix, after
  which `zyl check` exits 0.

## Done — semantic queries, first slice

- `zyl query callers <fn> [path] [--json]`: MIR call sites (trait
  dispatch already resolved by lowering), stable MIR symbols as
  identifiers, JSON is an array of schema-1 hits with `span.file`
  (the gate's `jq '.[].span.file'` shape).
- `zyl query impls <trait>`: every `impl Trait for Type` from the
  retained checker, with self type and impl span.
- `zyl query effects <fn>`: `unsafe`/`extern`/`intrinsic`/`requires`/
  contract level from the retained `FnDef`.
- `zyl query type <file>:<byte-offset>`: MIR type of the innermost
  local covering the offset.
- `why-type` is deferred: per-expression type provenance is not
  retained by the checker yet (recorded exception).

## Done — JSON parity across commands

- `run --json`: program output passes through, then one schema-1
  envelope line (`exit_code`, `stderr`); diagnostics print as JSON.
- `test --json`: one schema-1 array line, per-file `pass` results
  with `exit_code`/`stderr`/`diagnostics` as applicable.
- `build --json`: schema-1 object with the produced output text;
  diagnostics print as JSON lines.
- `check`, `run`, `build`, `test`, `query`, and `explain` failures
  now all speak schema v1.

## Done — generated shell surface

- One command table (`zyl_driver::complete::COMMANDS`) drives
  `zyl completions <bash|zsh|fish|powershell>` and `zyl man`
  (generated roff). Adding a command is one row.
- `zyl grammar` prints the TextMate grammar generated from the
  lexer's `Keyword::ALL` / `PrimitiveType::ALL` tables.

## Next

- `--json` parity for `run`/`build`/`test` (schema v1 currently on
  `check` diagnostics), `zyl query` over the semantic index, LSP
  features. See `docs/plans/2026-12-09-phase-10-tooling.md`.
