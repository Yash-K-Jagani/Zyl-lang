# Phase 9 progress — standard library

**Started:** 2026-12-10
**Status:** complete — commits `2e58d0e`…`603d412`; Windows + Linux gates green 2026-12-12; benchmark rows published at `7d4fabb` (see below).

## Done — Vec foundation (first slice)

Discovery driving the scope: prelude `Vec` had no constructor, no
methods, and associated-function calls (`Type::new()`) did not resolve
at all. This slice builds the foundation both engines share:

- Associated-function resolution in `resolve_path` (`Counter::new()`),
  for inherent items without a receiver.
- `Vec<T>` gets layout `(ptr, len, cap)` in codegen and intrinsic
  methods registered in sema: `new` (associated), `push`, `pop`,
  `len`, `is_empty`. Indexing (read/write) works with bounds checks.
- MIR: `VecNew`/`VecPush`/`VecPop`/`VecWithLen` rvalues with
  print/parse roundtrip. `pop` write-back is saturating
  (`len - (len > 0)`) so popping empty is a no-op length-wise.
- Runtime: `zyl_vec_ensure` (doubling growth, exact-size buffers) and
  `zyl_vec_free`, wired into `Vec`'s drop path.
- Interpreter: `Vec` values are shared arrays; `pop` peeks and the
  `VecWithLen` write-back truncates.
- `tests/std/vec.zyl`: basics + 10,000-element growth, byte-identical
  across engines (`crates/zyl-driver/tests/std.rs`).

Also fixed a pre-existing MIR-text ambiguity: unchecked `- _a, _b`
was parsed as negation (comma-lookahead disambiguates, like `*`).

## Done — string intrinsics and Vec::iter

- `string` methods: `is_empty`, `push`, `push_str`, `chars`, `bytes`,
  `split`, `trim`, `find`, `replace` (runtime helpers in Rust; interp
  twins). String literal buffers carry `cap = 0` as the static-marker:
  growth copies out without freeing.
- `Vec::iter()` returns a slice view (`VecSlice` rvalue).
- Fixes along the way: `&str` literals materialize as fat temps +
  reference (MIR); codegen `print` loads through references first;
  `gen_const` sizes string constants by destination type (a 24-byte
  triple previously overflowed a 16-byte fat alloca at O0);
  `place_ty_of_expr` types index receivers and call results
  (`s.trim().len()` chains).
- `tests/std/string.zyl` byte-identical across engines.

## Done — Vec surface continues: get/clear/extend
- `get(i) -> Option<&T>` (borrow-checked, `None` out of bounds
  including negative), `clear()`, `extend(&[T])` as intrinsics with
  MIR rvalues `VecGet`/`VecExtend` (+ `VecWithLen` reuse for clear).
- Generic unsizing fixed along the way: `&array` now unifies against
  `&[T]` formals (previously only non-generic formals worked), in
  `unify` and the call-site expected check.
- `tests/std/vec.zyl` covers all of it byte-identically.

## Done — Map intrinsics

- `Map<K, V>` is `(ptr, len, cap)` over `{key, value}` entries in
  insertion order. Runtime does linear scans/shifts
  (`zyl_map_insert/get/remove`); codegen generates a per-key-type
  comparator (typed equality for scalars, byte equality otherwise).
- Surface: `new`, `insert` (returns old value), `get`, `contains`,
  `remove`, `len`, `is_empty`. Insert/remove return `Option<V>` and
  update the map triple in place during generation; lowering writes
  the copy back to the receiver place.
- `tests/std/map.zyl` (string + int keys, replace/remove semantics,
  100-entry growth) byte-identical across engines.

## Done — std module loader and `std::io`

- Synthetic modules: the driver loads embedded Zyl sources from
  `zyl-stdlib` as `std::*` modules (`ModuleGraph::add_std_modules`,
  wired into `load_with_std` used by check/run/build). `std::io::*`
  resolves from user code by path.
- `std::io` in Zyl: `write_file`/`read_file` (safe wrappers over CRT
  `fopen`/`fread`/`fwrite`/`fclose`, `Result<_, int>` codes) and
  `read_line` over a new buffered runtime line reader. `eprint`
  builtin added (stderr sink; `main -> Result` errors now also go to
  stderr natively).
- `from_bytes` builtin validates UTF-8 → `Option<string>`.
- Fixes: `&str` literal lowering (fat temp + ref), `gen_print` loads
  through references, `str_parts` derefs `&str` receivers, chained
  call receivers type correctly in MIR.
- Tests: `tests/std/io.zyl` native round-trip (interp refusal
  asserted); `tests/std/read_line.zyl` differential over stdin.

## Done — `std::json` and match ergonomics

- Pure-Zyl JSON: value model (`Num` keeps its lexeme), recursive
  descent parser with coded errors, compact order-preserving
  serializer, `get`/`at`/`as_str`/`is_null` accessors.
- Match ergonomics (language feature): matching `&Enum` binds
  payload references through new `Place::EnumPayload` payload places
  (MIR + codegen addressing + interp + borrow loans); explicit `&`
  patterns still bind by value. Exhaustiveness peels references.
- `string` gains `as_str()`; `&string` unsizes to `&str` in calls.
- Fixed a latent `?`-propagation bug: the Err path reused the Ok
  payload extraction, overflowing the error payload slot for
  large-enum results (native corruption, interpreter unaffected).
- Fixed MIR receiver typing for chained calls (`s.trim().len()`)
  and loop result temps on the break path. `&mut` call arguments
  are reborrows in MIR lowering and the borrow checker.
- `tests/std/json.zyl` byte-identical across engines.

## Done — prelude `Error` trait

- `Error` joins the prelude traits (`message(self) -> string`);
  `main -> Result<(), E>` requires `E: Error` (`E2016` otherwise,
  naming the remedy). Integral and `string` errors are builtin.
- MIR force-instantiates `message` for the entry error ADT; codegen's
  entry wrapper calls it and prints to stderr + newline; the
  interpreter does the same. Scalar/string payloads print directly.
- `tests/std/main_err.zyl`: both engines print `boom` to stderr, exit 1.

## Done — `zyl test` and determinism fixture

- `zyl test <dir-or-file> [--engine=...]`: runs every `.zyl` program
  (exit 0 = pass), reports per-file pass/FAIL and a summary.
  `zyl test tests/std` → 7 passed (main_err fixture lives in
  `tests/errors/` since exit 1 is its expected behavior).
- `tests/std/determinism.zyl`: map insertion order + JSON round-trip
  + vec growth checksum byte-identical across runs and engines.

## Done — `std::mem` layout intrinsics

- Turbofish paths (`name::<T>()`, incl. mid-path `Vec::<int>::new()`)
  parse in expression position.
- `std::mem::size_of::<T>()` / `align_of::<T>()` are compiler
  intrinsics: `SizeOf`/`AlignOf` MIR rvalues computed from the LLVM
  data layout natively and from a MIR layout helper in the
  interpreter (mirrors LLVM struct/enum layout). Unsized types are
  rejected in sema.
- `swap`/`replace` are ordinary generic Zyl fns in `std::mem`.
- Interp `&mut` locals now alias their borrow cell (wrap-in-place),
  and reborrowing a referenced slot returns the same cell — scalar
  `&mut` mutation reaches callers on both engines.
- `tests/std/mem.zyl` byte-identical.

## Done — `std::fmt::to_string`

- `to_string()` on integers, floats, bool, char, and string, via a
  `ToString` rvalue and runtime format helpers (deterministic Rust
  `{}` formatting for floats). `main_err` fixture now exercises it.
- MIR receiver typing handles paren/literal/binary/unary/call
  receivers for chained method calls.

## Done — `zyl doc` catalogue

- `zyl doc [--check] [dir]` (default `crates/zyl-stdlib/src`):
  prints every public item with signature and preceding `///` docs;
  `--check` exits 1 listing undocumented items. All std pub items
  documented (12 items).

## Done — Vec::sort

- `sort()` over any `T: Ord`: runtime insertion sort, generated
  comparators for scalars/strings, instantiated `Ord::cmp` wrappers
  for ADTs. Primitives satisfy Eq/Ord bounds by builtin.
- `sort_by`/`map`/`filter`/`fold` remain blocked on closure
  execution (lambda lifting is the next language slice).

## Done — closures (lambda lifting) and higher-order Vec

- Closures are lambda-lifted in MIR: a synthetic function per literal
  instance, taking the heap closure object `{fnptr, captures...}` as a
  hidden first parameter; `MakeClosure` builds the object, `ClosureCap`
  extracts captures. Mutable scalar captures go by `&mut` with
  deref-rewriting of bare reads/writes inside the synthetic body.
- Codegen: `MirTy::Fn` lowers to a pointer; `Callee::Local` loads the
  fn pointer and calls with the object as first argument. The
  interpreter mirrors this with `Value::Closure`.
- `Vec::map`/`filter`/`fold`/`sort_by` are intrinsics over those
  closures (new MIR rvalues; codegen loops; runtime
  `zyl_vec_sort_ctx` with a generated comparator wrapper).
- Sema records each literal's inferred `Fn` type (`closure_tys`) so MIR
  lifting knows parameter/return types without an expected type.
  The planned `E2009` restriction for capture-bearing literals passed
  to user `Fn` parameters is unreachable: the grammar has no `fn`
  type syntax, so only intrinsics receive closures.
- `tests/std/closures.zyl` and `tests/std/higher.zyl` byte-identical
  across engines.

## Done — container element drops (2026-12-12)

Dropping a `Vec`/`Map`/`ArenaVec` now runs element drops front to
back (previously only the buffer was freed — `Map` buffers leaked
entirely), and `clear()` drops the removed tail via the new
`drop_removed` flag on `VecWithLen`/`ArenaVecWithLen` (pop
write-back passes `false`). Panic-unwind glue covers `Map`/
`ArenaVec` locals. Pinned by `tests/std/vec_drop.zyl` on all
engines. A full Zyl-body `Vec`/`Map` rewrite was re-assessed the
same day and rejected: no raw-pointer arithmetic/indexing exists
in the language, and the interpreter has no modeled raw heap
(it refuses ptr→int casts and foreign calls), so Zyl-over-extern
containers would break interp agreement for every Zyl-over-Vec
module. Details in the exceptions ledger.

## Bootstrap prerequisites (2026-12-12)

Landed for self-hosting, one slice per commit: `std::env`
(argv/env), `std::fs` + byte I/O, raw-pointer arithmetic and
indexing, `std::mem` raw allocation/copy, `std::process`
(exit + spawn), fn-pointer types with fn-item thunks, and
wrapping/saturating arithmetic (see the exceptions ledger for
pins). `std::hash` ships the FNV hash functions;
`HashMap`/`HashSet` are blocked on a MIR nested-generic
substitution bug documented there. Also fixed en route:
`to_string()` on `str`/`string` operands (and fat-reference
loads) produced garbage strings in codegen.

## Phase 9 gate evaluation (2026-12-10)

Gate commands all pass:

- `zyl test tests/std` — 12 passed, 0 failed (both engines via the
  `std_agrees_across_engines` harness plus io/read_line fixtures).
- `zyl doc --check` — 12 documented items, 0 undocumented.
- Determinism double-run — byte-identical outputs.

Exceptions, final status 2026-12-12:

- Collections are intrinsic (compiler-provided) rather than Zyl
  bodies — **by design**, the same boundary Rust draws at `alloc`:
  containers that own heap buffers need raw allocation. The
  Zyl-authored modules are `std::io`, `std::json`, `std::mem`,
  `std::sync`, `std::thread`, `std::rc`, `std::set`, `std::deque`;
  `Set`/`Deque` are Zyl over `Vec`.
- Everything listed as "remaining" in the first slice is now closed:
  `Vec::windows`/`chunks`/`get`/`clear`/`extend`/`iter`/`sort`
  (+ `map`/`filter`/`fold`/`sort_by` via closures), `Set`/`Deque`,
  `string::parse::<int|float|bool>`, `std::mem` layout intrinsics,
  `std::json`, `zyl test`, and the doc catalogue. `Vec::new_in` is
  excluded by rule (`E4009`, drop types), and the arena-backed
  container is `ArenaVec<T>` (2026-12-12): `ArenaVec::new_in(&a)` with
  `push`/`pop`/`len`/`is_empty`/`get`/`clear`, growth allocated from
  the arena; pinned by `tests/std/arena_vec.zyl`,
  `arena_vec_return_escape_is_e4007`, and
  `crates/zyl-sema/tests/check.rs::arena_allocations` — see the
  Phase 7 ledger. `unsafe` is confined to `std::io`/`std::mem`.

Benchmark rows (published): earlier Windows rows
`windows-4e0bcc6.json` and `windows-3b17fa7.json` met both budgets
(0.98× Rust / 1.13× C and 0.97× / 1.11×). Current rows at `7d4fabb`
(release-stripped binaries, interleaved harness): **checked 1.01×
Rust / 1.15× C** (`windows-7d4fabb.json`, `geomean_vs_c` 1.1545) and
the sanctioned **unchecked row 1.01× / 1.18×**
(`windows-7d4fabb-unchecked.json`). Linux (WSL2, `linux-a7344ea.json`,
pre-strip) is 1.14× / 1.23×. Checksums agree across Zyl/Rust/C on every
row. Full analysis: `.zyl/progress/2026-12-10-post-1.0-exceptions.md`.
