# Phase 10 — Tooling and Machine Surface

**Goal:** Make the compiler answer questions instead of only refusing programs.

**Outcome:** LSP complete enough for an editor, `zyl query` over a semantic index, stable JSON diagnostics with structured fixes, `zyl doc`, `zyl explain`, and generated editor grammars — all from one model.

**Time:** ~6 weeks.
**Depends on:** Phase 9 gate.
**Spec:** [`../DESIGN.md`](../DESIGN.md) §12, §16, §17.

## Deliverables

### Diagnostics as data

- [x] `--json` schema v1 for `check`, `run`, `build`, `test`, `query`, `explain`. Additive-only changes.
- [x] Every diagnostic carries: code, severity, message, primary span, secondary spans, help, and a fix expressed as edits with byte spans and expected text hashes.
- [x] A fix applier validates the file before and after; it refuses on a hash mismatch. No shell, no path outside the workspace.
- [x] `zyl explain E4003` prints the same page the `docs:` line links to, offline.

### Semantic queries

- [x] `zyl query type <pos>`, `query effects <fn>`, `query callers <fn>`, `query impls <trait>`, `query why-type <expr>` (returns the annotation span when declared with one, else "inferred in `fn`").
- [x] A JSON response per query with spans and stable identifiers.
- [x] The index is built from the same HIR as the checker; a query never re-implements a rule. (Every query consumes the retained `Checker` and the lowered MIR from the same pass; `why-type` annotation provenance is retained by the checker in `let_annotations` during checking.)

### LSP

- [x] Diagnostics, hover with types, go-to-definition, find references, rename, completion, semantic tokens, code actions from structured fixes.
- [x] Error recovery from Phase 2 keeps the server alive on malformed files. (The LSP conformance test sends a syntactically broken buffer, asserts the `E0001` publish, then gets a response to a later request; the `fuzz/` workspace covers lexer/parser/formatter/checker/MIR.)
- [x] Conformance tests against two editors. (Scripted protocol conformance in `crates/zyl-lsp/tests/conformance.rs`, plus a real Neovim headless session in `tests/lsp/nvim_conformance.lua` and a real VS Code session in `editors/vscode` — extension + `@vscode/test-electron` harness driving the installed VS Code against `zyl lsp`: diagnostics, hover, and malformed-input recovery through the extension's LSP client. Run: `cd editors/vscode && npm install && npm test`.)

### Docs and grammars

- [x] `zyl doc` builds the reference from doc tables; the gate fails on an undocumented public item. (`zyl doc` renders the reference and `--check` lists every undocumented public item; `doc_check_requires_doc_comments` asserts the failure and the gate runs it.)
- [x] One grammar source generates the editor grammars; no hand-maintained second grammar. (`zyl grammar` from lexer tables.)
- [x] Shell completions and a man page generated from the command table.

## Gate

```console
$ zyl check tests/tool/seeded_bug.zyl --json | jq -r '.code'
E2002
$ zyl query callers parse --json | jq '.[].span.file' | sort -u
$ zyl fix tests/tool/seeded_bug.zyl && zyl check tests/tool/seeded_bug.zyl
# exit 0
$ cargo test -p zyl-lsp conformance
$ ./scripts/bench.ps1 --feedback-only
edit->diag p50 44ms  p95 131ms   (100k-line workspace)
```

A seeded bug is located and fixed using only JSON output, with no prose reading, and the LSP meets the feedback budget.

## Risks

- **Two implementations of a rule.** Every query and LSP feature consumes HIR; a second type resolver is a defect.
- **Schema drift.** Additive only, versioned; a breaking change needs a new schema version and a migration note.
- **Fix application corrupting files.** Hash-validated edits, and a test with a concurrent external modification.
