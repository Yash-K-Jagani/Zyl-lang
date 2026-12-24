# bootstrap

The self-hosted Zyl compiler, written in Zyl.

- `src/tokens.zyl` — the shared lossless tokenizer (stage 1a), used by
  both front ends, with the stage 1f lexer diagnostics (`E0002`–`E0013`)
  in `Tokens.diags`.
- `src/unicode.zyl` — generated Unicode `is_alnum` range table used by
  the stage-1f identifier lexer.
- `src/lexer.zyl` — stage 1a: prints the token stream.
- `src/parser.zyl` — stage 1b: the parser and green tree builder, a port
  of `crates/zyl-parser`.
- `src/nodes.zyl` — `NodeKind` integer tags (generated from
  `crates/zyl-parser/src/node.rs`).
- `src/parse_dump.zyl` — stage 1b: prints the parsed syntax tree.
- `src/sema.zyl` — stages 1c-i/1c-ii[a]/1c-ii[b1]/1c-ii[b2]: the
  module/scope tables, the `E1xxx` name diagnostics, the signature
  diagnostics (`E2004`, `E2013`–`E2016`) and the two body type checking
  slices (`E2001`–`E2003`, `E2005`, `E2007`–`E2009`, `E2017`, `E2021`;
  then calls/fields/methods/patterns: `E2006`, `E2009`, `E2010`–`E2012`,
  `E2019`, `E7003`, `E8001`–`E8005`).
- `src/check_dump.zyl` — prints a canonical diagnostic dump
  (`--std <dir>` mounts `<dir>/*.zyl` as `std::<stem>`; `--only=<codes>`
  filters to the given codes, a two-letter entry being a prefix). Stage
  1f prints lexer/parser load diagnostics (`E0001`–`E0013`) in emission
  order before the sorted semantic diagnostics.
- `src/sema.zyl` also carries the MIR lowering (stage 1d-i: a port of
  stage 0's `FnBuilder` core walks plus the range-elision pass;
  stage 1d-ii[a]: `match`, pattern tests and variant-argument
  inference; stage 1d-ii[b1]: exact wide-integer literals and
  `len`/escape-flag interval analysis; stage 1d-ii[b2]: prelude
  `Map` intrinsics; stage 1d-ii[b3]: `Ord` sort dispatch and arena
  blocks; stage 1d-ii[b4]: fn values and closures; stage
  1d-ii[b5]: operator overloads, inferred closure signatures,
  primitive `to_string`; stage 1d-ii[b6]: mutable closure
  captures; stage 1d-ii[b7]: `Vec` adapter intrinsics; stage
  1d-ii[b8]: async lowering and the poll transform; stage
  1d-ii[b11]: std fn body lowering; stage 1d-ii[b12]: generic
  instantiation; stage 1d-ii[b13]: typed receivers; stage
  1d-ii[b14]: generic methods; stage 1d-ii[b15]: sync intrinsics,
  slice unsizing, elision fidelity; stage 1d-ii[b16]: vec
  windows/chunks; stage 1d-ii[b17]: parse desugaring; stage
  1d-ii[b18]: lowering/elision perf; stage 1d-ii[b19]:
  trait-bound dispatch; stage 1d-ii[b20]: elision fidelity; stage
  1d-ii[b21]: elision perf; stage 1d-ii[b22]: extern declarations;
  stage 1d-ii[b23]: dyn trait objects; stage 1d-ii[b24]:
  contracts and refinements; stage 1d-ii[b25]: indexing operator
  dispatch; stage 1d-ii[b26]: elision precision),
  differentially gated
  against stage 0's `--emit=mir` over `mir-corpus/`.
- `src/mir_dump.zyl` — stage 1d: prints MIR text for each input,
  byte-identical to stage 0's `zyl build --emit=mir` on the corpus.
- `src/llvm_emit.zyl` — stage 1e-a through 1e-o:
  emits textual LLVM IR from the stage-1 MIR text (all scalar types:
  integer widths and signedness, `char`, `float`/`f32`, `bool`; `const`
  locals including char/float/string literals, checked and unchecked
  arithmetic and bitwise operators, unary minus and `!`, comparisons,
  `goto`/`switch` control flow, casts, references and dereferences,
  strings with `print`/`len`/`==`/`!=`/`push_str`/`push_char`/
  `as_str`, named structs, tuples and fixed arrays with aggregate
  literals, field/index reads and writes and by-value copies/params/
  returns, slices (`&[T]`/`&mut [T]` coercions and indexing) and `Vec`
  (`Vec::new`/`push` via `zyl_vec_ensure`, `len`, indexing, aggregate
  and string elements), ADT enums and generic ADTs with tag/payload
  variants (`tag`/`payload` reads, `variant` constructors, `&payload`
  places) and drop glue (`Vec`/`Map`/`ArenaVec`/`Box`/enum/tuple/large
  heap arrays via `zyl_vec_free`/`zyl_free`) with user-defined `Drop`
  impls dispatched before structural fields, trait objects (`dyn`
  fat `{ ptr, ptr }` pointers, `Box<dyn>` and plain `Box` casts,
  emitted vtable globals with `[drop_fn, size, align, methods...]`
  headers, `call_dyn` dispatch and vtable-driven `Box<dyn>` drops),
  runtime contract checks (`contract_check` panic branches and
  `assume` elision), runtime bounds checks (`zyl_panic_bounds`) and
  panic cleanup unwinding (`zyl_cleanup_push`/`remove`/`pop_frame`
  with per-type drop glue functions), raw-pointer casts
  (`inttoptr`/`ptrtoint`), function values and closures (`fn` types as
  opaque pointers, named-parameter mapping, `make_closure` heap objects,
  `closure_cap` capture loads and indirect closure calls),
  sync guards (`Mutex`/`RwLock` lock/data/unlock), atomics, channels,
  thread/nursery spawn-join adapters and cancellation, timing
  (`now_ms`/`sleep_ms`), `Rc` new/clone/data/release, async poll
  lowering (`#poll` closures through `zyl_poll_spawn` with poll state,
  result slots, poll-drop glues and `try_recv`/`try_join` readiness
  probes), array/slice/Vec `len`, `print` for all
  scalars and strings, calls
  between Zyl functions, panics via `zyl_panic`, the `zyl_main`
  wrapper, optional debug metadata, and optimization-level shaping).
  The IR is plain and portable (no target triple/data layout), meant
  to be compiled by the LLVM tools and linked against
  `libzyl_runtime.a`. `--debug-info` emits `DICompileUnit`/`DIFile`/
  `DISubprogram`/`DILocation` metadata with per-instruction `!dbg`
  attachments; `-O0` marks every definition `optnone noinline`, while
  default O2 and `-O3`/`--release` emit the same optimizable IR.
- `src/llvm_dump.zyl` — stage 1e: prints that LLVM IR for each input
  (`--std <dir>`, `--debug-info`, `-O0`/`-O2`/`-O3`/`--release`);
  behaviorally gated against stage-0 native binaries over
  `llvm-corpus/`, including clang `-O0`/`-O2`/`-O3` and debug-info IR.
- `src/main.zyl` — stage 2: the self-hosted compiler driver. It expands
  file-backed `mod name;` declarations into inline modules, runs the
  stage-1 front end and LLVM emitter, compiles the IR with clang, and
  links it against the runtime archive through `gcc` or `clang`
  (`--std`, `--runtime`, `--cc`, `--ld`, `--emit=mir|llvm-ir|expanded|obj`,
  `--dump-expanded`, `-o`, `-O0`/`-O2`/`-O3`/`--release`, `--debug-info`).
  Stage 0 builds it as B1; the `bootstrap_stage2_fixpoint` gate then
  builds B2 from B1 and B3 from B2 and requires B2/B3 agreement on the
  expanded own source, own-source MIR and corpus MIR, with corpus MIR
  matching stage 0.
- The plan, the slice ladder and the stage-1 limits live in
  `docs/plans/2026-12-13-self-hosting-bootstrap.md`.
- Stages 1a, 1b, 1c-i, 1c-ii[a], 1c-ii[b1], 1c-ii[b2], 1d-i,
  1d-ii[a], 1d-ii[b1], 1d-ii[b2], 1d-ii[b3], 1d-ii[b4] and
  1d-ii[b5], 1d-ii[b6], 1d-ii[b7], 1d-ii[b8], 1d-ii[b9] and
  1d-ii[b10], 1d-ii[b11], 1d-ii[b12] and 1d-ii[b13], 1d-ii[b14],
  1d-ii[b15], 1d-ii[b16], 1d-ii[b17], 1d-ii[b18], 1d-ii[b19],
  1d-ii[b20], 1d-ii[b21], 1d-ii[b22], 1d-ii[b23], 1d-ii[b24],
  1d-ii[b25], 1d-ii[b26], 1e-a, 1e-b, 1e-c, 1e-d, 1e-e, 1e-f, 1e-g,
  1e-h, 1e-i, 1e-j, 1e-k, 1e-l, 1e-m, 1e-n, 1e-o, 1f and 2 are
  differentially gated by `cargo test -p zyl-driver --test bootstrap`
  (ten gates; the MIR gate's corpus is now twenty-seven files, the LLVM
  gate has eighteen behavioral corpus files compiled at clang
  `-O0`/`-O2`/`-O3` with and without debug info, the diagnostics gate
  runs over the 126-file `error-corpus/`, the sema corpus and
  `tests/std`, and the stage-2 fixpoint gate builds B1 → B2 → B3).

Run one front end directly on one file (native; stage 0 compiles and
executes it):

```sh
zyl run --engine=native bootstrap/src/lexer.zyl -- tests/std/sync.zyl
zyl run --engine=native bootstrap/src/parse_dump.zyl -- tests/std/sync.zyl
zyl run --engine=native bootstrap/src/check_dump.zyl -- --std crates/zyl-stdlib/src tests/std/sync.zyl
zyl run --engine=native bootstrap/src/mir_dump.zyl -- bootstrap/mir-corpus/calls.zyl
zyl run --engine=native bootstrap/src/llvm_dump.zyl -- bootstrap/llvm-corpus/int_arith.zyl
zyl run --engine=native bootstrap/src/check_dump.zyl -- --only=E0001 bootstrap/error-corpus/e0001-const-missing-name.zyl
```

The lexer prints `@@ <path>` followed by `Kind<TAB>start<TAB>end` per
token, ending with `Eof`. The parser prints, under the same header, one
`<depth> N <NodeKind><TAB>start<TAB>end` line per node and
`<depth> T <TokenKind><TAB>start<TAB>end` per token leaf, in pre-order.
