# Self-hosting bootstrap

**Status:** started 2026-12-13. Stages 1a (lexer), 1b (parser), 1c-i
(name resolution), 1c-ii[a] (signature diagnostics), 1c-ii[b1] (first
body type checking slice), 1c-ii[b2] (calls, fields, methods,
patterns), 1d-i (MIR lowering, core subset), 1d-ii[a] (`match` and
pattern lowering), 1d-ii[b1] (constants and interval-analysis
fidelity), 1d-ii[b2] (prelude `Map` intrinsics) and 1d-ii[b3]
(`Ord` sort dispatch and arena blocks) and 1d-ii[b4] (fn values and
closures) and 1d-ii[b5] (operator overloads, inferred closure
signatures, primitive `to_string`) and 1d-ii[b6] (mutable closure
captures), 1d-ii[b7] (`Vec` adapter intrinsics) and 1d-ii[b8]
(async lowering and the poll transform) landed with differential
gates. Stage 1d-ii[b9] (spawn env-drop fidelity) and 1d-ii[b10]
(async methods, channels, std seed slots) also landed.
Stage 1d-ii[b11] (std fn body lowering), 1d-ii[b12] (generic
instantiation), 1d-ii[b13] (typed receivers), 1d-ii[b14] (generic
methods) and 1d-ii[b15] (sync intrinsics, slice unsizing, elision
fidelity) and 1d-ii[b16] (vec windows/chunks) and 1d-ii[b17]
(parse desugaring) and 1d-ii[b18] (lowering/elision perf) and
1d-ii[b19] (trait-bound dispatch) and 1d-ii[b20] (elision
fidelity) and 1d-ii[b21] (elision perf) and 1d-ii[b22] (extern
declarations) and 1d-ii[b23] (dyn trait objects) and 1d-ii[b24]
(contracts and refinements) and 1d-ii[b25] (indexing operator
dispatch) and 1d-ii[b26] (elision precision) and 1e-a (LLVM IR
text emission, integer arithmetic core) and 1e-b (control flow,
comparisons and booleans) and 1e-c (scalar types, casts and print)
and 1e-d through 1e-n (LLVM IR strings, aggregates, slices/Vec, ADTs,
drops, dyn traits, contracts, bounds/unwinding, closures, threads/sync,
and async poll lowering), 1f (lexer/parser diagnostics, `E0001`–`E0013`,
error-corpus parity) and 1e-o (LLVM IR debug info and optimization
levels) also landed.
Stage 1e is complete and stage 2 (the self-hosted driver and the
B1 → B2 → B3 fixpoint) landed; all ten bootstrap gates are green.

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
| 1b | AST + parser for the full grammar | Parse the corpus; pre-order syntax tree dump equality with stage 0 (`bootstrap_parser_matches_stage0`) |
| 1c-i | Name resolution (`E1002`–`E1006`) | Diagnostics equality on `tests/corpus` for the `E1xxx` cases, and no `E1xxx` false errors on any other corpus case or `tests/std` (`bootstrap_resolver_matches_stage0`) |
| 1c-ii[a] | Signature diagnostics (`E2004`, `E2013`–`E2016`) | Diagnostics equality on `tests/corpus` for those codes, and none of them anywhere else or on `tests/std` (`bootstrap_signature_matches_stage0`) |
| 1c-ii[b1] | Body type checking I (`E2001`–`E2003`, `E2005`, `E2007`–`E2009`, `E2017`, `E2021`) | Diagnostics equality on `tests/corpus` for those codes, and none of them anywhere else or on `tests/std` (`bootstrap_body1_matches_stage0`) |
| 1c-ii[b2] | Body type checking II (`E2006`, `E2009`, `E2010`–`E2012`, `E2019`, `E7003`, `E8001`–`E8005`) | Diagnostics equality on `tests/corpus` for those codes, and none of them anywhere else or on `tests/std` (`bootstrap_body2_matches_stage0`) |
| 1d-i | MIR lowering, core subset (`bootstrap/mir-corpus`) | MIR text equality with stage 0's `--emit=mir` on `bootstrap/mir-corpus` (`bootstrap_mir_matches_stage0`) |
| 1d-ii[a] | `match` and pattern lowering (`bootstrap/mir-corpus/patterns.zyl`) | Same gate, widened corpus |
| 1d-ii[b1] | Constants and interval-analysis fidelity (`bootstrap/mir-corpus/{literals,elision}.zyl`) | Same gate; three more `tests/std` files match |
| 1d-ii[b2] | Prelude `Map` intrinsics (`bootstrap/mir-corpus/maps.zyl`) | Same gate; another `tests/std` file matches |
| 1d-ii[b3] | `Ord` sort dispatch and arena blocks (`bootstrap/mir-corpus/{traits,arenas}.zyl`) | Same gate; three more `tests/std` files match |
| 1d-ii[b4] | Fn values and closures (`bootstrap/mir-corpus/closures.zyl`) | Same gate; another `tests/std` file matches |
| 1d-ii[b5] | Operator overloads, inferred closure signatures, primitive `to_string` (`bootstrap/mir-corpus/{operators,to_strings}.zyl`) | Same gate; two more `tests/std` files match |
| 1d-ii[b6] | Mutable closure captures (`bootstrap/mir-corpus/closures.zyl`, extended) | Same gate; another `tests/std` file matches |
| 1d-ii[b7] | `Vec` adapter intrinsics (`bootstrap/mir-corpus/adapters.zyl`) | Same gate; another `tests/std` file matches |
| 1d-ii[b8] | Async lowering and poll transform (`bootstrap/mir-corpus/async.zyl`) | Same gate (now `--std`-mounted); more `tests/std` files match |
| 1d-ii[b9] | Spawn env-drop fidelity (root-before-std ADT order, `thread::spawn`, await on async calls, container `len`/`is_empty` checker tys) | Same gate; another `tests/std` file matches |
| 1d-ii[b10] | Async methods, channels, std seed slots (`bootstrap/mir-corpus/async.zyl`, extended) | Same gate; two more `tests/std` files match |
| 1d-ii[b11] | Std fn body lowering (`bootstrap/mir-corpus/stdlib.zyl`) | Same gate; more `tests/std` files match |
| 1d-ii[b12] | Generic instantiation (`bootstrap/mir-corpus/generics.zyl`) | Same gate; two more `tests/std` files match |
| 1d-ii[b13] | Typed receivers (`bootstrap/mir-corpus/receivers.zyl`) | Same gate; `method_chains` matches |
| 1d-ii[b14] | Generic methods and owner-generic impls (`bootstrap/mir-corpus/generic_methods.zyl`) | Same gate; `set.zyl` matches |
| 1d-ii[b15] | Sync intrinsics, slice unsizing, elision fidelity (`bootstrap/mir-corpus/sync.zyl`) | Same gate; `sync`, `fs`, `hash`, `deque` match, `ref_containers` falls (36 `tests/std` files) |
| 1d-ii[b16] | `Vec::windows`/`chunks` desugaring (`bootstrap/mir-corpus/adapters.zyl`, extended) | Same gate; `vec` matches (37 `tests/std` files) |
| 1d-ii[b17] | `parse::<T>()` desugaring (`bootstrap/mir-corpus/strings.zyl`, extended) | Same gate; no new `tests/std` file claimed (perf) |
| 1d-ii[b18] | Lowering/elision perf (std parser cache, elision parse/successor caches) | Same gate (113 s); no new `tests/std` file claimed (perf) |
| 1d-ii[b19] | Trait-bound dispatch through instantiated type arguments (`bootstrap/mir-corpus/bounds.zyl`) | Same gate; `hashset_stress` matches (40 `tests/std` files) |
| 1d-ii[b20] | Elision fidelity: faithful guard refinement, saturated thresholds | Same gate; `string` matches (41 `tests/std` files) |
| 1d-ii[b21] | Elision perf: per-function local-range cache, allocation-free `mir_type_range` | Same gate (173 s, from 327 s); no new `tests/std` file claimed (perf) |
| 1d-ii[b22] | Extern declarations seeded as `external` fns (`bootstrap/mir-corpus/ffi.zyl`) | Same gate; seven more files match: 3 `tests/ffi` and 4 `zyl-stdlib` sources (`fs`, `io`, `mem`, `process`) |
| 1d-ii[b23] | Dyn trait objects: `dyn Trait@<id>`, vtables, `dyn_cast`/`box_dyn`, `call_dyn`, default methods and `Drop` slots (`bootstrap/mir-corpus/dyn.zyl`) | Same gate; five more files match: `tests/generics/{shapes,dynmut,boxdyn,boxdrop,traits}` |
| 1d-ii[b24] | Contracts and refinements: `requires`/`ensures`/`invariant` checks, refinement newtypes, `@level(strict)` caller requires (`bootstrap/mir-corpus/contracts.zyl`) | Same gate; seven more files match: `tests/contracts/{div,invariant,refine,refine_runtime,strict,violate}` and `tests/ffi/raw.zyl` |
| 1d-ii[b25] | Indexing operator dispatch: `Index`/`IndexMut` impls on ADT bases (`bootstrap/mir-corpus/indexing.zyl`) | Same gate; `tests/generics/{indexmut,operators}` match |
| 1d-ii[b26] | Elision precision: i128 endpoint products for `Mul` and the `|MIN|` divisor bound for `Rem` (`bootstrap/mir-corpus/elision_precision.zyl`) | Same gate; `bench/zyl/fannkuch.zyl` and `tests/book/collections.zyl` match |
| 2 | `bootstrap/src/main.zyl` — self-hosted compiler driver and B1 → B2 → B3 fixpoint | `bootstrap_stage2_fixpoint`: B1 builds B2, B2 builds B3, B2/B3 expanded own source and MIR are byte-identical, and corpus MIR matches stage 0 |
| 1d-ii[b] | MIR lowering, remaining constructs (closures, generics, traits, async) | MIR text equality widened corpus by corpus toward `tests/std` |
| 1d | MIR lowering (complete) | MIR text equality on the corpus (stage 0's `--emit=mir` format is already stable and tested) |
| 1e-a | LLVM IR text emission, integer arithmetic core (`bootstrap/llvm-corpus/{int_arith,print_call}.zyl`) | Emitted IR compiles with `clang` (the LLVM IR parser) and links against the runtime; the native binary matches the stage-0 native binary's exit code and stdout (`bootstrap_llvm_ir_compiles_and_runs`) |
| 1e-b | LLVM IR control flow, comparisons and booleans (`bootstrap/llvm-corpus/{control_flow,loop_flow}.zyl`) | Same gate; emitted IR has `br`/`switch` blocks, `icmp`/`fcmp`, bool locals and `print(bool)` |
| 1e-c | LLVM IR scalar types, casts and print (`bootstrap/llvm-corpus/{scalar_int,scalar_casts}.zyl`) | Same gate; all integer widths/signedness, `char`, `float`/`f32`, casts and `print` for all scalars |
| 1e-d | LLVM IR strings and references (`bootstrap/llvm-corpus/strings_refs.zyl`) | Same gate; string literals, `string`/`str`/`&str`/`&string`/`&mut string`, string `print`/`len`/`==`/`!=`, `push_str`/`push_char`, `as_str`, `&`/`&mut`/`*` |
| 1e-e | LLVM IR aggregates (`bootstrap/llvm-corpus/aggregates.zyl`) | Same gate; named struct types, tuples and fixed arrays, aggregate literals, field/index reads and writes, aggregate parameters/returns and copies, array `len` |
| 1e-f | LLVM IR slices and `Vec` (`bootstrap/llvm-corpus/slices_vec.zyl`) | Same gate; slice unsizing (`&[T]`/`&mut [T]`), slice/`Vec` `len` and indexing, `Vec::new`/`push` via `zyl_vec_ensure`, aggregate/string elements |
| 1e-g | LLVM IR ADT variants and drop glue (`bootstrap/llvm-corpus/enums_drop.zyl`) | Same gate; enum tag/payload layout and constructors, `tag`/`payload` reads and `&payload` places, generic ADT instantiation, `Vec`/`Map`/`ArenaVec`/`Box`/enum/tuple/large-array drop glue |
| 1e-h | LLVM IR user `Drop` impls (`bootstrap/llvm-corpus/user_drop.zyl`) | Same gate; `Drop::drop` forcing in stage-1 MIR reachability/pruning and drop glue dispatch before structural fields (structs, generics, enums, std sync types) |
| 1e-i | LLVM IR dyn trait objects (`bootstrap/llvm-corpus/dyn_traits.zyl`) | Same gate; `dyn`/`Box<dyn>` fat pointers, vtable globals with header slots, `dyn_cast`/`box_dyn`/`box`, `call_dyn` dispatch, default trait methods and vtable-driven `Box<dyn>` drop |
| 1e-j | LLVM IR runtime contracts and refinements (`bootstrap/llvm-corpus/contracts.zyl`) | Same gate; `contract_check` entry/return/invariant/refinement/strict-caller checks panic on false, `assume` elides, raw-pointer casts lower through `inttoptr`/`ptrtoint` |
| 1e-k | LLVM IR runtime bounds checks and panic cleanup unwinding (`bootstrap/llvm-corpus/{bounds,bounds_unwind}.zyl`) | Same gate; array/slice/`Vec`/string indexing checks panic through `zyl_panic_bounds`, live drop-type locals register cleanup glue, scoped drops remove entries, and panic unwinds innermost first |
| 1e-l | LLVM IR function values and closures (`bootstrap/llvm-corpus/closures.zyl`) | Same gate; `fn` types as opaque pointers, named-parameter local mapping, `make_closure` heap objects, `closure_cap` loads, indirect closure calls, `&mut`/nested captures |
| 1e-m | LLVM IR threads, sync, atomics, channels, nurseries, timing and `Rc` (`bootstrap/llvm-corpus/sync_threads.zyl`) | Same gate; mutex/RwLock guards, atomics, channels, thread spawn/join adapters, nursery spawn/join/cancel, `now_ms`/`sleep_ms`, `Rc` new/clone/data/release and `env_drop` capture cleanup |
| 1e-n | LLVM IR async poll lowering (`bootstrap/llvm-corpus/async.zyl`) | Same gate; `#poll` closures spawn through `zyl_poll_spawn` with state/result fields, poll-drop glues, `try_recv`/`try_join` readiness probes and `now_ms` |
| 1e-o | LLVM IR debug info and optimization levels (`llvm_dump [--debug-info] [-O0|-O2|-O3|--release]`) | Same gate; `--debug-info` emits `DICompileUnit`/`DIFile`/`DISubprogram`/`DILocation` metadata and per-instruction `!dbg` attachments (absent without the flag), `-O0` marks every definition `optnone noinline`, and plain/debug IR compiled at clang `-O0`/`-O2`/`-O3` matches stage 0 |
| 1e | LLVM IR text emission + driver | `--emit=llvm-ir` output compiles with `llc`; native binaries pass `tests/std` like stage-0 binaries |
| 1f | Lexer/parser diagnostics (`E0001`–`E0013`) | Error-corpus parity: codes, spans, messages, help and ordering match stage 0 on `bootstrap/error-corpus`, the sema corpus and `tests/std` (`bootstrap_diagnostics_match_stage0`) |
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

## Stage 1b — parser (landed)

`bootstrap/src/parser.zyl` is a direct port of `crates/zyl-parser`
(builder, parser core, expressions, items, statements, patterns, types,
precedence). It rebuilds the same lossless green tree as stage 0:
parallel vectors hold node kinds, spans and ordered children, and every
token (trivia included) is a leaf exactly once.

- `bootstrap/src/tokens.zyl` now also holds the shared tokenizer, with a
  `splice` used for `>>` splitting and for the re-lexed pieces of
  interpolated strings. Both mutations happen at or after the cursor, so
  already-emitted token ids keep their meaning.
- `bootstrap/src/nodes.zyl` carries the `NodeKind` integer tags.
  `bootstrap/src/parse_dump.zyl` parses argv files and prints a
  canonical pre-order dump: `<depth> N <NodeKind>\t<start>\t<end>` for
  nodes and `<depth> T <TokenKind>\t<start>\t<end>` for tokens.
- A child element is one int: the token id when non-negative,
  `-node_id - 1` otherwise. A checkpoint packs the enclosing child count
  and the current end offset into one int, so `start_node_at` can wrap an
  already-parsed left-hand side without a struct copy.
- The gate (`bootstrap_parser_matches_stage0`) parses the same corpus
  with `zyl_parser` at test time and requires an identical dump, so node
  kinds, child order and spans are pinned for the whole tree.

Deliberate stage-1b limits:

- **No diagnostics.** Error-recovery paths keep the stage-0 shape but
  report nothing; the corpus is valid, so the gate never reaches them.
  Diagnostics are 1f, together with the malformed-input corpus.
- **The interpreter cannot run it.** Like the lexer front end it reads
  files through `std::io`; the gate builds and runs a native binary.
- The recursion guard (`MAX_DEPTH = 200`) is carried over so adversarial
  nesting cannot overflow the stack even though the corpus never hits it.

## Stage 1c-i — name resolution (landed)

`bootstrap/src/sema.zyl` declares the module tree and resolves value
paths and locals, reporting the five name diagnostics stage 0 reports
with the same spans, labels, messages, help and structured fixes:
`E1002` unknown name (with stage 0's `nearest` suggestion and its edit),
`E1003` private item, `E1004` prelude shadowing, `E1005` duplicate
module item, and `E1006` same-block shadowing (`let`/parameters use
"shadowing in the same block", pattern bindings "duplicate binding",
both with a "first defined here" secondary label).
`bootstrap/src/check_dump.zyl` is the front end: it prints a canonical
dump per input

```
@@ <path>
<code>\t<start>\t<end>\t<label>\t<message>
sec\t<start>\t<end>\t<label>
help\t<text>
fix\t<description>
edit\t<start>\t<end>\t<expected>\t<replacement>
```

and takes `--std <dir>` to mount every `<dir>/*.zyl` as `std::<stem>`.

The gate (`bootstrap_resolver_matches_stage0`) checks every
`crates/zyl-sema/tests/corpus` case with stage 0: the `E1xxx` cases
must match byte for byte, and every other case must produce no `E1xxx`
diagnostic of its own. It also checks all of `tests/std` (clean in
stage 0) and requires no `E1xxx` output. Expectations are computed at
test time; no files are checked in.

Module and scope model: declaration tables are built per module (`fn`,
`struct`/`enum` with variant names, `type`, `const`, `trait`, `impl`
methods, `extern` members, inline `mod`); value paths resolve from the
current module; `crate::` restarts at the root; `Self::…` is accepted;
each block, closure, match arm, `for` and `if let`/`while let` pushes a
scope; parameters live in scope 0; an `arena` name binds as a local.

Deliberate stage-1c-i limits, each chosen so a miss is possible but a
false diagnostic is not:

- Only `PathExpr` value positions are resolved. Type paths, attributes,
  import trees and paths inside patterns are not, so an unknown variant
  in a pattern is not reported yet.
- A qualified path whose root resolves to a non-module item (an ADT,
  trait, or associated item) is accepted wholesale; unknown associated
  functions/variants are not reported.
- `std` is mounted from declarations only. Std bodies are never walked,
  and a miss inside a std module is accepted because stage 0
  synthesizes some items (`std::mem::size_of`, `std::thread::spawn`, …).
- `arena` names bind as ordinary locals because stage 0 does not infer
  the arena argument of `new_in`.
- Shorthand struct fields (`P { x }`) are not resolved; the long form's
  field initializers are.
- Contract clauses are walked with `result` bound in every clause, so a
  misplaced `result` in `requires` is not reported.
- Type checking is stages 1c-ii[a]/[b1]/[b2]: no `E2xxx`/`E8xxx`
  diagnostic is reported by this slice, and the gate only compares
  `E1xxx`.

## Stage 1c-ii[a] — signature diagnostics (landed)

`sema.zyl` now also checks the type nodes that appear outside bodies —
function signatures (parameters, return types, bounds), ADT fields and
variant payloads, alias targets, const annotations, and impl/trait/
extern members — and reports the five diagnostics stage 0 reports there
without needing expression types:

- `E2004` — a signature with no `-> T` (span: the function name).
- `E2013` — generic argument count for prelude ADTs, user ADTs and
  aliases, and for `dyn` traits (span: the first path segment, or the
  whole trait path for `dyn`); a zero-arity item given arguments says
  `` `<name>` takes no generic arguments `` instead.
- `E2014` — an array length that is not an integer literal, or one
  larger than `u64::MAX` (overflow is judged by digit count and
  lexicographic comparison, so no wide arithmetic is needed).
- `E2015` — a slice or `dyn` type used by value rather than behind a
  reference (`Box<dyn …>` arguments count as behind the box, as in
  stage 0).
- `E2016` — a root `main` returning neither `()` nor `Result<(), E>`
  (span: the function name).

`check_dump.zyl` gained `--only=<codes>` (comma-separated; a two-letter
entry such as `E1` is a prefix), so each gate compares only its own
codes. The gate (`bootstrap_signature_matches_stage0`) shares
`run_dump_gate` with the 1c-i gate and requires exact matches on the
five corpus cases plus silence everywhere else, `tests/std` included.

Deliberate stage-1c-ii[a] limits, again conservative (miss, never a
false diagnostic):

- Types inside bodies are not walked, so a bad generic count, array
  length or unsized type in a `let` annotation, cast or closure
  parameter is missed.
- An unresolvable type path (type parameter, `Self`, projection,
  unknown name) is accepted silently, matching stage 0's recovery type.
- `E2016` does not verify the `E: Error` bound, and an alias return
  type is accepted wholesale.
- Bounds (`E3xxx`), unused type parameters and every body diagnostic
  (`E2001`–`E2003`, `E2005`–`E2012`, `E2017`+, `E8xxx`) are 1c-ii[b].
- Messages that name a type (`E2015`, `E2016`) render it from syntax,
  folding `i64`/`f64` to `int`/`float` as stage 0's `ty_name` does.

## Stage 1c-ii[b1] — body type checking I (landed)

`sema.zyl` now has a structural type (`Ty`: primitives, ADTs by resolved
identity, refs/raw pointers, slices, arrays, tuples, fn types, type
parameters, `dyn`, never, and an error recovery type compatible with
everything) and a typed expression walk (`ty_expr` and friends) that
runs separately from the resolver pass. It types locals from
annotations and initializers, parameters from declared types, blocks
from their tail expression, and direct free-function calls through
their declared signatures (with simple generic substitution). On that
basis it reports, with stage 0's spans, labels, messages, help and
fixes:

- `E2001` — integer/float literals out of range for the expected type
  (decimal-string comparison, so `i128`/`u128` bounds need no wide
  arithmetic; unary minus is range-checked as a signed value).
- `E2002` — binary operands of mismatched types or an unsupported
  category (with stage 0's cast-insertion fix and its
  widening/narrowing/numeric-conversion direction), plus the unary
  `-`/`!`/`~` and dereference forms.
- `E2003` — a block yielding `()` through a trailing `;` where a value
  is expected (fix deletes the `;`; line:col computed from the source).
- `E2005` — `?` whose error type differs from the enclosing function's
  `Result<_, E>`.
- `E2007` — non-`bool` conditions of `if`/`while` and `&&`/`||`
  operands.
- `E2008` — assignment to a non-`mut` local (parameters included).
- `E2009` — at stage 0's `expect_ty` sites: let annotations, block
  tails, `return`, assignments, index types and literal mismatches
  (deduplicated by span and message, as stage 0).
- `E2017` — `break` with a value outside `loop`, and `break`/`continue`
  outside any loop.
- `E2021` — indexing `str` (and other unindexable primitives).

The gate (`bootstrap_body1_matches_stage0`) shares `run_dump_gate` and
requires exact matches on the ten corpus cases plus silence elsewhere,
`tests/std` included.

Deliberate stage-1c-ii[b1] limits (miss, never a false diagnostic):

- Method calls, field access and trait operator overloads return the
  error type, so mismatches routed through them are missed; calls
  through `Self::`/associated functions and std functions are not
  resolved to signatures either. Direct free-function calls are.
- An ADT-typed operand is assumed to possibly overload via a trait, so
  binary-operator mismatches on ADTs are silent.
- `E2009` is only emitted at the sites above; call-argument, field,
  cast-validity and branch-join mismatches are 1c-ii[b2].
- Pattern bindings are typed only where the scrutinee type destructures
  syntactically (tuples); struct-pattern fields bind as error.
- Raw-pointer arithmetic/indexing is typed but its `unsafe` diagnostics
  (`E5001`/`E5002`) are not in this slice.

## Stage 1c-ii[b2] — body type checking II (landed)

`sema.zyl` now types calls, field access, struct literals and `match`
patterns on the b1 `Ty`. ADT identity is `module_display::Name`, so
receivers and patterns resolve across modules. On that basis it
reports, with stage 0's spans, labels, messages, help and fixes:

- `E2006` — call arity for free functions, variant constructors,
  methods, builtins and local `fn` values (stage 0's singular/plural
  wording and help placement).
- `E2009` — `parse::<T>()` without a type argument, or with a type
  other than `int`/`float`/`bool`.
- `E2010` — calling a local whose type is not a function.
- `E2011` — unknown field on a resolvable struct/ADT receiver.
- `E2012` — struct literal missing a field (help points at `..base`).
- `E2019` — unknown method on a resolvable non-std ADT receiver.
- `E7003` — glob `import` (`*`), reported at the star.
- `E8001`–`E8005` — match exhaustiveness (missing variants or
  literals), overlapping arms, unreachable arms after a wildcard, and
  a `_` arm hiding future variants.

The gate (`bootstrap_body2_matches_stage0`) shares `run_dump_gate` and
requires exact matches on the eleven corpus cases plus silence
elsewhere, `tests/std` included.

Deliberate stage-1c-ii[b2] limits (miss, never a false diagnostic):

- A method name not declared in any `impl` block on a **std** type is
  silent: `Sender::send`, `Receiver::recv`,
  `Nursery::spawn_async`/`join_all` and friends are compiler
  intrinsics with no source declaration, so absence from the `impl`
  list is not evidence of a miss. `E2019` is therefore only reported
  on non-std ADTs, where the declared methods are exhaustive. A real
  typo on a std receiver is missed, not guessed.
- `dyn` receivers resolve trait declarations only; unresolved
  receivers fall back to the error type.
- `E2011`/`E2019` require a receiver whose ADT identity resolves;
  field access on primitives, tuples, slices and unresolved paths is
  silent.
- Pattern payload and field types come from the declared ADT shape; a
  payload of unknown type binds as error.
- Exhaustiveness treats an ADT's declared variant list as complete
  and folds duplicate literal keys by text.

## Stage 1d-i — MIR lowering, core subset (landed)

`sema.zyl` now carries a port of stage 0's `FnBuilder` and core
`lower_*` walks from `crates/zyl-mir/src/lower.rs`: locals, blocks and
statements are allocated in exactly stage 0's traversal order, places
are arena handles, and statements are stored as rendered text (stage
0's `Display` forms). `bootstrap/src/mir_dump.zyl` prints the same
text `zyl build --emit=mir` prints for a program (ADT header, then the
functions reachable from `main`). A text-level port of
`crates/zyl-mir/src/ranges.rs` runs after lowering and flips
`checked` off at the arithmetic sites the interval analysis proves
cannot overflow, exactly as stage 0's elision pass does.

The gate (`bootstrap_mir_matches_stage0`) requires byte equality with
stage 0's `--emit=mir` output over `bootstrap/mir-corpus` (arith,
calls, control, strings, structs, plus patterns from 1d-ii[a],
literals/elision from 1d-ii[b1], maps from 1d-ii[b2],
traits/arenas from 1d-ii[b3], closures from 1d-ii[b4] and
operators/to_strings from 1d-ii[b5], adapters from 1d-ii[b7] and
async from 1d-ii[b8] and stdlib from 1d-ii[b11]; the gate mounts
`--std` for both sides).
Expectations are computed by stage 0 at test time; no files are
checked in.

One stage-0 codegen bug surfaced and is worked around, not fixed,
here: `to_string()` on a `&str` receiver (a `&str` parameter, or a
string field reached through a reference) returns garbage in native
codegen. Stage 1 therefore clones strings through `copy_str`
(explicit byte copy) wherever the receiver would be a `&str` — notably
`ty_clone` and the elision parser. Worth a stage-0 fix in its own
right.

Deliberate stage-1d-i limits (miss, never a false divergence on the
corpus; unsupported constructs fall back to stage 0's error-unit
shape and record `mir_unsupported`). `match` lowering, pattern tests
and variant-argument inference left this list in 1d-ii[a]; the rest
still holds:

- No
  generic instantiation (generic fns are not seeded; calls to them
  fall back), no trait *methods* beyond the `Ord::cmp` sort
  comparator (1d-ii[b3]) and the operator traits (1d-ii[b5]), and
  no `dyn` dispatch/vtables, no contract emission
  (`requires`/`ensures`/`invariant` clauses are skipped), no extern
  fn seeding, no forced Drop/`Error::message` instances, and no
  `ZYL_UNCHECKED` force-unchecked mode. Arena blocks and `new_in`
  allocations (including `ArenaVec::new_in`) left this list in
  1d-ii[b3]; fn values and closures (fn-item thunks over duplicate
  instances, lambda-lifted captures) left it in 1d-ii[b4], except
  generic/method fn items as values, which stay misses (mutable
  captures landed in 1d-ii[b6]); operator overloads (`Add`/`Sub`/`Mul`/`Div`/
  `Rem`/`Neg`/`Eq`/`Ord`, binary, compound and unary, non-generic
  impls) and checker-inferred closure signatures left it in
  1d-ii[b5].
- Method calls cover inherent non-generic methods, the string
  intrinsic set (`len`, `is_empty`, `as_str`, `push`, `push_str`,
  `chars`, `bytes`, `split`, `trim`, `find`, `replace`; not `parse`),
  primitive `to_string` and wrapping/saturating arithmetic,
  `to_owned`/`into_owned`, and the container intrinsics `len`,
  `is_empty`, `get`, `push`, `pop`, `clear`, `extend`, `iter`, `sort`
  (plain, or `vec_sort_cmp` through a non-generic user `Ord::cmp`,
  1d-ii[b3]), `Vec::new`/`Map::new`, the `Map` methods
  `insert`/`get`/`contains`/`remove` (1d-ii[b2]), and the `Vec`
  adapters `map`/`filter`/`fold`/`sort_by` over closures
  (1d-ii[b7]). Not covered: `windows`/`chunks`, `sort` with a
  generic or default `Ord::cmp`, sync/atomic/channel/Rc methods,
  `&array`→`&[T]` slice unsizing, `Box<dyn …>` casts.
- `for` covers place/array/slice/range iteration; other iterables
  take the generic length path. `if`/`while`-`let` conditions still
  record `mir_unsupported`: stage 0's *checker* rejects every
  let-condition with `E2007` (`condition_head` requires `bool` and
  ignores the pattern), so its MIR let-pattern path is unreachable
  from a program that passes checking. Revisit when the checker grows
  let-conditions.
- Types render without the `@trait_id` on `dyn`, and type parameters
  render by name outside ADT-declared field templates (`$i` only
  there), pending generic instantiation.
- The elision pass runs on rendered text in an i64 interval domain
  (stage 0's `i128` domain is emulated by saturating `Add`/`Sub`/`Mul`
  endpoints and flagging the ones that escape: an escaped result still
  narrows like stage 0's clamp, while an escaped *wrapping* result
  falls back to the full range). `i128`/`u128` *types* never prove,
  div/rem/shift/bitwise evaluation is conservative (full range)
  outside the div/rem proven rule, `len` of an array local is its
  declared count and every other `len` is `[0, MAX]`, and `Rem` with a
  divisor endpoint `MIN` keeps its `MAX` magnitude bound.
  It flips exactly the site stage 0 flips on the corpus
  (`Result::Ok(x + 1)` under `x > 100`). Sweeps run in reverse
  postorder rather than stage 0's id order (same least fixpoint;
  widening is the only order-sensitive part and the corpus sites are
  insensitive) because id order needs one sweep per statement on
  sequential code, and unbounded sweep counts overflow the native
  stack in the stage-1 binary. Else-if chains lower iteratively
  (descend recording merges/results, then unwind) for the same
  reason — stage 0 recursion is exact but generated ladders like
  `nodes.zyl`'s `node_name` overflowed at depth ~50. Elision scratch
  state is hoisted out of the sweep loops for the same stack
  reason. Very large inputs (`bootstrap/src/sema.zyl` itself) are
  slow (minutes) rather than wrong: the text-level transfer re-parses
  every statement per sweep.

## Stage 1d-ii[a] — `match` and pattern lowering (landed)

`sema.zyl` gained stage 0's `lower_match` plus the test-side pattern
walks (`lower_pattern_test`, `lower_range_test`,
`lower_path_pattern_test`, `test_named_fields`) and the literal
pattern constants. The lowering keeps stage 0's exact shape: one
`body`/`after` block pair per arm, the arm failure chain built from the
last alternative backwards, tags read with `tag`, positional payloads
materialized with `payload`, named fields tested through
`test_named_fields`, guards lowered after the pattern binds, and the
exhausted arm list terminated with `unreachable`. Ergonomic `&Enum`
scrutinees test a deref copy while payloads bind references into the
original place, as stage 0 does.

`bootstrap/mir-corpus/patterns.zyl` pins the slice: literal, tuple,
struct, enum (positional and named payloads), or-patterns, range
patterns, guards, nested subpatterns, `name @`, `&Enum` matching and a
match nested in an arm body. The gate is the same
`bootstrap_mir_matches_stage0` and the corpus now has six files.

Two stage-0 findings, both reproduced rather than fixed:

- **Range patterns.** `lower_range_test` builds the comparison chain
  end-first, then sets `current = entry` *before* using `current` as
  the next test's success target. The start-bound test therefore lands
  in a block that only loops to itself: it is unreachable, so
  `1..=5` accepts `0`. `patterns.zyl` contains a range arm, so the
  gate pins the current shape; stage 1 matches block for block. Fixing
  stage 0 (`next` must be taken before `current` moves) is a separate
  change, after which the stage-1 port follows.
- **`if let` / `while let`.** The checker rejects let-conditions
  (`E2007`), so the MIR let-pattern path is dead. Stage 1 keeps the
  `mir_unsupported` miss for it instead of porting unreachable code.

The slice also fixed variant-argument inference: `Option::Some(3)`
passed where `&Option<int>` is expected previously lowered as
`Option<_>`. `lower_variant_call` now unifies payload *templates*
(a generic payload is a type parameter, matching stage 0's
`field_template`) against the lowered argument types, so the ADT's
type arguments are solved from the arguments when the expected type
does not determine them.

## Stage 1d-ii[b1] — constants and interval-analysis fidelity (landed)

A survey of `tests/std` against stage 1 showed three files differing by
two lines and nothing else; all three were stage-1 bugs, now fixed and
pinned by `bootstrap/mir-corpus/literals.zyl` and
`bootstrap/mir-corpus/elision.zyl` (the gate now runs eight files).

- **Wide integer literals.** MIR renders a literal from its digits, and
  the two integer-constant sites ran the value through `int`
  (`i64`), so `let big: int = 9223372036854775807;` printed
  `92233720368547758` — stage 1 silently compiled a different program.
  The literals now render through the checker's existing
  arbitrary-precision decimal conversion, so `int::MAX`, `u64::MAX`
  and the `u64` constants in `zyl-stdlib/src/hash.zyl` keep every
  digit. `parse_int_literal` (array lengths, small pattern bounds) also
  accumulated in `int` via a guard that stopped ten times too early and
  reported nothing; it accumulates exactly in `u64` and reports
  overflow instead of truncating.
- **`len` in the interval transfer.** Stage 0's `Rvalue::Len` on a
  local of array type is the declared count, which is what bounds a
  `while i < bytes.len()` counter. The stage-1 transfer had no `len`
  case, so the counter stayed full-range and `i += 1` kept its
  `checked`. `consts.zyl` now matches.
- **Escaping the interval domain.** Stage 0 computes interval math in
  `i128` and then clamps to the operand type, so a checked `p + 3`
  gives `[MIN+3, MAX]` and proves a later `p - 1` safe. The stage-1
  domain is `i64` and treated any escape as unmodelled. `Add`/`Sub`
  now saturate and flag the escaping side, which keeps the narrowing
  (and keeps "escaped" from ever reading as "in range"); an escaped
  *wrapping* result now falls back to the full type range, as stage 0
  does, instead of a merely clamped narrower one. `pointer.zyl` now
  matches. `Mul` still treats an escape as unmodelled.

## Stage 1d-ii[b2] — prelude `Map` intrinsics (landed)

`Map::insert`/`get`/`contains`/`remove` now lower through the existing
container-intrinsic dispatch, with the key/value types taken from the
receiver ADT's type arguments (`Map<K, V>` → `Option<V>` for
`insert`/`remove`, `Option<&V>` for `get`). `contains` follows stage 0
exactly: a `map_get` probe typed `Option<V>` (not `Option<&V>`), a
`tag` read, and an `==` against `0` (`u8`). Before this slice those
calls fell back to the error-unit shape, which is what kept
`tests/std/map.zyl` and the `Map` calls in `vec_drop.zyl` from
matching. `bootstrap/mir-corpus/maps.zyl` pins all four methods plus
`len`/`is_empty` (the gate now runs nine files); `tests/std` matches
go from nine files to ten, with no regressions.

## Stage 1d-ii[b3] — `Ord` sort dispatch and arena blocks (landed)

`Vec::sort` over an ADT element with a user `Ord` impl now emits
`vec_sort_cmp(place, slot)` (stage 0's `resolve_operator(elem,
"Ord", "cmp")`): the `cmp` entry is found by owner module/name and
trait, its seeded slot is recorded as a call so the impl method is
reachable and printed, and the comparator text carries the slot.
Primitive/string elements keep plain `vec_sort`; a generic or
default-method `cmp` has no seeded slot and stays a plain-sort miss.
(`tests/std/sort.zyl` now matches; stage 0 rejects sorting an ADT
without `Ord` with `E3013`, so the plain arm is unreachable there.)

Arena blocks lower as stage 0 does: a `*mut u8` handle
(`arena_new`), the block with the arena name bound on a per-function
stack, block scope drops, then `free_arena`. `ArenaVec::new_in(&name)`
resolves the handle by name (`arena_vec_new(_H, E)`) and the free
intrinsic `new_in(&name, value)` lowers to `arena_alloc(_H, _V)` typed
`&mut T`; an unbound name keeps the previous fallback. The arena
statement left the unsupported list. `bootstrap/mir-corpus/traits.zyl`
and `arenas.zyl` pin both (the gate now runs eleven files);
`tests/std` matches go from ten files to thirteen (`sort`,
`vec_drop`, and the whole `arena_vec` file), with no regressions.

## Stage 1d-ii[b4] — fn values and closures (landed)

Fn items used as values materialize exactly as stage 0: the
seeding pass never enters its instance table, so the fn-item path
appends a fresh duplicate instance of the target and a forwarding
thunk (`crate.f$fnthunk<dup>`: `($closure: *const (), args...) ->
target(args...)`); the use site emits `make_closure(thunk)`. Both
are deduped per target entry. Synthetic slots append after the
seeded placeholders in encounter order, so numbering matches.

Closures lambda-lift the same way: free variables in first-use
order (names bound by params, lets, match arms, loop variables or
nested closure params shadow) become captures — locals by value,
mutable references as-is — extracted in the body with
`closure_cap(_0, i, [fn(*const (), params) -> ret, cap tys...])`
into locals removed from scope drops (the environment owns them).
Bodies lower deferred, after the seeded functions, into the slot
reserved at the encounter (`make_closure(slot, caps...)`).
Mutable by-value captures landed in 1d-ii[b6]; generic/method fn
items as values stay `mir_unsupported` misses, as
do closure signatures stage 1 must infer for unannotated lets
(stage 0 records them in the checker). `bootstrap/mir-corpus/closures.zyl`
pins thunk dedup, plain and capturing closures, shadowing,
two-capture order and a closure returned from a function (the gate
now runs twelve files); `tests/std` matches go from thirteen files
to fourteen (`fnptr`), and `param_drop` narrows from 77 to 34 lines.

## Stage 1d-ii[b5] — operator overloads, inferred closure signatures, primitive `to_string` (landed)

Binary, compound and unary operators on an ADT receiver dispatch
to the user trait impl (stage 0's `resolve_operator`): the impl
entry is found by owner and trait, `&self`/`&mut self` receivers
reborrow the place (retracting the just-emitted copy), `&` rhs
parameters reborrow theirs, and results shape as stage 0 does —
`!=` negates the `eq` call (`!_N`), Ord comparisons compare the
`cmp` call against a `const 0`, arithmetic returns `lhs_ty`.
Generic or default-method impls stay plain-binary misses. The
checker now records each closure's inferred signature
(`ty_closure`'s computed `[params..., body]`, stage 0's
`closure_tys`) so unannotated closure lets type their MIR locals
and captures. Primitive `to_string` now covers `bool` receivers
(kind `TY_BOOL`, outside the `TY_PRIM` gate), and the elision
const parser requires the whole rhs to be digits so `const 2.5`
is not an integer constant — float arithmetic keeps `checked`,
as stage 0. `bootstrap/mir-corpus/operators.zyl` (446 lines) and
`to_strings.zyl` pin all of it (the gate now runs fourteen files);
`tests/std` matches go from fourteen files to sixteen (`param_drop`,
`fmt`), with no regressions.

## Stage 1d-ii[b6] — mutable closure captures (landed)

Mutable by-value captures go by `&mut` exactly as stage 0: at the
encounter a `&mut _local` temp is created and captured (typed
`&mut T`); in the body the capture binding is a `capture_ref`, so
its place is the deref of the capture local — reads copy
`*_cap`, writes store through it, compound assignment included.
Nested closures capture the `&mut` binding as-is. Synthetic
instances (duplicates and closure bodies) now lower in one
slot-ordered pass, matching stage 0's cursor: `current_fn` for
symbol purposes is the last *function* instance lowered, so a
closure nested in a closure body is named after that function,
not its lexical parent. `bootstrap/mir-corpus/closures.zyl`
gains a counter closure (`count = count + step; count += 1`) and
a doubly-nested `&mut` capture; `tests/std` matches go from
sixteen files to seventeen (`closures`), and `spawn_env_drop`
narrows from 215 to 140 lines.

## Stage 1d-ii[b7] — `Vec` adapter intrinsics (landed)

`map`/`filter`/`fold`/`sort_by` lower as stage 0's intrinsic arms:
the closure argument lowers with no expected type (its recorded
signature supplies the rest), `map`'s result element is the
closure's return type, `filter` keeps the receiver Vec type,
`fold`'s accumulator type is the init's type, and `sort_by`
returns unit. `bootstrap/mir-corpus/adapters.zyl` pins all four,
including a capturing `map` closure and a `map` to `string`
(the gate now runs fifteen files); `tests/std` matches go from
seventeen files to eighteen (`higher`), with no regressions.

## Stage 1d-ii[b8] — async lowering and the poll transform (landed)

Async calls spawn their body as a synthetic `$async` closure
instance over the arguments (parameters become captures), exactly
as stage 0's `spawn_async_call`; nursery `spawn_async` over a
direct async call registers that closure with `nursery_spawn`.
The poll transform is a text-level port of `suspend.rs` over the
lowered MIR: statement-text liveness finds locals live across
each suspend site (`sleep_ms`, `thread_join`, `chan_recv`),
blocks split into pieces plus check/first/setdl/chk/seg/store
blocks per site, live locals park in a synthesized `$pollstate`
struct ADT, and the function becomes `#poll` returning the
discriminant int. It runs after elision, as in stage 0.

Supporting work: `mir_dump` (and the MIR gate) gained `--std`
mounting. Std ADT header lines are captured syntactically at
mount time and rendered for referenced modules only (stage 0's
transitive `std::` scan, including its wildcard/turbofish
"all modules" rule), in `sources()` order. Nursery/thread
surface landed with it: `nursery_new`, `nursery_spawn`
(`spawn`/`spawn_async` with env-drop claiming), `nursery_join_all`,
`nursery_cancel`/`is_cancelled`, `thread_spawn`, `thread_join`
(`JoinHandle::join`/`.await`), `sleep_ms`.
`bootstrap/mir-corpus/async.zyl` pins two-suspend and
no-suspend async fns, await joins and nursery flows (the gate
now runs sixteen files); `tests/std` matches go from eighteen
files to twenty-one (`async_many`, `async_nursery`, `sleep`),
and `spawn_env_drop` narrows to 33 lines.

## Stage 1d-ii[b9] — spawn env-drop fidelity (landed)

`std::thread::spawn(closure)` lowers to `thread_spawn` with
env-drop claiming over the emitted `make_closure` statement;
`.await` on a direct async call resolves through the synthetic
handle type. The ADT header order is registration order: root
module ADTs (and inline modules) before std modules — stage 0
registers the root module first. The checker's `ty_method_call`
now types container `len`/`is_empty` (`Vec`/`ArenaVec`/`Map`,
Box-unwrapped) instead of error, which also fixes recorded
closure signatures whose bodies return those calls; a two-pass
MIR job fixup remains as a backstop for signatures still recorded
with an error return (re-lowering with the body's tail type and
patching enclosing `fn(...) -> _`/`JoinHandle<_>` locals).
`tests/std` matches go from twenty-one files to twenty-two
(`spawn_env_drop`), with no regressions.

## Stage 1d-ii[b10] — async methods, channels, std seed slots (landed)

Async method calls spawn like free calls (receiver becomes the
first capture), and `.await` on an async method call resolves
through the synthetic handle. Channel surface landed:
`std::sync::channel::<T>(cap)` (`chan_new` with turbofish elem),
`Sender::send` (`chan_send` -> `Result<(), T>`), `Receiver::recv`
(`chan_recv` -> `Option<T>`, a poll suspend site), `close` on
either handle. Prelude variant payload types now resolve
`Result::Err` bindings to the second type argument. Std seed
slots: stage 0 slots every mounted std fn with a body (or
extern), so synthetic numbering counts them — captured at mount
as a per-module count (non-generic own+owner rules, trait
methods always owner-generic via `Self`, extern-block members
counted) and reserved as placeholders after the root module's
seeded slots, for referenced modules only. `tests/std` matches
go from twenty-two files to twenty-four (`async`, `async_poll`).

## Stage 1d-ii[b11] — std fn body lowering (landed)

Seeded std fns now lower for real: at MIR lowering start, each
referenced std module is re-parsed and its seedable fns
(non-generic, with body or extern; trait-decl members never seed)
are registered as extra entries occupying their seeded slots in
`sources()` order. Calls to `std::<mod>::<fn>` (and assoc calls)
resolve to those slots; bodies lower in the slot-order pass with
the module's parser swapped in (`mem::swap`), so intra-std calls
and closures parent correctly. `std::mem::size_of::<T>()` /
`align_of::<T>()` are name-based intrinsics over the turbofish
type. Generic std fns stay misses (instantiation is 1d-ii[b12]).
Extern fns render as plain-name `external` stubs. Std ADT
variant payloads and fields resolve while their module's parser
is swapped in (mount now records `item_nodes`; `find_item_node`
refuses foreign parsers), and variant ADT ids follow the full
registration order. Also fixed a latent hang: `mir_symbol_for`'s
module-path loop never incremented its counter (invisible while
only root modules with empty paths were symbolled). Parser
switching is reparse-based (assignment drops the old parser):
moving a `Parser` value through `mem::swap` corrupts it under
stage 0's drop-on-assign native codegen. `tests/std` matches go
from twenty-four files to twenty-nine (`env`, `read_line`, `io`,
`json`, `determinism`).

## Stage 1d-ii[b12] — generic instantiation (landed)

Generic free fns are monomorphized on demand, mirroring stage 0's
`instance_for`. Each entry records its type-parameter names at
registration (`mir_entry_generics`, scope order) and seeding skips
non-empty ones, like stage 0's `fn_is_generic` filter. At a call
site whose callee is generic, the arguments lower against the
caller-instantiated formal types, the callee's *template*
signature (read with the current substitution cleared, as
stage 0's `mir_ty_template`) is unified with the concrete
argument locals (`mir_infer_subst`, stage 0's `unify_mir`), and
`mir_instance_slot` reserves a synthetic slot keyed on
`(entry, scope-order bindings)` so identical tuples share one
instance. Instance bodies lower in the slot-order pass with
`mir_cur_subst` set, which

- substitutes type-parameter references at resolution time
  (`mir_subst_param_ty` in `ty_of_type_node`, stage 0's `mir_ty`),
  so headers, locals and nested calls see concrete types, and
- appends stage 0's `__<mangled args>` symbol suffix.

`std::mem::swap::<T>` / `replace::<T>` therefore instantiate as
`crate.std.mem.swap__int` etc.; std generic entries register but
never take a seeded slot. The `mir_dup_slot` override became
`mir_slot_override` since instances use it too. Generic *methods*
and owner-generic impls keep their pre-b12 path (the next slice).
`tests/std` matches go from twenty-nine files to thirty-one
(`mem`, `process`).

## Stage 1d-ii[b13] — typed receivers (landed)

`self: &P` / `self: &mut P` (and the `&Self` / `&mut Self`
spellings) put the `&` inside the parameter's type node, so the
direct-token receiver probe missed it and the value branch
overwrote the declared type with the pointee: the signature
printed `self: P`, the body dropped the receiver, and call sites
passed a `P` by value where stage 0 passes a pointer. Stage 0
derives the kind from the *resolved* type
(`resolve_param`: a `Ty::Ref` receiver becomes
`SelfRef`/`SelfMutRef`), which is now mirrored in both
`mir_lower_function` (with `&Self` mapped to the owner type) and
`mir_self_kind_of` for cached std entries. Receiver reborrows in
chain bodies (`self.bump()` from `&self`) line up once the kind
is right. Corpus: `mir-corpus/receivers.zyl`; `method_chains`
now matches byte for byte, taking `tests/std` to thirty-two
matching files.

## Stage 1d-ii[b14] — generic methods (landed)

Owner-generic impls now monomorphize per receiver instantiation, as
stage 0 does. Every fn entry records its owner type
(`mir_entry_owner_tys`) and its scope names are the owner's parameters
followed by its own (`mir_scope_names`, stage 0's `fn_scope_names`);
trait members see `Self` first, then the trait's parameters, and impl
methods see the impl's. A non-empty scope name list makes the entry
generic, so it is never seeded, and trait declarations stay out of the
instance path (they have no bodies). Std impl methods are no longer
filtered out at mount time when their impl is generic: they register
with the owner parameters in scope order, which keeps the seeded-slot
accounting right (stage 0 counts every mounted std fn with a body)
while a generic one still takes no seeded slot.

At a method call site the receiver pins the owner's parameters
(`mir_infer_method_subst` over the receiver's deref'd type, stage 0's
`instantiate_call` with `skip_self`), then the arguments bind the
rest — including a parameter of a `fn(&T) -> U` argument, which is
what makes `map<U>` monomorphize. Arguments lower against the
caller-instantiated formal types (`mir_subst_tys`), so a call inside
another instance sees concrete types. Instances are keyed on `(entry,
scope-order bindings)` and mangled with every bound argument
(`crate.Slot.map__int_int`). Inside an instance body `Self` resolves
to the substituted owner type through `mir_cur_selfs`, so signatures,
receiver types and `Self`-typed locals print concrete types.

Fn items used as values now take their own signature with type
parameters bound from the expected `fn(...)` type (`mir_fn_value_ty`,
stage 0's `make_fn_value`) instead of adopting the expected type.
Inside a generic call the expected type is a template
(`fn(&T) -> U`), so adopting it left the caller's `U` unbound and
`b.map(bump)` printed `U` where stage 0 prints `int` — the divergence
the corpus caught.

Corpus: `mir-corpus/generic_methods.zyl` covers an owner-generic
`Slot<T>` (`new` via the expected type, `&self`/`&mut self`/owning
receivers, a `map<U>` with a fn argument), a two-parameter
`Pair<A, B>` and a free fn passed as the `map` argument.

Probed against `tests/std` under a memory cap after this slice:
`set` now matches byte for byte (thirty-three files). `deque` and
`fs` complete but diverge narrowly — `deque` only in `checked` flags
on `len - 1`-style subtractions inside generic instances (the
interval analysis does not prove them there yet), `fs` only in a
missing slice-unsizing step (`&[u8; 4]` where stage 0 materializes
`[u8]` + `&[u8]`). `vec` still misses the `windows`/`chunks`
desugaring (error-typed locals where stage 0 lowers index loops),
and `string` still misses the `parse::<T>()` desugaring. `sync` and
`hash` run away (allocation grows past a 400 MB cap without
finishing in 30 s) and are not claimed. `hash_stress` and
`hashset_stress` diverge before that point: the bodies of the file's
own `impl Eq for D` / `impl std::hash::Hash for D` are never emitted
(stage 0 registers them as fn 1 and fn 2, right after the ADT), so
every later slot index shifts.

Deliberate stage-1d-ii[b14] limits (miss, never a false divergence):

- Generic *fn items* used as values (`let g = generic_fn;`) stay
  `mir_unsupported` misses: the fn-value path reserves a thunk over a
  seeded target, and a generic target has no seeded slot.
- Default trait methods (members with no impl entry) stay misses,
  as before.
- `dyn` receivers still resolve declarations only, never instances.

## Stage 1d-ii[b15] — sync intrinsics, slice unsizing, elision fidelity (landed)

The std sync surface lowers to its runtime rvalues
(`mir_lower_sync_method`, stage 0's intrinsic arms): `Mutex::lock` /
`RwLock::read|write` → `sync_lock_*`, guard `get`/`get_mut` →
`guard_data`, `unlock`/`release` → `guard_unlock_*`, `Mutex::new` /
`RwLock::new` → `sync_new`, atomics → `atomic_new/load/store/
fetch_add/cas`, with `mir_recv_place` receiver places. Qualified std
variants (`std::sync::Ordering::SeqCst`) resolve through the prefix
type path (`mir_resolve_variant` cross-module arm). `&array` where
`&[T]` is expected materializes the slice struct first
(`slice _x` then `&_slice`, stage 0's unsizing arm in `lower_unary`).

Three elision-fidelity fixes fell out of probing `tests/std`:

- Elision now runs on reachable functions only. Stage 0 elides the
  whole program, but flips in unreachable bodies are invisible in
  the printed slice; skipping them took `sync`-family probes from
  never-finishing to seconds. (Lowering still seeds every std body,
  as stage 0 does — that, not elision, is now the cost centre.)
- Every `len` result is bounded `[0, i64::MAX]` in transfer, field
  places included (`len _0.0`); previously only plain locals were
  bounded, so `len - 1` in `Deque` instances stayed checked.
- Truthy `<` refinement does bound the counter, but only when the
  counter's incoming interval is already wide. Stage 0 elides
  `i = i + 1` in `while i < bound` when `i` starts from a parameter,
  an arithmetic result or a call (`fill` in
  `tests/std/ref_containers.zyl`: `let mut i = from`) and keeps it
  checked when `i` starts from an integer literal (`fnv1a`'s
  `let mut i = 0`; probes with 0, 5 and -5). `i = i * 2` from 0
  still elides, because that interval stays exact. Generalising the
  literal case into "no tightening from a domain-max bound" switched
  off elision stage 0 does perform and cost `ref_containers` its
  match (one `checked +` too many in `fill`).

Two smaller fidelity fixes from the same probes: primitive trait
impls dispatch by owner name (`impl Hash for int` — stage 0 resolves
them despite the non-ADT receiver) and print bare symbols
(`crate.std.hash.hash`, no owner segment, since `self_adt` is
`None`); struct-literal field expectations are decided from the raw
template (a field mentioning the ADT's parameters gets no expected
type even inside an instance, so `HashMap::new()` there keeps
`HashMap<_, _>`), argument reborrows fire against a still-parameter
expected type, and `Vec::new`/`Map::new` fall back to the positional
instance binding (stage 0's `mir_ty` on the template).

Corpus: `mir-corpus/sync.zyl`. `tests/std` matches go from
thirty-three to thirty-six files: `sync`, `fs`, `hash` and `deque`
join, and `ref_containers` leaves. All verified byte-for-byte under
a 400 MB–1 GB / 30–150 s guard. The losing file was not caught at
the time — the ladder row below claimed thirty-seven — and only
showed up in the per-file sweep after b16.

Remaining known gaps: `vec` (`windows`/`chunks` desugaring),
`string` (`parse::<T>()` desugaring), and perf — `hash` alone takes
~55 s and ~700 MB in `mir-dump` (seeded-std lowering plus elision
sweeps); `hash_stress` exceeds a 1 GB cap and is not claimed.

## Stage 1d-ii[b16] — vec windows/chunks (landed)

`Vec::windows(n)` / `Vec::chunks(n)` lower through
`mir_lower_windows_chunks`, a port of stage 0's desugaring into
index loops over the existing vec rvalues: a size guard
(`n > 0`, else the empty result), a head condition (`i + n <= len`
for windows, `i < len` for chunks), an inner fill loop pushing
`vec[i + j]` into a fresh inner vec, `vec_push` of the inner vec
onto the result, and a step of 1 (windows) or the clamped chunk
size `min(n, len - i)` (chunks, via a small/big join). Zero size
yields the empty result, as stage 0 documents.

`mir_place_ty_of_expr` learned the result type
(`Vec<Vec<T>>` for a `Vec<T>` receiver) so chained calls like
`g.windows(9).len()` type their receiver instead of falling
through to an error unit without lowering it.

Corpus: `mir-corpus/adapters.zyl`, extended. `tests/std` matches
go to thirty-seven files (`vec` joins; `ref_containers` had already
fallen at b15).

## Stage 1d-ii[b17] — parse desugaring (landed)

`s.parse::<T>()` lowers through `mir_lower_string_parse`, a port of
stage 0's desugaring: the result defaults to `None`; bool packs the
chars as base-256 digits and compares against `true`/`false`
(len ≤ 5 guard); numeric scans char by char into an i128
accumulator (int) or a float accumulator with a divisor (float),
handling one leading `-`, rejecting a second `.` for floats and
any `.` for ints, and range-checking the magnitude against
`i64::MAX` / `|i64::MIN|` before casting to `int`.

Two latent stage-1 defects surfaced and were fixed on the way:

- `mir_parse_digits`' saturation check overflowed i64 on exactly
  `9223372036854775808` (`v == 922337203685477580` with final digit
  8): the boundary digit now saturates first (`> 7`). Standalone
  that overflow panics cleanly; inside the elision threshold scan
  it corrupted the heap (`0xC0000374`).
- Two switches in the numeric arm had case/default inverted
  (`seen_dot` at finish and float `dot_bad`); both now match
  stage 0's `Switch` shapes.

Corpus: `mir-corpus/strings.zyl`, extended with int/bool/float
parses. A six-parse synthetic probe also matches byte-for-byte
(43 s / 760 MB — elision over one fn with six desugarings). No new
`tests/std` file is claimed (the count stays at thirty-seven):
`string` exceeds a 1.2 GB cap in the
guarded probe purely on cost (seeded-std lowering plus elision
sweeps re-parsing statement text). That perf work is b18.

## Stage 1d-ii[b18] — lowering/elision perf (landed)

Seeded-std lowering no longer re-parses a std module for every
function: `mir_ensure_parser` swaps the live parser only when the
module changes (seeded slots come grouped by module), with explicit
ensures at dup/instance/closure slots and a restore afterwards.
Elision sweeps reuse per-statement parses (`mir_el_parts`,
`mir_el_bins`) and per-block successor lists (`succs_full`) computed
once per function; statement texts are immutable until the recording
pass flips proven sites after its loop, so the caches stay valid.
Guarded probes: `sync` 17 s/310 MB → 4 s/67 MB, `hash` 54 s/706 MB →
30 s/361 MB; the MIR gate drops from 204 s to 113 s.

The b15 `<`/`<=` refinement restriction also regressed
`ref_containers` (`fill`'s `i = i + 1` stayed checked where stage 0
elides): tightening from a domain-max bound does happen in stage 0
when the induction variable's interval already reaches its type
minimum (full-range, param-initialized), but not for
const-initialized counters widened to the max (`fnv1a`, `while i <
n` from 0). `mir_refine_cmp` now applies the bound in exactly the
first case (`llo == type_range(lhs).lo`), which matches stage 0 on
`fill`, `fnv1a`, `total` and minimal loop probes;
`ref_containers` matches again (38 of 41 files under the 1 GB guard;
39 unguarded, see the elision-fidelity section). b20 later replaced
that gate: stage 0 does refine in both cases, and what keeps
`fnv1a` checked is the body widening's threshold snap.

## Stage 1d-ii[b19] — trait-bound dispatch (landed)

Calls on instantiated type arguments (`key.hash()`, `== *key`
inside `HashMap<K, V>` bodies instantiated at `K = D`) resolve to
the concrete type's own impls in the module that declared them.
The failure was parser-relative name/signature reads: during a std
body's lowering the live parser is the std module's tree, so entry
names and signatures read through it for root-module entries
(`impl Hash for D`) produced garbage and the calls fell through to
error units.

Fixes, all in `sema.zyl`:

- `mir_entry_names` caches every fn entry's name at registration
  (root names filled in `mir_register_std_fns` while the root
  parser is live; std names at collect time). `mir_entry_name`,
  `find_method` (via it), `find_fn_entry`,
  `mir_resolve_fn_entry`, `mir_trait_op_entry` and the `Ord` cmp
  search read the cache, falling back to the live parser only
  before MIR registration (checker passes), where it is correct.
- Cross-module signature reads ensure the entry's own parser:
  the generic method arm computes self-kind/templates/return
  under `mir_ensure_parser(entry.module)` and restores the
  caller's parser before lowering receiver/arguments;
  `mir_place_ty_of_expr` does the same for method returns; the
  binary/compound/unary operator paths do the same for
  self-kind and parameter types (so `Eq::eq` receivers reborrow
  (`&place`, `&*_key`) instead of passing the by-value copy).
- Elision transfer now evaluates Div/Rem/Shl/Shr/bitops with
  stage 0's bounded intervals (divisor corners, remainder
  magnitude bound, in-range shift corners, bitop sign rules)
  instead of the full range. That is what proves
  `sum = (sum * 31 + key) % 1000003` re-bounds `sum` each
  iteration, eliding the `sum + 1` in `hashset_stress` main.

Corpus: `mir-corpus/bounds.zyl`. `tests/std` matches go to
forty files (`hashset_stress`).

## Stage 1d-ii[b20] — elision fidelity (landed)

`tests/std` closes: all forty-one files match byte for byte,
`string` last and off by a single `+`/`checked +` on `main`'s
`j = j + 1` under `while j < view.len()`.

The cause was stage 0's widening thresholds, not the loop (traced in
a scratch `zyl-mir` worktree with the analysis instrumented). A
block whose successor can reach it counts as a loop head, and that
includes the loop *body*, because its back edge returns to the
header, so the body is widened on every edge arrival. The truthy
guard refines the counter to `hi = MAX - 1`; the widening snaps that
up to the first collected threshold above the previous `hi`, and
with no threshold near `i64::MAX` the snap is the type max, `hi + 1`
overflows and the add stays checked. A single integer literal at or
above `i64::MAX - 2` anywhere in the same function puts `MAX - 1` in
the threshold set, the body rests there, and the add elides. Probes
agree: `…805`, `…806` and `…807` elide, `…803` and `…804` stay
checked (the snap crawls up the threshold list and falls off the top
to `MAX`). `string`'s `main` collects those constants from the
inlined `parse::<int>()` overflow checks
(`const 9223372036854775807`, `const 9223372036854775808`), which is
why stage 0 elides there while literal-init replicas without a parse
stayed checked in both engines.

Two changes, both in `sema.zyl`:

- `mir_refine_cmp` tightens the lhs upper bound unconditionally
  again (`hi = min(hi, rhi - 1)`). b18's `llo == type_range(lhs).lo`
  gate was a proxy for the body snap; on a literal-initialised
  counter (`lo = 0`) it switched the refinement off where stage 0
  keeps it, and that was the whole `string` miss.
- Threshold collection skips the `±1` neighbourhood of a constant
  that did not fit `i64`. `mir_parse_digits` saturates at its
  maximum, and stage 0's exact value above the type range can only
  act as a snap target no add ever passes; the saturated pair
  injected `MAX - 1` and pinned `fnv1a`'s counter in
  `hashset_stress`, the faithful refinement's one over-elision.
  `mir_parse_digits` now returns a fourth slot for the saturation
  flag and `mir_const_int_value` forwards it.

Per-file sweep, unguarded: forty-one of forty-one match
(`hash_stress` 151 s, `string` 141 s, `hashset_stress` 58 s). The
MIR gate stays green (7 tests, 327 s).

Residual risk, recorded rather than fixed: the sweep orders still
differ (stage 1 in reverse postorder, stage 0 in block-id order), and
the snap depends on the sequence of refined values a loop head sees.
No corpus file is sensitive to that today; a file where the two
orders hand the body blocks different arrival orders would show up as
first-dump divergence, which is what the gate reports.

## Stage 1d-ii[b21] — elision perf (landed)

Measured before changing anything, because the gate cannot see cost.
Stage 0 compiles `string.zyl` to MIR in 1.26 s; stage 1's dump of the
same file took 141 s. Instrumented sweep counts (scratch worktree, one
`TRACE blocks locals sweeps` line per elided function) showed stage 1
doing *less* work than stage 0: `main` runs 34 sweeps over 7 344
block-transfers where stage 0 runs 81 sweeps over 17 496. Per
block-transfer that is 12.7 ms against 72 µs — a 176× constant factor,
not an algorithmic one, so "convergence speed" was the wrong lever.

The factor was `mir_type_range`, called inside the widen loop once per
local per successor per block per sweep. It began with `ty_clone(t)`,
a deep type copy, and returned a fresh `Vec<int>`; `string`'s `main`
has 556 locals, so one sweep asked for the same 556 ranges 216 times —
about 4.1 M calls over the fixpoint. Stage 0 reads `type_range` as a
copy type (`Interval`), which is why it never pays this. Hoisting
the call out of the loop was the whole difference: dropping the type
clone took the file from 93 s to 61 s, and reading the cached range
instead took it to 9 s. No other invariant of the sweep changed.

Two fixes in `sema.zyl`:

- `mir_elide_fn` fills `mir_el_ranges` (one `Vec<int>` per local) once,
  before the fixpoint, and the widen loop, the `top` state build and
  every in-sweep `mir_type_range` call site read that cache. The ranges
  depend only on the function's local types, so the value is identical
  to the old per-call computation.
- `mir_type_range` walks ref layers by reference instead of
  `ty_clone`-ing each one.

Per-file sweep, unguarded: forty-one of forty-one match, worst case
`hash_stress` 9.1 s (from 151 s), then `hashset_stress` 8.0 s
(58 s), `string` 7.3 s (141 s), `vec` 5.2 s (56 s). Peak working set,
sampled while the process ran: `string` 68 MB, `hashset_stress`
100 MB, `hash_stress` 99 MB. The gate inherits the gain: 7/7 in
173 s, down from 327 s at b20.

The earlier ledger line that these three files "exceed a 1 GB guard"
does not reproduce as a memory ceiling: b20's peak on
`hashset_stress` was 512 MB, and b21's is 100 MB, so most of that
peak was the per-call allocation this slice removed. What did exceed
any practical bound was time.

## Stage 1d-ii[b22] — extern declarations (landed)

The b21 ledger said the next slice was "remaining MIR constructs
(closures, generics, traits, async)". Before picking one, the gap was
measured: a sweep of all 196 `.zyl` files outside `bootstrap/`
(`tests/`, `crates/`, `bench/`, `examples/`, `bootstrap/mir-corpus/`)
against stage 0's `--emit=mir`, comparing only the 124 files stage 0
accepts (the other 72 are diagnostics fixtures or std sources that do
not stand alone). 101 matched, 23 diverged.

A miss inventory (`mir_unsupported` is a first-wins marker that
nothing prints, so a scratch worktree printed it after `mir_run`)
named the reason for 10 of the 23: four `zyl-stdlib` sources (`fs`,
`io`, `mem`, `process`) and three `tests/ffi` files (`c_abs`,
`call_mini`, `platform`) all reported *"generic or unseeded callee"*,
two reported *"generic or trait method"*, and two *"dyn method
calls"*. The rest diverged silently — stage 1 ignored the construct
without recording a miss.

The largest named group had the smallest cause: stage 0 seeds every
`extern` declaration as a body-less `Function { is_extern: true }`
(`lower_program` skips only body-less fns that are not extern). Stage
1's std registration already built such stubs (`mir_std_externs`), but
root-module externs never got a slot, so a call to one looked like an
unseeded callee and lowered to a `const ()` placeholder. The parser
puts no token on an `extern` block member, so the root check is
structural — no body and not a trait declaration, the only bodyless
fns a root module can hold — and the per-entry flag is now
`mir_entry_externs` (indexed by fn entry, not just std entries).

- `mir_lower_extern_stub` builds the `external` function once; the
  root seeding loop and the std slot pass both use it. Externs take
  slots in declaration order like any fn, including ones nothing
  calls (they shift later numbering but are pruned from the printed
  reachable slice exactly as stage 0 prunes them).
- `bootstrap/mir-corpus/ffi.zyl` pins it: an `extern "C"` block with
  pointer and scalar params, the one-line `extern "C" fn …;` form, an
  uncalled declaration occupying a slot, and an extern called from a
  helper as well as `main`.

With the change, `c_abs`, `call_mini`, `platform` match, and so do the
four std sources — `fs` (2.4 s), `io` (2.6 s), `mem` (5.9 s),
`process` (2.4 s) — so seven of the 23 divergences go away and the
miss count drops from 10 to 3. (`tests/ffi/raw.zyl` was in the FFI
group but stays divergent: its `peek` has a `requires` clause, a
different construct.)

Wide sweep rerun, unguarded (197 files now, the new corpus file
included): 109 match, 16 mismatch, 72 rejected by stage 0 unchanged
(was 101 / 23 / 72). `tests/std` stays 41/41 and the gate is 7/7
green with twenty-three corpus files.

## Stage 1d-ii[b23] — dyn trait objects (landed)

The largest remaining measured group was trait objects and trait method
roots (7 files). Four of them exercise `dyn` directly: `shapes` and
`dynmut` name `dyn` method calls as a miss, `boxdyn` and `boxdrop` hit
"generic or trait method". The other three (`indexmut`, `operators`,
`traits`) dispatch through trait impls; `traits` needs only the
per-receiver default-method instances added here, while `indexmut` and
`operators` are indexing-operator dispatch and stay open.

Stage 0's reference behavior, reproduced here in full:

- Trait ids come from the prelude registry (`Add`..`Drop`, ids 0–11,
  with `Ord: Eq`) followed by source trait declarations in declaration
  order. A `dyn Trait` type prints as `dyn Trait@<id>`, and `&dyn` /
  `&mut dyn` collapse to the bare `dyn` type (raw pointers do not).
- A trait's object-safe slot names (`dyn_slots`) are its own non-generic
  methods in declaration order, then those of its supertraits
  recursively, deduplicated by name (first wins). A `dyn` call looks the
  method up across that chain, takes the slot position, and emits
  `call_dyn _recv.slot(args)` with the receiver copied to a tracked temp.
- Vtables are built on first use and keyed by `(trait id, concrete
  type)`. Each slot resolves the concrete type's method exactly like a
  static call (inherent methods first, then trait impls in declaration
  order, using the impl's own method or the trait's default with a
  body), falling back to 0. The `drop` slot is kept only when the
  resolved `drop` takes `&mut self`. A vtable prints as
  `vtable Trait@id Type [slots] drop <fn|none>`, and its slot targets
  — not its drop function — join `main` as reachability roots, which is
  what finally roots impl methods reached only through `dyn`.
- Default trait methods are instantiated per receiver: the impl's
  method instance is `crate.is_empty__Circle(&self: &Circle)`, with
  `Self` and `&self` resolved to the concrete type. A static call on a
  concrete receiver that lands on a default method goes through that
  same instance slot; the vtable points at it too.
- Casts lower to `dyn_cast _N as vtable K` when the target is
  `&dyn`, and `box_dyn _N as vtable K (Concrete)` when the target is
  `Box<dyn>` (plain `box _N (Concrete)` otherwise).

In stage 1: `declare_trait` records each trait's supertraits, slot
names and declaration entries; `ty_of_type_node` gives `dyn` types their
`Trait@id` key and drops non-pointer reference layers around them;
`mir_vtable_for` builds and deduplicates vtables; `mir_lower_method_call`
dispatches `dyn` receivers through `call_dyn` and instantiates static
default-method calls; `mir_lower_function` binds `Self` from the
instance substitution; `mir_render_program` roots vtable slots and
prints the vtables. `bootstrap/mir-corpus/dyn.zyl` pins the slice: a
trait with a default method, an impl that overrides it, a `Drop` impl,
a `&mut dyn` cast, a `Box<dyn>` cast and static default calls.

With the change, `shapes`, `dynmut`, `boxdyn` and `boxdrop` match, and
so does `traits.zyl`: its static default-method calls
(`r2.is_empty()`, `a.le2(&b)`, `w.tag()`) lower through the new
per-receiver instances (`is_empty__Rect`, `le2__Vec2`, `Wrap.tag__int`),
whose bodies then root the impl methods.

Wide sweep rerun, unguarded (197 files, the new corpus file included):
114 match, 11 mismatch, 72 rejected by stage 0 unchanged (was
109 / 16 / 72). `tests/std` stays 41/41 and the gate is 7/7 green
(277.79 s) with twenty-four corpus files.

## Stage 1d-ii[b24] — contracts and refinements (landed)

Seven files were the measured contract group; `tests/ffi/raw.zyl`
was the last FFI divergence. Stage 0's reference behavior, reproduced
here:

- `requires` clauses emit `contract_check` at function entry (after
  parameters are bound, before the body). Every `N_CONTRACT` child of
  the function whose word is not `ensures` participates. The message
  is `contract violated: <word> <trimmed expr text> in `<fn>``.
- `ensures` clauses emit at the fallthrough return (after the body and
  before outer-scope drops, only when the current block is reachable
  and not terminated) and on each explicit `return` (after lowering
  the returned value and before drops). Each clause pushes a scope,
  binds `result` directly to the return local without drop tracking,
  lowers the condition as `bool`, pops the scope, then emits the
  check.
- A loop `invariant` is an `N_CONTRACT` statement inside a block: its
  condition is lowered in place at that statement point and a
  `contract_check` is emitted if the block is not terminated. The
  message uses the enclosing function name.
- A valid refinement alias (`type Name = int where lo..=hi;`, with
  `..` inclusive or exclusive and integer/unary-minus bounds) is
  registered as a single-field struct ADT (`value: int`, public,
  zero generic params, module display prefix, struct line in the ADT
  header). Calling the alias name lowers to two unchecked bounds
  checks — `!(value < lo)` and `value <= hi` — with message
  `refinement violated: value outside `<lo>..=<hi>` in `<Name>``,
  then `struct <adt_id>(value)`. Negative bounds print their 64-bit
  masked unsigned decimal as stage 0's `Constant::Int` does.
  Accessing `.value` uses the synthetic field.
- `@level(strict)` (and `prove`) callers re-check the callee's
  `requires` clauses at the call site after lowering arguments: the
  callee's module parser is swapped in, its parameters are bound
  directly (no drop tracking) to the argument locals, each clause is
  lowered with the callee's name in the message, and the caller
  parser is restored. Generic callees are skipped.

In stage 1: `Checker` tracks the current fn name/node/module/level;
`mir_fn_level` reads preceding `@level(...)` attributes from the
parsed tree; `mir_emit_fn_contracts`, `mir_emit_caller_requires`,
`mir_refinement_bounds`, `mir_literal_int_node` and the `N_CONTRACT`
block arm reproduce the checks; `declare_alias`, `adt_fields`,
`mir_render_adt_line`, `mir_lower_call` and `ty_call` handle
refinements. `bootstrap/mir-corpus/contracts.zyl` pins all of it:
inclusive, exclusive and negative refinement bounds, entry
`requires`, tail and explicit `ensures`, an invariant loop, a
raw-pointer `requires`, and a `@level(strict)` caller.

Deliberate current limits: `@level(prove)` discharge is not ported
(stage 1 always emits `contract_check`, not `assume`), malformed
refinements stay plain aliases without the `E6003` diagnostic, and
caller-side `requires` are hooked for ordinary/async free calls only
(not method calls or nursery direct calls).

Wide sweep rerun, unguarded (198 files; no new corpus file yet in the
main checkout): 122 match, 4 mismatch, 72 rejected by stage 0
unchanged (was 114 / 11 / 72). `tests/std` stays 41/41 and the gate is
7/7 green (106.31 s) with twenty-five corpus files.

## Stage 1d-ii[b25] — indexing operator dispatch (landed)

Both remaining operator-dispatch files (`tests/generics/indexmut.zyl`
and `tests/generics/operators.zyl`) differed only on ADT trait
indexing. Stage 0's reference behavior, reproduced here:

- `base[i]` on an ADT base resolves `Index::index` first and falls
  back to `IndexMut::index_mut` only when no `Index` impl exists. The
  lookup matches the concrete non-declaration impl method by owner
  module/type, trait name and method name.
- The index expression is lowered first, then the base place (unboxed).
  The receiver argument mirrors operator calls: an existing `&T` place
  or a by-value receiver copies the base place, otherwise `&base` (for
  `Index`) or `&mut base` (for `IndexMut`) is assigned as a reference
  temporary. The impl method is called with that receiver and the index
  local; its returned reference local is dereferenced to form the
  indexed place. Reads therefore copy `*_ref`, writes assign through
  `*_ref = value`, and taking a reference borrows the dereferenced place.
- Typing an indexed expression yields the element type obtained by
  dereferencing the resolved impl method's declared return type.
- Calling the impl roots the method through the call slot, so the
  `Pair.index`/`Bag.index`/`Pair.index_mut` bodies are emitted as stage
  0 emits them.

In stage 1: `mir_lower_place`'s `N_INDEX` arm emits the trait call and
returns `mir_place_deref(mir_place_local(call))`; `ty_index` and
`mir_place_ty_of_expr` resolve the element type from the impl's return
type. `find_trait_op_entry` was split out of `mir_trait_op_entry` so
checking can resolve an impl before lowering seeds a slot, and
`mir_entry_ret_ty` reads a method's return type with its module parser
swapped in. `bootstrap/mir-corpus/indexing.zyl` pins `Index` reads and
writes on a type with both impls, `Index`-only reads, and an
`IndexMut`-only write.

Deliberate current limits: indexing dispatch reuses the operator trait
lookup and thus resolves concrete non-generic impl methods only
(generic/default impls are misses), and the element type is read from
the concrete impl signature without generic substitution.

Wide sweep rerun, unguarded (200 files, including the new corpus
file): 126 match, 2 mismatch, 72 rejected by stage 0 (was 122 / 4 /
72 at b24). `tests/std` stays 41/41 and the gate is 7/7 green
(170.57 s including the rebuild, 150.59 s test time) with
twenty-six corpus files.

## Stage 1d-ii[b26] — elision precision (landed)

The two remaining differential files were both interval-domain
precision gaps. Stage 0's reference behavior, reproduced here:

- `Mul` computes all four endpoint products of the operand intervals
  in i128 and then clamps to the destination type range. For i64
  endpoints the products always fit i128, so `unknown * 0` and
  `unknown * 1` are provably in range even when the other endpoint is
  the type's minimum or maximum.
- `Rem` bounds the result by `max(|divisor endpoints|) - 1`. When a
  divisor endpoint is `MIN`, `|MIN|` is 2^63 in i128, so the bound is
  `2^63 - 1 = MAX` rather than an unmodelled escape. With a
  non-negative dividend (`[0, ...]`) the remainder interval is
  `[0, MAX]`; with a non-positive dividend it is `[MIN + 1, 0]`, and
  with mixed signs `[MIN + 1, MAX]`. Those lower bounds exceed `MIN`,
  which is what proves a following checked division via stage 0's
  `Div`/`Rem` rule (`l.lo > MIN || r.lo > -1 || r.hi < -1`).

In stage 1: `mir_mul_ok` became `mir_mul_pt`, which computes the
endpoint magnitude in `u64` (including `|MIN| = 2^63`), checks the
product against `MAX` or `2^63` with a division test, and returns
`[below, above, value]` like `mir_add_pt`; `mir_raw_math`'s `Mul`
arm combines the four endpoints and their escape flags, and the
shift-left emulation uses the same helper. The `Rem` arm now
accumulates `max(|d|) - 1` directly across the divisor endpoints,
mapping `MIN` to `MAX` instead of falling back to the full range.
`bootstrap/mir-corpus/elision_precision.zyl` pins `len * 0`, `n * 1`,
and `%` with a full-range divisor followed by `/` for positive and
negative dividends.

Wide sweep rerun, unguarded (201 files, including the new corpus
file): 129 match, 0 mismatch, 72 rejected by stage 0 (was 126 / 2 /
72 at b25). `tests/std` stays 41/41 and the gate is 7/7 green
(178.73 s including the rebuild, 178.00 s test time) with
twenty-seven corpus files.

## Stage 1e-a — LLVM IR text emission, integer arithmetic core (landed)

Stage 1e starts emitting textual LLVM IR, following the faithful
incremental port (see
`docs/superpowers/specs/2026-12-18-stage-1e-llvm-ir-design.md`).
The stage-0 `--emit=llvm-ir` text is post-O2 LLVM output, so the gate
is behavioral rather than byte equality: the emitted IR must be
accepted by the LLVM IR parser and the linked binary must behave like
a stage-0 binary.

- `sema.zyl`: `mir_text_std` exposes the stage-1 MIR text as a
  returned string; `mir_file_std` prints it as before.
- `llvm_emit.zyl`: parses the stage-1 MIR text and emits portable
  LLVM IR (no target triple or data layout): all non-`()` locals
  become `alloca` slots, parameters are stored on entry, and temps
  are numbered `%tK`. Checked `+ - *` use
  `@llvm.{sadd,ssub,smul}.with.overflow.i64` and branch to panic
  blocks calling `@zyl_cleanup_unwind` and
  `@zyl_panic(ptr, i64, i64, i64, ptr, i64)` (span `0, 0`; panic
  message strings are deduplicated in `@str1...` after the path
  `@str0`). `/` and `%` always check division by zero and, when
  checked, `MIN / -1`; unary minus is checked `0 - x`. `& | ^ << >>`
  lower to `and/or/xor/shl/ashr`. `print(int)` calls
  `@zyl_print_int`, user calls use the MIR symbol (`@N` resolved by
  function index), and a `zyl_main` wrapper calls `crate.main`.
- `llvm_dump.zyl`: driver mirroring `mir_dump.zyl` (`--std <dir>`).
- Corpus: `bootstrap/llvm-corpus/int_arith.zyl` and `print_call.zyl`.
- Gate: `bootstrap_llvm_ir_compiles_and_runs` in
  `crates/zyl-driver/tests/bootstrap.rs` compiles each emitted module
  with `clang -c`, links with `zyl_driver::link::link`, runs the
  binary and compares exit code and stdout with the stage-0 native
  binary. It skips cleanly when clang/link tools/runtime are absent.

Limits (later 1e sub-slices): no control flow, comparisons/`bool`,
non-int types, strings, arrays/Vec, ADT drops, dyn traits, async,
contracts, bounds checks, debug info or optimization. Panic spans are
`(0, 0)` because the stage-1 MIR text carries no per-statement source
spans. `&str` `.to_string()` miscompiles in stage 0, so stage-1
string copies from `&str` use a `push_str` copy helper.

Gate on Windows after 1e-b: 8/8 green (152.52 s test time),
with the `bootstrap_llvm_ir_compiles_and_runs` gate covering four
corpus files (1e-a alone took 166.59 s).

## Stage 1e-b — control flow, comparisons and booleans (landed)

The second 1e sub-slice adds the branch structure the MIR text carries
and the scalar type its conditions use:

- `goto bbN` becomes `br label %bbN`, `switch _V, C -> bbT, ...,
  default -> bbD` becomes an LLVM `switch` (case constants typed from
  the switched local: `i1` for `bool`, `i64` for `int`), and empty or
  `unreachable` terminators become `unreachable`. Everything is emitted
  block-by-block with the entry block's `alloca`s, so MIR's non-SSA
  locals work across loops.
- Comparisons (`== != < <= > >=`) lower to `icmp` with signed/unsigned
  predicates from the operand type (`bool` uses `i1`, floats use
  `fcmp`), `!` lowers to `xor` with `true`/`-1`, `const true/false`
  lower to `1`/`0`, and `print(bool)` zero-extends to `i32` for
  `zyl_print_bool`.
- Corpus: `bootstrap/llvm-corpus/control_flow.zyl` (comparisons, bool
  logic including `&&`/`||` via MIR `switch`, bool-returning helpers,
  if/else chains, while sum and integer `match` with negative and
  or-patterns) and `loop_flow.zyl` (nested branches, `break`,
  `continue`, `loop`, division/remainder inside conditions).
- The MIR comma splitter no longer treats the `>` in `->` as a closing
  generic bracket, which was hiding switch cases and truncating block
  ids.

Limits: arithmetic and `print` remain limited to `int` (and `print`
for `bool`); unsigned/narrow integer arithmetic, pointers, aggregates,
strings, drops and the runtime surface beyond `zyl_panic` /
`zyl_cleanup_unwind` / `zyl_print_int` / `zyl_print_bool` are later
slices.

## Stage 1e-c — scalar types, casts and print (landed)

The third 1e sub-slice widens the type surface from `int`/`bool` to
all scalars, following stage 0's `gen_cast` / `gen_print` /
`gen_checked_arith_op`:

- `llvm_emit.zyl`: `em_llvm_ty` maps every integer width and signedness
  to `i8`/`i16`/`i32`/`i64`/`i128`, `char` to `i32`, `float` to
  `double`, `f32` to `float` and `bool` to `i1`. Locals, loads, stores,
  calls and returns are all typed from the MIR local table, so once the
  local has its MIR type the same lowering applies at every width.
- Checked `+ - *` use `@llvm.{s,u}{add,sub,mul}.with.overflow.<ty>`
  chosen by signedness and width (declared for 8/16/32/64/128).
  Unchecked arithmetic lowers to plain `add`/`sub`/`mul`. Division and
  remainder always test the divisor against zero (the panic message
  names the operator, `/` or `%`), and checked signed
  division also tests `MIN / -1` using the per-type minimum literal;
  unsigned division uses `udiv/urem`, signed uses `sdiv/srem`. `>>`
  uses `ashr` for signed and `lshr` for unsigned; `<<` and the bitwise
  operators use the operand width. Unary `-` is `fneg` for floats,
  checked `0 - x` for signed integers and wrapping plain `sub 0, x` for
  unsigned types. `!` XORs with `-1` at the operand width (`true` for
  `i1`).
- Casts (`cast _N as T`): float↔float uses `fptrunc`/`fpext`,
  int→float picks `sitofp`/`uitofp` from the source type, float→int
  picks `fptosi`/`fptoui` from the target type, and int→int widens with
  `sext` from signed sources or `zext` otherwise and truncates when
  narrowing; equal-width casts are plain stores.
- Constants: `char` literals decode Rust's `{:?}` text (including
  `\n`, `\t`, `\\`, `\'`, `\u{...}` and UTF-8 scalar values) to the
  `i32` code point; float text is stored as an LLVM `double`/`float`
  literal.
- Print: `char` calls `zyl_print_char(i32)`, `float` calls
  `zyl_print_float(double)`, `f32` is `fpext`ed to `double` first,
  signed integers sign-extend (or truncate from `i128`) to `i64` for
  `zyl_print_int`, and unsigned integers/`char` zero-extend (or
  truncate) for `zyl_print_uint`. `print(bool)` still zero-extends to
  `i32` for `zyl_print_bool`.
- Corpus: `bootstrap/llvm-corpus/scalar_int.zyl` (every integer width
  signed/unsigned: checked add/sub/mul, plain wrapping, div/rem, shifts,
  bitwise, unary minus/not, comparisons and `char` printing/ordering)
  and `scalar_casts.zyl` (all int→int widening/narrowing/sign casts,
  int↔float, float/f32 arithmetic/remainders/comparisons/negation,
  `f32` casts, char casts and escape/Unicode literals).

Gate on Windows after 1e-c: 8/8 green (216.68 s test time), with the
LLVM gate covering six corpus files. Note: raw `f32` literal
constants hit a stage-0 bug (the emitted IR prints `undef`), so the
corpus exercises `f32` through `float` casts as stage-0 users can.

## Stage 1e-d — strings and references (landed)

The fourth 1e sub-slice adds the string and reference families the
stage-1 MIR text already carries:

- `llvm_emit.zyl`: `em_llvm_ty` maps `string` to `{ ptr, i64, i64 }`,
  `str` to `{ ptr, i64 }`, and references (`&T`, `&mut T`, `&str`,
  `&string`, `&mut string`) to `ptr`. `string`/`str` locals are inline
  aggregate allocas; reference locals hold a `ptr` to the pointee.
- String literals become `@ustrN` private globals after decoding the
  MIR literal escapes (including `\0`, quotes, backslashes, UTF-8).
  A `string` constant stores `{ptr, len, 0}`, a `str` constant stores
  `{ptr, len}`, and a `&str` constant allocates a heap `{ptr, i64}`
  fat slot via `zyl_alloc(16, 8)`, matching stage 0's fat-slot policy.
- `print` on `string`/`str`/`&str`/`&string` extracts the data pointer
  and length and calls `zyl_print_str`; `print` on a reference loads
  the pointee and prints it as its type.
- String `==`/`!=` compare lengths, use a zero-length view when the
  lengths differ, call `zyl_bytes_eq`, and combine the length test
  with it; `!=` inverts the result. `len` on any string-like place
  (loading through `&`/`&mut` references) yields its byte length.
- `push_str`/`push_char` call `zyl_str_push_str`/`zyl_str_push_char`
  with the receiver's `{ptr, len, cap}` (loading through references),
  read the result and the runtime-written capacity/length from scratch
  `%sc0`/`%sc1` allocas, and store the updated aggregate both back to
  the receiver and to the MIR destination local. The call is
  unconditional: `zyl_vec_ensure` returns the same buffer when it
  already has capacity, so stage 0's fast-path branch is an
  optimization rather than a semantic difference.
- References: `&_N`/`&mut _N` store the place address (`&` of a `str`
  local copies the pair into a heap fat slot like stage 0, so an
  escaping view stays valid); `&*_N` yields the loaded pointer; `*_N`
  loads or stores through the pointer. `str_as_str` extracts the view
  and allocates a heap `{ptr, i64}` fat slot via `zyl_alloc(16, 8)`.
  `drop` on strings and references is emitted as a no-op.
- Runtime declarations added: `zyl_alloc`, `zyl_print_str`,
  `zyl_bytes_eq`, `zyl_str_push_str`, `zyl_str_push_char`.
- Corpus: `bootstrap/llvm-corpus/strings_refs.zyl` (escapes and UTF-8
  lengths, `&str` parameters and returns, empty strings, string
  equality, `print` through references, `&mut int` mutation, string
  `push_str`/`push_char` on `string` and through `&mut string`,
  `as_str` views, `&string` len/print, and `string` passed by value).

Gate on Windows after 1e-d: 8/8 green (166.49 s test time), with the
LLVM gate covering seven corpus files.

## Stage 1e-e — aggregates (landed)

The fifth 1e sub-slice adds structs, tuples and fixed-size arrays,
using the same layout conventions as stage 0 (`%zyt_<name>` named
structs, literal `{ T1, T2 }` tuple structs and `[N x T]` arrays):

- `em_parse_types` reads the MIR `adt <id> <name> ... struct ... {
  field: ty, ... }` lines into `EmTy { name, fields }` and the module
  preamble emits each `%zyt_<sanitized>` named struct type before the
  runtime declarations and function definitions. Nested field types
  recurse through `em_llvm_ty`.
- `em_llvm_ty` maps tuple types `(T, ...)` to literal struct types
  (with `()` as `{}`), arrays `[T; N]` to `[N x T]`, and other plain
  named types to `%zyt_<sanitized>`; the `_` placeholder keeps the
  previous `i64` fallback. The function header parser now matches the
  parameter list's closing `)` by balanced parentheses so tuple/array
  parameter and return types parse correctly.
- Places (`em_place_of`) support field/index chains: `_N.k`/`_N[_I]`
  and nested combinations resolve through `getelementptr` using types
  from the `EmTy` table, tuple parts or array elements; a reference
  base is loaded first (`em_deref_place`) and `*_N` derefs load the
  pointer before further chaining.
- Aggregate literals (`struct <id>(...)`, `tuple(...)`,
  `array[...]`) lower to `insertvalue` chains from `undef` and store
  into the destination local. Element types come from the destination
  type (`EmSink.types`/tuple parts/array element). Aggregate copies
  and place initializers go through `em_place_value`; writes to field
  and index places store through the computed address.
- `len` yields the static count for array places (after stripping
  references) and the string length otherwise. `drop` on plain
  aggregates stays a no-op. No new runtime declarations are needed.
- Corpus: `bootstrap/llvm-corpus/aggregates.zyl` (named structs with
  nested struct/array fields, field and array mutation through
  `&mut` references, by-value array/struct/tuple parameters and
  returns, tuple and array copies remaining independent, nested
  tuples, tuple of struct/array, array `len` and aggregate drops).

Gate on Windows after 1e-e: 8/8 green (143.03 s test time), with the
LLVM gate covering eight corpus files.

## Stage 1e-f — slices and Vec (landed)

The sixth 1e sub-slice adds slices and the prelude `Vec<T>`:

- `em_llvm_ty` maps slices `[T]` to `{ ptr, i64 }` and generic prelude
  aggregates to their stage-0 inline layouts: `Vec<T>`/`Map<K, V>` to
  `{ ptr, i64, i64 }`, `ArenaVec<T>` to `{ ptr, ptr, i64, i64 }` and
  `Box<T>` to `ptr`. `em_size_align` computes byte size/alignment
  recursively (scalars, pointers, strings, slices, generic aggregates,
  tuples, arrays and named structs through `EmTy`) for runtime
  allocation calls.
- `slice _N` unsizes an array place into `{ ptr, len }`, pointing at
  the array's first element with the static count; a slice base copies
  the existing value.
- Indexed places now dispatch on the resolved base type: arrays use the
  array GEP, slices load `{ ptr, i64 }` and index the data pointer,
  `Vec<T>` loads the vector and indexes by its generic element type
  (including aggregate elements and field chains like `v[i].x`), and
  `str`/`string` byte indexing yields `u8`.
- `len` distinguishes a fixed array (top-level `;`) from a slice and
  otherwise extracts the aggregate length field, so slices, `Vec`,
  `*_v`/`&Vec` references and strings all share the same lowering.
- `vec_new(T)` stores `{ null, 0, 0 }`. `vec_push(v, x)` loads the
  element value before growing, calls
  `zyl_vec_ensure(ptr, len, cap, elem_size, elem_align, needed, %sc0)`
  unconditionally (the runtime returns the same buffer/capacity when
  capacity suffices, matching stage 0's fast path), stores the element
  at `new_ptr[len]`, rebuilds the `{ ptr, len, new_cap }` aggregate and
  writes it back to the vector place and destination local. The runtime
  declaration `zyl_vec_ensure(ptr, i64, i64, i64, i64, i64, ptr)` is
  added. `drop` on `Vec` remains a no-op until the ADT/drop-glue
  sub-slice (stage 0 calls `zyl_vec_free`).
- Corpus: `bootstrap/llvm-corpus/slices_vec.zyl` (`&[int]` and
  `&mut [int]` coercions, slice `len` and indexing reads/writes,
  `Vec<int>` growth over ten pushes, length/index mutation and
  `&Vec<int>` parameters, `Vec<Point>` aggregate pushes and field
  mutation, `Vec<string>` elements with `len`/`print`).

Gate on Windows after 1e-f: 8/8 green (146.57 s test time), with the
LLVM gate covering nine corpus files.

## Stage 1e-g — ADT variants and drop glue (landed)

The seventh 1e sub-slice adds user enums, generic ADTs and drop glue:

- `EmTy` carries the declaration id, kind and generic parameter count
  plus variant field templates (`EmVar`). `em_parse_types` reads tuple,
  named and unit variants from the MIR `adt` line; `em_subst_tmpl`
  substitutes `$N` type parameters and the prelude `_` payload
  placeholder per variant, recursively through references, tuples,
  arrays and generic types. `em_collect_type` walks function
  parameters, returns and locals (and each concrete ADT's fields) to
  gather every concrete type reachable from the program, and
  `em_type_def` emits `%zyt_<sanitized>` definitions: structs with
  substituted fields and enums as `{ i8, [N x i8] }` (tag byte plus the
  largest variant payload, stage 0's layout).
- `em_variant_ctor` stores the tag byte and each payload field at its
  tuple offset (loading operands before writing so reassignment across
  operands is safe). `em_enum_tag_rd` zero-extends/truncates the tag
  byte, `em_enum_payload_rd` loads a payload field, and `em_place_of`
  gains `payload(base, variant, index)` places for `&payload(*_v, ...)`
  references in patterns. `em_size_align`/`em_enum_payload_size`/
  `em_field_offset` compute enum payload sizes and field offsets.
- Drop glue mirrors stage 0's `ty_needs_drop_action`: `em_needs_drop`
  treats `Vec`/`Map`/`ArenaVec`/`Box`, large arrays (> 8192 bytes),
  tuples and recursive enums (with a visiting set) as needing a drop;
  `em_stmt` lowers MIR `drop` statements through `em_drop_place` and
  `em_drop_at`. `Vec` frees its elements front to back then calls
  `zyl_vec_free`; `Map` drops keys/values then frees the entry buffer;
  `ArenaVec` drops elements only; `Box` drops the pointee then calls
  `zyl_free(ptr, size, 16)`; tuples and enums drop the live variant's
  fields at their offsets; large array locals are heap-allocated with
  `zyl_alloc(size, align)` and freed with `zyl_free`. Plain structs stay
  a no-op (stage 0 treats struct fields as user-responsible).
- Corpus: `bootstrap/llvm-corpus/enums_drop.zyl` (user enums with unit
  and tuple variants matched by value, `Option`/`Result` including a
  nested `Option<Option<int>>` and struct payloads, generic
  `Pair<T, U>`/`Wrap<T>`, `Vec<Option<int>>` and `Vec<Vec<int>>`
  element drop loops, and a 2048-element heap array).

Gate on Windows after 1e-g: 8/8 green (183.02 s test time), with the
LLVM gate covering ten corpus files.

## Stage 1e-h — user `Drop` impls (landed)

The eighth 1e sub-slice adds user-defined `Drop` impl dispatch, which
needs the stage-1 MIR reachability/pruning to agree with stage 0:

- Stage 1 MIR (`bootstrap/src/sema.zyl`): `mir_force_drop_instances`
  scans lowered locals and return types, collects ADTs
  (`mir_collect_adts`) and force-instantiates the concrete `Drop::drop`
  entry for each (including std generic `Drop` impls such as
  `Mutex<T>`/`Sender<T>`). Reachability pruning keeps user `drop`
  instances for retained bodies' ADT locals/returns, and
  `crates/zyl-mir/src/print.rs`'s `to_text_reachable_from` mirrors this
  (plus vtable `drop_fn` roots). `mir_prelude_ty` resolves std ADT
  names to their canonical `module::name` keys so `adt_of_ty` finds
  them, and `mir_lower_call` normalizes `crate::std::...` paths before
  direct std-fn dispatch, so retained std drop bodies resolve their
  `std::mem` calls to the seeded slots.
- LLVM IR (`bootstrap/src/llvm_emit.zyl`): `em_collect_drops` records
  user `drop` impls (`EmDrop`: receiver base type, MIR symbol,
  reference-vs-value receiver); `em_needs_drop` treats types with a
  user drop as needing a drop; `em_drop_at` dispatches to the user
  `drop` fn before any structural field/enum/container drop.
- Corpus: `bootstrap/llvm-corpus/user_drop.zyl` (struct/generic/enum
  `Drop` impls, own drop suppressing field/payload drops, scope order,
  explicit drop call and `Vec` destructor paths).

Gate on Windows after 1e-h: 8/8 green (160.43 s test time), with the
LLVM gate covering eleven corpus files.

## Stage 1e-i — dyn trait objects (landed)

The ninth 1e sub-slice adds trait objects on top of the existing MIR
vtable lines (stage-1 MIR already emits `dyn Trait@id`, `dyn_cast`,
`box_dyn`, `call_dyn` and `vtable` declarations):

- `em_llvm_ty`/`em_size_align` map `dyn Trait@id` and `Box<dyn …>` to
  the 16-byte `{ ptr, ptr }` fat pair (data + vtable), while plain
  `Box<T>` remains one pointer and `Box<Concrete>` place dereferences
  (`*_box`, field/autoderef places and drops) peel the boxed type.
- `EmVTable`/`em_parse_vtables` parse `vtable Trait@id SelfTy [slots]
  drop <fn|none>` lines into slot/drop symbols; `em_vtable_ref` and
  `em_vtable_global_line` emit one `@zytv<index>_<self>` constant array
  of pointers with the stage-0 header layout `[drop_fn|null, size,
  align, method slots...]`, sizes/aligns as `inttoptr` constants.
- `em_dyn_cast` builds the fat pair from the reference operand and
  vtable global; `em_box_cast` handles `box_dyn` (allocate with
  `zyl_alloc(size, 16)`, store the concrete value, build `{ heap,
  vtable }`) and plain `box` (allocate, store, keep the heap pointer).
- `em_call_dyn` extracts data/vtable, loads the method pointer at
  `vtable[slot + 3]`, and calls it with `(data, args...)` using the
  destination local's return type (including empty `{}` returns).
- `em_drop_at` special-cases `Box<dyn …>`: it reads the vtable header
  slots (drop hook, size, align), calls the hook when non-null, then
  frees the data with the recorded layout; plain `dyn` drops stay a
  no-op.
- Corpus: `bootstrap/llvm-corpus/dyn_traits.zyl` (`&dyn`/`&mut dyn`/
  `Box<dyn>` casts, default and overridden methods, trait methods with
  arguments and unit returns, vtable `Drop` slots and plain `Box`
  autoderef/method/drop paths).

Gate on Windows after 1e-i: 8/8 green (255.35 s test time), with the
LLVM gate covering twelve corpus files.

## Stage 1e-j — runtime contracts and refinements (landed)

The tenth 1e sub-slice emits the contract checks already lowered into
stage-1 MIR:

- `em_stmt` handles `contract_check _cond "message"` by decoding the
  MIR message string, loading the bool condition, inverting it with
  `icmp eq i1 …, 0`, and branching through `em_panic_labels` to
  `zyl_cleanup_unwind` + `zyl_panic` (interned `@strN` message,
  unreachable panic block, continuing `okN` block); `assume` statements
  (prover-discharged clauses) emit nothing.
- `em_cast` now lowers pointer casts to match stage 0: reference/raw
  pointer to reference/raw pointer is a plain `ptr` copy, integer to
  raw pointer widens/truncates to `i64` and uses `inttoptr`, and raw
  pointer to integer uses `ptrtoint` with `trunc`/`zext` to the target
  width.
- Corpus: `bootstrap/llvm-corpus/contracts.zyl` (entry `requires`,
  tail and explicit-return `ensures` with `result`, loop `invariant`,
  refinement newtypes with inclusive/exclusive/signed bounds,
  `@level(strict)` caller requires, raw-pointer requires, and a final
  failing `requires` exercising the panic path).

Gate on Windows after 1e-j: 8/8 green (189.98 s test time), with the
LLVM gate covering thirteen corpus files.

## Stage 1e-k — runtime bounds checks and panic cleanup unwinding (landed)

The eleventh 1e sub-slice mirrors stage-0 indexing checks and the
panic cleanup stack:

- `em_place_of` checks indices before each GEP: fixed arrays against
  the constant element count, slices against the loaded length, `Vec`
  against its stored length and `str`/`string` against the string view
  length. `em_bounds_check` emits `icmp ult i64 idx, len` and a panic
  block calling `zyl_cleanup_unwind` then `zyl_panic_bounds` with the
  index, length and interned source path before branching to the
  `bounds.ok` continuation.
- Cleanup eligibility mirrors stage-0 `is_drop_local_ty`
  (`Vec`/`Map`/`ArenaVec`, ADTs with a user `Drop` impl, and arrays
  over 8192 bytes, after one reference unwrap). Each function gets a
  `%frametag` alloca and registers eligible parameters and first-assigned
  locals with `zyl_cleanup_push`; explicit local `drop` removes the
  entry with `zyl_cleanup_remove`, and returns pop the frame when the
  function could have registered entries.
- Glue functions are deduplicated per type by `em_cleanup_glue` and
  emitted after all Zyl functions as `zyl_drop_glueN(ptr %dropdata)`
  bodies delegating to `em_drop_at`.
- Corpus: `bootstrap/llvm-corpus/bounds.zyl` (in-range array, slice and
  `Vec` reads/writes) and `bootstrap/llvm-corpus/bounds_unwind.zyl`
  (failing slice index panics after live `Drop` guards unwind
  innermost first; a scope-dropped guard is not repeated).

Gate on Windows after 1e-k: 8/8 green (200.44 s test time), with the
LLVM gate covering fifteen corpus files.

## Stage 1e-l — function values and closures (landed)

The twelfth 1e sub-slice adds first-class functions and lambda-lifted
closures, the prerequisite for spawn/async closure bodies:

- `fn(...) -> ...` types map to opaque `ptr`s in `em_llvm_ty` and
  `em_size_align`. `em_parse_fn` records parameter and local names so
  each header parameter is stored into its named MIR local instead of
  positionally: closure synthetic functions interleave compiler
  temporaries before named parameters (e.g. `$closure` is local `_0`
  while `step` is local `_2`).
- `make_closure(FN_INDEX, caps...)` heap-allocates `{ fnptr, captures... }`
  with `zyl_alloc` from the captured locals' MIR layout, stores the
  target function symbol and each loaded capture at its field slot, and
  writes the object pointer to the destination local.
- `closure_cap(_obj, INDEX, [fields...])` rebuilds the closure object's
  literal struct type from the instruction's field list, GEPs the capture
  slot and loads it. Reference captures (such as `&mut int`) stay
  pointers, so mutation flows back to the captured local.
- Closure calls (`call _N(args...)` where `_N` has a `fn(...)` type) load
  the function pointer from the object header and call it with the hidden
  object pointer followed by the lowered arguments, using the signature's
  return type (including immediate calls of returned closures whose
  destination local is `_`). Function-item references arrive as
  `make_closure` over a forwarding thunk.
- Closure objects are not freed on `drop` and fn-typed locals are not
  cleanup-registered, matching stage 0.
- Corpus: `bootstrap/llvm-corpus/closures.zyl` (function-item values, `fn`
  parameters and returns, shadowed/multiple captures, nested and `&mut`
  captures, unit-returning closures, repeated calls and immediate call of
  a returned closure).

Gate on Windows after 1e-l: 8/8 green (177.39 s test time), with the
LLVM gate covering sixteen corpus files.

## Stage 1e-m — threads, sync, atomics, channels, nurseries and `Rc` (landed)

The thirteenth 1e sub-slice lowers the concurrency and reference-counted
rvalues:

- Sync guards: `sync_new` allocates `max(1, elem_size)` storage with
  `zyl_alloc`, creates a mutex/rwlock, stores the `{raw, data}` pair;
  `sync_lock_read`/`sync_lock_write` lock and build the guard aggregate
  (`MutexGuard`/`RwReadGuard`/`RwWriteGuard` with `active = true`);
  `guard_data` loads the data pointer and `guard_unlock_*` branches on
  `active`, unlocks only when still active and clears the flag, matching
  stage 0's idempotent drop glue.
- Atomics: `atomic_new`/`load`/`store`/`fetch_add`/`compare_exchange`
  call the `zyl_atomic_*` runtime with the ordering byte extracted from
  the `Ordering` enum; `AtomicBool` loads convert the i64 word to i1 and
  `compare_exchange` packs `(old, swapped)` into the destination tuple.
- Channels: `chan_new` builds `{Sender, Receiver}` endpoints; `chan_send`
  stores the payload into a heap temporary slot (a mid-function `alloca`
  would become a dynamic stack allocation and emit `__chkstk`, which the
  MinGW linker does not provide), calls `zyl_channel_send`, and writes
  `Result<(), T>` tags/payload; `chan_recv` does the same for
  `Option<T>` and `chan_close` closes the raw channel.
- Threads/nurseries: spawns go through generated `zyl_em_spawnN` adapters
  (deferred in `EmSink.adapters` and emitted after the Zyl functions):
  call the closure object with the hidden env pointer, allocate the
  result slot, optionally drop non-reference captures and free the env.
  `thread_join` extracts the result from the returned slot;
  `nursery_new` stores an empty handle `Vec` and a zeroed cancelled flag;
  `nursery_spawn` appends the handle; `nursery_join_all` joins each
  handle in order, frees its result slot, clears the handle list length
  and optionally collects results into a `Vec`; `nursery_cancel` sets
  the cancelled flag and joins; `nursery_is_cancelled` reads it. The join
  loop keeps its state in a 32-byte heap block instead of mid-function
  allocas.
- Timing/refcounting: `now_ms`/`sleep_ms` call `zyl_now_ms`/
  `zyl_sleep_ms`; `Rc::new`/`clone`/`data`/`release` implement the
  `{raw, data, active}` layout, `16 + elem_size` allocation, count
  increment, and branch-on-active decrement/free. Stage-1 sema also
  gained `Rc::new`/`clone`/`get`/`release`/`release_ref` lowering to the
  `rc_*` rvalues so stage-1 MIR matches stage 0 for `Rc` programs.
- Corpus: `bootstrap/llvm-corpus/sync_threads.zyl`.

Gate on Windows after 1e-m: 8/8 green (224.18 s test time), with the
LLVM gate covering seventeen corpus files.

## Stage 1e-n — async poll lowering (landed)

The fourteenth 1e sub-slice lowers poll-transformed async tasks:

- Poll metadata is inferred from the MIR text without changing it:
  closure targets whose symbol contains `#poll` (or functions whose
  first parameter mentions `$pollstate`) are recognized as poll
  functions; `$pollstateN` maps to `%zyt__pollstateN` in `em_llvm_ty`
  and is collected as a non-generic named struct so `em_llvm_struct_type`
  matches stage 0's `{cap0..., disc, result, deadline, lK...}` layout.
- `thread_spawn`/`nursery_spawn` targeting a poll function route through
  `em_poll_spawn`: allocate the poll state, copy the closure captures
  from the env object into the state's capture fields, zero `disc` and
  `deadline`, take the result pointer at the result field, allocate the
  result slot, generate a `zyl_em_polldropN` glue (deferred in
  `EmSink.polldrops`; drops non-reference captures and frees the state),
  and call `zyl_poll_spawn(fnptr, state, result_ptr, result_slot,
  result_size, glue, deadline_ptr)`.
- Async `#poll` functions are emitted like ordinary functions;
  `try_recv`/`try_join` probes lower to `zyl_chan_ready`/`zyl_try_join`
  and `now_ms` to `zyl_now_ms`.
- Corpus: `bootstrap/llvm-corpus/async.zyl`.

Gate on Windows after 1e-n: 8/8 green (224.18 s test time), with the
LLVM gate covering eighteen corpus files.

## Stage 1f — lexer/parser diagnostics (landed)

Stage 1f ports the malformed-input diagnostics `E0001`–`E0013`:

- `bootstrap/src/tokens.zyl` now emits every lexer diagnostic at the
  same span, with the same message and help text: unterminated block
  comments and nesting (`E0005`), identifier Unicode rules (`E0009`),
  invalid characters (`E0002`), malformed/base/no-digit numbers
  (`E0006`/`E0010`), unterminated line/string literals (`E0003`), raw
  strings (`E0013`), unclosed interpolations (`E0011`), character
  literal length and termination (`E0004`/`E0012`), escapes (`E0007`)
  and Unicode escapes (`E0008`). `bootstrap/src/unicode.zyl` carries the
  generated `is_alnum` range table so identifier classification matches
  stage 0.
- Lexer diagnostics live in `Tokens.diags` and survive `splice`;
  diagnostics produced while re-lexing an interpolated string are
  discarded, matching stage 0's separate lexer-diagnostic stream.
- `bootstrap/src/parser.zyl` records `E0001` parser diagnostics in
  `Parser.diags`, with stage-0 messages (`expected ...`, `describe_peek`
  wording), the `MAX_DEPTH = 200` nesting cap, and consecutive-duplicate
  collapse on identical span and message.
- Load diagnostics (lexer first, then parser) are emitted in order
  before semantic diagnostics; semantic diagnostics are sorted by
  `(start, code, message)`. `check_dump` filters the whole stream by
  `--only` prefix/code entries and prints canonical `code/span/label/
  message/help` lines.
- `bootstrap/src/sema.zyl` guards recursive semantic expression walks
  at depth 200 so deeply nested malformed input terminates instead of
  overflowing the stack.
- Corpus: `bootstrap/error-corpus/` (126 malformed files covering
  `E0001`–`E0013`, including deep nesting and interpolated-string edge
  cases).

Gate on Windows after 1f: 9/9 green (467.56 s test time), with the new
diagnostics gate comparing stage 1 against stage 0 across
`bootstrap/error-corpus`, the sema corpus and `tests/std`.

## Stage 1e-o — LLVM IR debug info and optimization levels (landed)

The final 1e sub-slice completes the textual LLVM emitter's parity for
debug metadata and optimization levels:

- `llvm_dump.zyl` accepts `--debug-info`, `-O0`, `-O2`, `-O3` and
  `--release` (an O3 alias); the default is O2 like `zyl build`.
- `llvm_emit.zyl::emit` takes the debug flag and the optimization
  level. With `--debug-info` it appends `!llvm.dbg.cu`, one
  `DICompileUnit` (`DW_LANG_C99`, producer `"zyl"`, `isOptimized:
  false`), a `DIFile` for the source path, one `DISubprogram` per Zyl
  definition (display name from the symbol's last component,
  `linkageName` the MIR symbol) plus its `DILocation`, and a `!dbg`
  attachment on every definition and instruction line (including the
  closing `]` of multi-line `switch` terminators). Without the flag no
  debug metadata is emitted. Stage-1 MIR text carries no spans, so the
  metadata uses line/column 1 rather than per-statement positions.
- At `-O0` every generated definition (Zyl functions, drop glues,
  spawn adapters, poll-drop glues and `zyl_main`) carries the
  `optnone noinline` attribute pair, so LLVM tools keep the module
  unoptimized even if invoked with `-O2`/`-O3`; O2/O3 emit the same
  optimizable IR and the level is supplied to the external LLVM tool.
- The LLVM gate checks plain and `--debug-info` IR (metadata markers
  present only behind the flag), `-O0` (`optnone noinline`, no debug
  metadata), and `--release` (same optimizable IR as default O2). It
  compiles/links/runs plain IR at clang `-O0`, `-O2` and `-O3`, debug
  IR at `-O0` and `-O2`, and the `-O0` IR at `-O2`, requiring the same
  exit code and stdout as the stage-0 native binary for every variant.

Gate on Windows after 1e-o: 9/9 green (900.11 s test time), with the
LLVM gate covering plain/debug IR and clang `-O0`/`-O2`/`-O3` over all
eighteen corpus files.

## Stage 2 — self-hosted driver and fixpoint (landed)

Stage 2 closes the bootstrap with `bootstrap/src/main.zyl` and the
`bootstrap_stage2_fixpoint` gate:

- `main.zyl` is a normal Zyl program using `std::fs`, `std::io`,
  `std::process` and `mod` declarations. It expands file-backed
  `mod name;` declarations (recursively, skipping comments, strings,
  char literals and interpolations) into inline modules, then calls
  the stage-1 front end (`sema::mir_text_std`) and emitter
  (`llvm_emit::emit`) on the expanded source.
- The driver emits textual LLVM IR, invokes clang (`-O2` by default;
  `-O0`/`-O3`/`--release` supported; `--debug-info` passes metadata),
  and links the object with the runtime archive. It accepts `--std`,
  `--runtime`, `--cc`, `--ld`, `-o`, `--emit=mir|llvm-ir|expanded|obj`
  and `--dump-expanded`, and falls back to `clang` for linking when no
  explicit linker is given. On Windows both compilation and GNU-targeted
  clang linking pass `--target=x86_64-w64-windows-gnu` because the
  runtime archive is MinGW-targeted, and links reserve a 32 MiB PE stack
  (`-Wl,--stack,33554432`) so the recursive front end does not overflow
  clang's 1 MiB default; the default linker is `gcc`.
- The fixpoint gate builds B1 = stage 0 compiling `main.zyl`, runs
  B1 → B2 and B2 → B3, and asserts B2/B3 expanded own source and
  own-source MIR are byte-identical and that B2/B3 corpus MIR matches
  stage 0 on all twenty-eight `mir-corpus` files (including `--std`).
  Stage 1's lexer, parser, diagnostics, resolver, signature, body,
  MIR and LLVM gates now also include `main.zyl` in their corpus.

Self-compilation exposed and fixed several scaling and fidelity issues:

- Parser token-text caching was paired with a raw `Parser::swap_with`
  (byte swap via `alloc_bytes`/`copy_bytes`/`free_bytes`) so the
  drop-on-assign codegen never destructs a moved parser; `token_text`
  deep-copies cached strings and `token_text_is` compares without
  allocating.
- `Tokens::splice` replaces a single `>>` token in place instead of
  rebuilding three token vectors; parsing the expanded self source
  dropped from ~69.7 s to ~1.17 s.
- Sema's interval-elision transfer was rewritten with sparse/liveness-
  based per-statement state and i128 endpoint arithmetic that falls
  back to the full type range on overflow or unmodeled operations,
  preserving byte-identical MIR while reducing self-compile time.
- Shallow-string aliasing was closed in parser `token_text` and sema
  type cloning/rendering (`ty_clone`, `ty_substitute`, `ty_render_depth`,
  prelude/dynamic `Ty` constructors own their strings), keeping
  returned `&str` values valid after the callee frame exits.
- Both stage-0 and stage-1 emitters hoist dynamic allocas to function
  entry blocks and place fat `&str`/`&[T]` slots on the stack only when
  the function cannot let a reference escape (otherwise heap slots).
  The stage-1 emitter buffers each function body separately before
  assembling the module, removing its quadratic output splicing.
- The stage-1 emitter coerces scalar operands when a MIR copy narrows or
  widens between local types (e.g. an `int` literal temp into an `i128`
  local), matching stage 0's assignment casts; otherwise corpus output
  is unchanged. `tests/std/str_return.zyl` continues to pin returned
  `&str` lifetime semantics.
- Runtime `CleanupStack` became O(1): a data-pointer index maps live
  entries to slots, removed slots become tombstones, and frame pops
  unwind the top live segment instead of scanning. Sibling files with
  their own top-level `fn main` are no longer reported as orphaned
  `E7001` modules, so the bootstrap's dump drivers can coexist beside
  `main.zyl`.

Gate on Windows after stage 2: 10/10 green, including
`bootstrap_stage2_fixpoint` (B1 → B2 → B3).

Follow-up hardening and cleanup:

- Borrow checking tracks structural place prefixes, so moving a field
  twice is `E4001` while moving sibling fields remains valid, and `E4005`
  covers moves of non-Copy projections through references and roots with
  live loans.
- Cleanup registration in both emitters follows assignment moves
  (destination registers, moved source entry is removed), and the
  runtime cleanup index uses a pointer-specific hasher. Both emitters
  drop the per-function first-push tracking that duplicated O(n²)
  scans during self-compilation.
- Move-aware panic cleanup extends past direct assignments: non-Copy
  projection reads (`Field`, `Index`, `Deref`, `EnumPayload`) invalidate
  the root cleanup entry, consumed operands are removed for calls,
  aggregate/variant constructors, `Vec::push`, boxing, channels, `Rc`,
  sync/atomic construction, and guard/thread/Rc-release places, and
  spawn capture entries are removed with `env_drop`. Aliasing in-place
  container/string updates and `closure_cap` no longer register a
  duplicate cleanup entry, and references/pointers are never
  cleanup-owned. MIR lowering skips a whole-local drop once a projected
  field/element was moved (mirrored in `bootstrap/src/sema.zyl`), and
  match pattern tests skip dead non-Copy payload extractions for
  binding/wildcard payloads.
- The interpreter mirrors the same consumed-operand and projection-root
  unwind tracking and unwraps mutably-borrowed owned locals, so panic
  drop behavior matches native and JIT. Compound assignment clears move
  records before writing its result back, so the reassigned target still
  drops normally.
- Regression tests cover struct-field, enum-payload, and large-array
  moves, mutable-ref method panics, consumed call arguments, argument
  evaluation order, `Vec::push`, and closure capture aliases on
  `interp`, `native`, and `jit`.
- Stage-2 fixpoint and all Rust, driver, and bootstrap gates remain green
  after these follow-ups.
- Partial-move drop precision: both MIR lowerers (`zyl-mir` and
  `bootstrap/src/sema.zyl`) drop only still-live tuple fields when a
  sibling field moved, keep whole-place drops for arrays (large arrays
  just free their buffer; elements never drop individually), and stay
  conservative for enums/structs/containers/`Box`. Pattern ownership is
  tracked for destructuring `let` roots, `let _`, match scrutinee temps,
  enum payload temps (including wildcard and named payloads), and match
  arm bindings; match arms emit scope drops on normal exit (a failed
  guard leaves its bindings un-dropped because a later arm may extract
  the same scrutinee payload), and by-value enum payload extraction
  records moved payload places so roots do not double-drop.
- Regression coverage for these semantics lives in the std fixtures and
  driver CLI cross-engine tests (partial tuple move, partial tuple
  replacement, destructuring wildcard, `let _`, match arm drops, enum
  wildcard payload, guarded arms, and panic unwind paths).
  `tests/std/pattern_drop.zyl` pins cross-engine drop order, and is
  mirrored into `bootstrap/mir-corpus` and `bootstrap/llvm-corpus` so
  the stage-1 MIR and LLVM gates exercise the new lowering.
- Tuple panic-cleanup parity: both LLVM emitters register per-leaf
  cleanup entries for tuple locals/params (nested tuples recurse) and
  remove exact leaf entries on field moves, whole tuple moves,
  `drop` statements, and tuple reassignments; large-array element moves
  keep the buffer cleanup entry, and the interpreter clears moved tuple
  fields and recursively drops live tuple fields on unwind. MIR lowering
  is unchanged. Cross-engine CLI panic tests cover untouched tuples,
  whole tuple moves, tuple literal consumption, nested tuple field
  moves, partial move plus replacement, and declaration order;
  `bootstrap/llvm-corpus/tuple_unwind.zyl` exercises nested tuple field
  moves and panic unwind in the LLVM gate.

## Why the corpus gate is honest

Stage 0's lexer and parser are themselves pinned by unit tests, and the
corpus includes the stage-1 source (`bootstrap/src`), so the Zyl
front end parses its own source and must agree with stage 0 there too.
No expected files are checked in: the expectation is computed by stage 0
at test time, so a stage-0 change automatically re-pins stage 1.
