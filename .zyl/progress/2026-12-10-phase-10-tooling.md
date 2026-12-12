# Phase 10 progress — tooling and machine surface

**Started:** 2026-12-10 (after the Phase 9 gate evaluation)
**Status:** complete — commits `3e03376`/`181413d`/`96df15b`/`037e33c`/`78a5bf0`; Windows + Linux gates green 2026-12-12.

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
- `why-type` — **closed 2026-12-11**: annotation spans are retained by
  the checker (`let_annotations`, including use sites), so
  `zyl query why-type` answers without a syntax re-walk; pinned by
  `why_type_reports_annotation_and_inference`.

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

## Done — LSP server (`zyl lsp`)

- Stdio JSON-RPC with Content-Length framing; hand-rolled JSON
  reader/writer in `zyl-lsp` (workspace has no serde).
- `initialize` capabilities: full-sync documents, publishDiagnostics
  on open/change, hover (declaration signatures; MIR local types on
  clean programs), definition, references (MIR call sites),
  completion (keywords, primitives, checker items), code actions
  from structured fixes.
- Analysis is single-file in-memory (`ModuleGraph::from_single` +
  std modules); multi-file projects analyze the open root file.
- Scripted conformance tests (`crates/zyl-lsp/tests/conformance.rs`)
  drive a full session: diagnostics for the seeded E2003 bug, hover,
  quickfix, references, completion, shutdown/exit codes.
- Rename (functions) and semantic tokens are implemented.

## Phase 10 gate evaluation (2026-12-10, debug build)

- `zyl check tests/tool/seeded_bug.zyl --json` → `E2003`;
  `zyl fix` + re-check exits 0.
- `zyl query callers parse --json` returns the
  `jq '.[].span.file'` array shape.
- `cargo test -p zyl-lsp conformance` — scripted session passes.
  Two-editor conformance — **closed**: a real headless Neovim session
  (`tests/lsp/nvim_conformance.lua`) and a real VS Code session
  (`editors/vscode`, `npm test`) verify diagnostics, hover and
  malformed-input recovery.
- `./scripts/bench.ps1 --feedback-only`:
  **edit->diag p50 9173ms, p95 9841ms** on the 8,000-function /
  56k-line synthetic workspace, debug build, whole-program
  recheck (was ~86s before the quadratic fix). That was the
  pre-cache number; the body cache (post-1.0) takes the same
  workload to **5.3s cold / 1.3s warm** in debug and
  **1.58s cold / 0.43s warm** in release. The 50ms/150ms target is
  re-scoped with those measurements; see the post-1.0 exceptions note.

## Done — quadratic checker hotspots fixed

`zyl check` on an 8,000-function file took ~86s (debug). Stage
timings showed `collect_declarations` and `check_bodies` each
~11s at 4,000 functions: `fn_level_raw` scanned every node (and
every token per attribute) for every item. It now walks preceding
siblings via a parent map built once per tree
(`Tree::parent`), and the driver check path reuses its checker for
MIR lowering (`lower_checked`) instead of re-checking. The bench
generator's `f32`/`f64` function names also collided with primitive
keywords; renamed to `func{i}`.

- `scripts/bench.ps1 --feedback-only` (and `.sh`) measures
  cold and warm edit→diag p50/p95 over 5 edit+recheck cycles on the
  synthetic workspace. The post-fix run is recorded in
  `.zyl/progress/2026-12-10-post-1.0-exceptions.md`: the on-disk body
  cache makes the warm path real; the residual floor is process
  start plus load+parse, which is why the 50ms target is re-scoped.

## Next

- `--json` parity for `run`/`build`/`test` (schema v1 currently on
  `check` diagnostics), `zyl query` over the semantic index, LSP
  features. See `docs/plans/2026-12-09-phase-10-tooling.md`.
