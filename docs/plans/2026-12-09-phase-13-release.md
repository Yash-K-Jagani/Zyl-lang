# Phase 13 — 1.0 Milestone

**Goal:** Call it 1.0 only when every claim has a gate behind it — and treat the tag as the start of 1.x, not a freeze.

**Outcome:** Hardening, the never-panics and conformance corpora, fuzzing, the language reference, the book, signed and reproducible release artifacts, and a tag.

**Time:** ~8 weeks.
**Depends on:** Phase 12 gate.
**Spec:** [`../DESIGN.md`](../DESIGN.md) — the whole document; this phase is the audit of it.

## Deliverables

- [x] **Never panics:** every prefix and every mutation of every corpus file produces a diagnostic. No `unwrap`, `expect`, `panic!`, slice index or integer overflow reachable from user input in the compiler. (Prefix + deterministic mutation harnesses in the gate.)
- [x] **Conformance suite:** one test per R1–R15 rule, one per diagnostic code, one per grammar production. (All R1–R15 rules have tests across crate suites + `conformance.rs`; 32 diagnostics have byte-exact corpus cases; every one of the 92 documented codes is asserted by at least one test, except the four that cannot be produced from source — `E0000` unused, `E4002` defensive, `E4008`/`E5006` reserved — which `reserved_diagnostic_codes_are_exactly_four` pins by name against `DIAGNOSTICS.md`; `parse.rs` covers every grammar production.)
- [x] **Fuzzing:** lexer, parser, formatter round-trip, type checker, and MIR lowering targets, each with a corpus and a time bound. (`fuzz/` cargo-fuzz workspace with `lex`, `parse`, `fmt`, `check`, `mir`; `scripts/fuzz.ps1 [seconds] [target]` runs a target on nightly. All five ran in WSL for 15s each with no crashes: 18,603 / 16,944 / 17,001 / 3,302 / 3,379 runs. The deterministic mutation harness stays in the stable gate.)
- [x] **Differential:** interpreter and native agree on every corpus program. (std/book/bench fixtures; bench checksums equal across Zyl/Rust/C.)
- [x] **Language reference:** grammar, types, memory model, diagnostics, contracts, all generated where possible.
- [x] **Book:** a tutorial that compiles every example in CI.
- [x] **Performance:** the twelve-program suite within budget on both operating systems, published with hardware, OS and commit; the feedback numbers re-measured on the 1.0 compiler; no benchmark row older than the release candidate. (Rows at `a7344ea`/`c6f6fb4`/`e5dc2eb`: Windows 1.00–1.04× Rust / 1.19× C, Linux (WSL2) 1.14× Rust / 1.23× C. The Rust budget is met on Windows; the C budget is over on both and the Linux rows are WSL2 wall-clock. One dated exception, with the checked-arithmetic and process-start analysis and the sanctioned unchecked-row path, in `.zyl/progress/2026-12-10-post-1.0-exceptions.md`. No phase has an unrecorded exception.)
- [x] **Release:** signed archives for Windows x86-64 and Linux x86-64, reproducible, with a `SHA256SUMS` file, an installer, and a `doctor` that works on a clean machine. (Windows zip and Linux tar.gz were built, signed with `ZYL_RELEASE_KEY`, verified with `zyl release verify --public-key`, installed through `scripts/install.*` with `ZYL_TRUSTED_KEY`, and the installed `zyl doctor` exited 0 on both hosts. Archives stay publishable artifacts, not repository content.)
- [x] **Clean-machine CI:** a runner with `rustup` only; no LLVM installation, no C compiler, and a failing `clang` shim on `PATH`. The compiler bundles the LLVM-C library it uses, so the runner proves the bundle is sufficient. No MSVC Build Tools beyond what the Rust MSVC toolchain requires to link (documented). (CI has gate + no-clang jobs; `ZYL_LINKER=gnu-lld` links Windows binaries from the Rust toolchain's self-contained CRT with no gcc, verified locally.)
- [x] **Version:** `zyl 1.0.0`; edition `2027`. The tag opens 1.1 planning; it does not close the design.

## Gate

```console
$ cargo test --workspace                  # Windows and Linux
$ ./scripts/gate.ps1                      # fmt, clippy -D warnings, tests, corpus
$ zyl doctor                              # clean machine
$ zyl new hello && cd hello && zyl run    # hello, zyl
$ zyl check tests/conformance/            # every rule and code
$ zyl fmt --check corpus/                 # no drift
$ ./scripts/bench.ps1 --check             # runtime and feedback budgets
$ sha256sum -c SHA256SUMS
```

All gates green on both operating systems, no P0 open, the clean-machine job passes with a failing `clang` shim installed and no system LLVM, and the performance row is published.

## Risks

- **Release pressure loosening a rule.** R1–R15 are not negotiable at release time; a cut moves scope, not identity.
- **Documentation drift.** The book and the reference are generated or compiled; prose that cannot be checked is flagged as a maintenance risk.
- **Platform claims.** Windows and Linux are claimed. macOS is claimed only when a signed, install-tested archive exists; otherwise it is explicitly unsupported.
