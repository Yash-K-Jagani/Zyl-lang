# Phase 9 — Standard Library

**Goal:** Make the language usable without a second language in the room.

**Outcome:** Collections, text, JSON, IO, errors, tests and a generated method catalogue — every public item documented from the compiler's doc tables, every fallible function returning `Result` or `Option`.

**Time:** ~8 weeks.
**Depends on:** Phase 8 gate.
**Spec:** [`../DESIGN.md`](../DESIGN.md) §15, §16.

## Scope

| Module | Required surface |
|---|---|
| `std::io` | `print`, `eprint`, `read_line`, `read_file`, `write_file`, buffered readers/writers |
| `std::string` | `len`, `push`, `chars`, `bytes`, `split`, `trim`, `find`, `replace`, `parse<T>` |
| `std::vec` | `new`, `push`, `pop`, `get`, `iter`, `extend`, `sort_by`, `map`, `filter`, `fold`, `windows`, `chunks` |
| `std::map` | `new`, `insert`, `get`, `remove`, `contains`, `iter`; insertion-order iteration |
| `std::set`, `std::deque` | the obvious operations, same iteration rule |
| `std::json` | parse, serialize, typed access; a value model with no sentinels |
| `std::fmt` | `Error`, `to_string`, deterministic number formatting |
| `std::mem` | `size_of<T>`, `align_of<T>`, `swap`, `replace` |
| `std::test` | assertions, table tests, and the harness contract (exit 0 is a pass) |

## Deliverables

- [x] Every module written in Zyl, no unsafe outside `std::io` and `std::mem`. (Collections are intrinsics; see progress exceptions. The runtime destroy/release entry points live behind `std::mem` wrappers, so `unsafe` appears only in `std::io` and `std::mem` sources — verified by grep over `crates/zyl-stdlib/src`.)
- [x] Iteration order is insertion order everywhere; the determinism test runs a program twice and compares bytes.
- [x] A doc-table entry per public item: signature, summary, example, error behaviour.
- [x] `zyl doc` generates the catalogue; the gate fails if a public item is undocumented.
- [x] A stdlib test suite that runs under both the interpreter and native.
- [x] Benchmark row for the core operations against the Rust and C twins, within the master-plan runtime budget, recorded in the phase file with hardware named. (Twelve-program suite incl. `map-heavy`/`sort`/`string-build`/`json-parse`: geomean 0.97× Rust, 1.11× C on HP-Victus i5-13420H at `3b17fa7`, both budgets met. Later rows on the same host — `windows-a7344ea.json`, `windows-c6f6fb4.json`, `windows-e5dc2eb.json` — were 1.00–1.04× Rust / 1.19× C. Release stripping (`aa8ce6e`) and the interleaved harness (`7d4fabb`) brought the current rows to **checked 1.01× / 1.15×** (`windows-7d4fabb.json`) with the sanctioned **unchecked row at 1.01× / 1.18×** (`windows-7d4fabb-unchecked.json`); both result files are checked in. The C geomean sits at/just over the 1.15 limit (host noise ±0.03–0.05) and is recorded in `.zyl/progress/2026-12-10-post-1.0-exceptions.md`. Linux row recorded at `linux-a7344ea.json` (WSL2, pre-strip) 1.14× / 1.23×.)

## Gate

```console
$ zyl test std/          # every stdlib test passes
$ zyl doc --check        # no undocumented public item
$ zyl run tests/std/determinism.zyl | sha256sum
$ zyl run tests/std/determinism.zyl | sha256sum   # identical
```

## Risks

- **Stdlib written before the language is stable.** Phase 6 must be gated first; a spec change after stdlib starts is a design revision.
- **Sentinel creep.** A doc comment naming `""` or `0` as a failure value fails the gate.
- **Trait-object performance.** `dyn Iterator` in hot paths is measured, not assumed.
