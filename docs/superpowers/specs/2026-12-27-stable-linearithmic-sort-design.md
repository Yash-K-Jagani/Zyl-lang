# Stable linearithmic `Vec` sort (design)

Date: 2026-12-27
Status: implemented

## Intent

Zyl's runtime currently sorts `Vec` values with insertion sort in
`zyl_vec_sort` and `zyl_vec_sort_ctx`, so sorting is O(n²) on large or
adversarial inputs. The interpreter has the same insertion-sort loop.

This is the first slice of the Blood-inspired engineering work: keep Zyl 1.0's
language surface frozen, fix one measured runtime problem at a time, and prove
each change before moving on. Later slices will tackle `Map`, release binary
size, build/object caching, and the profile/bench regression workflow.

## Goals

- Make `Vec::sort` and `Vec::sort_by` stable and O(n log n) worst case for
  native/JIT programs through the runtime.
- Preserve ordering, stability, comparator semantics, and cross-engine output.
- Mirror the same algorithm in the interpreter so the oracle does not keep
  the old quadratic implementation and engine comparison behaviour stays
  aligned.
- Keep the public language and runtime ABI unchanged.

## Non-goals

- Changing `Map`, hashing, string representation, or binary size.
- Changing `Vec::sort` / `sort_by` signatures or adding new language features.
- Promising a particular number or order of comparator calls as API.
- Fixing comparator-panic cleanup semantics beyond preserving current
  behaviour; sorting owning elements while a comparator panics remains a
  separate ownership edge case.

## Approaches considered

- **Runtime-and-size first, one change at a time (selected).** Start with the
  smallest isolated runtime defect: replace insertion sort with stable merge
  sort in the runtime and interpreter, measure it, then proceed to `Map`,
  binary size, build caching, and tooling as separate design/plan cycles.
- **Compiler-speed first.** Add object caching first. This improves build
  time but leaves quadratic sorting and the `zlisp`/data-structure costs in
  place.
- **Tooling first.** Build the full profile/bench regression workflow before
  any runtime change. Safer, but delays every user-visible improvement; a
  minimal before/after measurement is enough for this slice.

## Constraints

- Zyl 1.0 surface stays frozen; no syntax or type-system changes.
- Existing `Map`/`Vec` ABI remains source-compatible. No codegen changes are
  needed for this slice because the runtime function signatures stay intact.
- Native and JIT share the runtime implementation. Interpreter output must
  remain byte-identical.
- Only measure and land changes that are verified against the comparison and
  correctness gates.

## Design

### Runtime (`crates/zyl-runtime/src/lib.rs`)

- Factor the shared stable merge-sort core behind `zyl_vec_sort` and
  `zyl_vec_sort_ctx`. Each remains a thin ABI wrapper passing either the
  two-argument comparator or the context-aware comparator.
- Use a bottom-up stable merge sort over raw element bytes, with element
  movement by byte copy and an aligned temporary buffer of `len * elem_size`
  bytes (at least 16-byte alignment; not a byte-only allocation that could
  misalign typed comparator loads).
- During merge, take from the left run when `cmp(left, right) <= 0`; this keeps
  equal elements in their original order. Alternate source/destination passes
  and copy back to the caller's buffer only when needed.
- Complexity is O(n log n) comparisons in all cases and O(n) temporary space.
  `len < 2` remains a no-op.
- Preserve comparator return convention (negative/zero/positive) and context
  forwarding for `sort_by`.

### Interpreter (`crates/zyl-interp/src/eval.rs`)

- Replace the two insertion-sort loops (`VecSort` and `VecSortBy`) with the
  same bottom-up stable merge structure. Comparator calls keep returning an
  integer order; the same `<= 0` rule keeps stability and call order aligned
  with the runtime where comparisons are observable.
- Keep existing scalar comparison fallback for `Vec::sort` and closure
  invocation for `sort_by`.

### Unchanged

- No changes to sema signatures, MIR, LLVM IR generation, bootstrap emitters,
  stdlib source, or runtime ABI declarations.

## Verification

- Add a cross-engine std fixture (interpreter/native/JIT, byte-identical
  stdout) covering:
  - equal-key stability for both `Vec::sort` with an `Ord` type and
    `Vec::sort_by`;
  - already sorted, reverse sorted, all-equal, empty, and single-element
    vectors;
  - a deterministic medium-sized shuffled vector to exercise multiple merge
    passes.
- Add Rust unit tests around the runtime sort entry points for known edge
  cases and stability, if the runtime test harness supports them cleanly.
- Run existing sort/higher/book collections/std and CLI suites:
  `cargo test -p zyl-driver --test std`, `cargo test -p zyl-driver --test cli`,
  plus the relevant driver/workspace checks.
- Run the comparison suite (`cargo test -p zyl-driver --test eval` or the
  documented compare test) and confirm byte-identical stdout/exit codes.
- Measure before/after native runtime with a deterministic sort-heavy
  workload through `Vec::sort` and `sort_by` (same input and output), and
  note the recorded numbers with the slice. Existing comparison programs that
  use sorting (`zword`, `zlog`, `zcsv`, `ztree`) are part of the regression
  check.
