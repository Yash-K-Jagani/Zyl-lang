# Tuple Panic-Cleanup Parity Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make panic/unwind drop the same live tuple fields as normal scope exit across `interp`, `native`, and `jit`, without changing MIR lowering.

**Architecture:** Both LLVM emitters register per-leaf cleanup entries for tuple locals/params (recursively through nested tuples) and remove the exact leaf entries on field moves, whole-local moves, drops, and reassignments. The interpreter mirrors ownership by clearing moved tuple fields and recursively dropping live tuple fields during frame unwind. MIR lowering and MIR text remain unchanged.

**Tech Stack:** Rust (`zyl-codegen`, `zyl-interp`, `zyl-driver` tests), Zyl bootstrap LLVM emitter (`bootstrap/src/llvm_emit.zyl`), LLVM IR via clang, existing runtime `CleanupStack`.

**Spec:** `docs/superpowers/specs/2026-12-25-tuple-cleanup-parity-design.md`

## Global Constraints

- Never edit `bootstrap/src/*.zyl` while a bootstrap/check_dump/mir-dump build or check run is in flight.
- MIR lowering (`crates/zyl-mir/src/lower.rs`, `bootstrap/src/sema.zyl`) is **not** changed in this slice; stage-0/stage-1 MIR text must stay byte-identical.
- Mirror LLVM emitter behavior in `crates/zyl-codegen/src/emit.rs` and `bootstrap/src/llvm_emit.zyl`.
- All engines (`interp`, `native`, `jit`) must produce identical stdout and exit code for the new panic tests.
- Keep existing `tests/std/pattern_drop.zyl` and other drop fixtures passing.
- Tuple cleanup leaves are only existing cleanup types (`is_drop_local_ty` / `em_is_cleanup_ty`: `Vec`/`Map`/`ArenaVec`, user `Drop` ADTs, large heap arrays); nested tuples recurse. Enums/`Box` cleanup parity stays out of scope.
- Linux-style LF source edits are fine; preserve existing file line endings.

## Review Focus

- Nested tuple field move (`let x = t.0.1;`): unwind must drop `x`, then the remaining live leaves of `t` front-to-back, dropping each once.
- Whole tuple move / consumption into a tuple literal or call: source local must not remain registered; destination owns the leaves exactly once.
- Partial tuple move followed by tuple replacement (`take(t.1); t = (G3, G4); panic`): old live fields drop at assignment, new leaves drop at unwind, moved-to-callee field drops at the callee once.
- Tuple field move followed by normal exit / drop-on-assign and panic elsewhere: no double-drop of moved field; existing large-array element move behavior stays unchanged (pinned by existing `panic_after_large_array_element_move_drops_moved_value_once`, while buffer cleanup entry retention is keeping existing buffer-free behavior).
- Declaration order across locals (`let t = (G1, G2); let later = G3; panic`): unwind drops `later` before `t`'s fields, and `t`'s fields drop front-to-back.

---

### Task 1: Stage-0 emitter + interpreter tuple cleanup

**Files:**
- Modify: `crates/zyl-codegen/src/emit.rs`
- Modify: `crates/zyl-interp/src/eval.rs`
- Test: `crates/zyl-driver/tests/cli.rs`

**Interfaces:**
- Consumes: existing `is_drop_local_ty`, `glue_for`, `emit_cleanup_push/remove`, `cleanup_remove_local`, `cleanup_remove_place_root` in `emit.rs`; `frame_inits`, `drop_frame_locals`, `drop_value_typed`, `set_place` in `eval.rs`.
- Produces (stage 0, in `emit.rs`):
  - `fn cleanup_tuple_leaves(&mut self, ty: &MirTy) -> Vec<(Vec<usize>, MirTy)>` — front-to-back leaf `(path, leaf_ty)` pairs for a tuple type; empty for non-tuples; descends nested tuples; leaf only when `is_drop_local_ty(leaf_ty)`.
  - `fn cleanup_has_entries(&mut self, ty: &MirTy) -> bool` — `is_drop_local_ty(ty) || !cleanup_tuple_leaves(ty).is_empty()`.
  - `fn cleanup_register_local(&mut self, state: &FnState, local: LocalId, func_index: usize, frame_tag: Value, span: Span) -> Result<(), String>` — pushes root entry for non-tuple cleanup types; for tuples pushes one entry per leaf at its GEP address in reverse leaf order (leaf glue from `glue_for(leaf_ty, func_index, local, span)`).
  - `fn tuple_leaf_address(&mut self, state: &FnState, local: LocalId, path: &[usize], span: Span) -> Result<Value, String>` — walks GEPs from `state.allocas[&local]` using tuple LLVM types.
  - `fn cleanup_remove_tuple_under(&mut self, state: &FnState, local: LocalId, prefix: &[usize], span: Span)` — removes entries for every leaf path starting with `prefix`.
  - `cleanup_remove_local` extended: tuple locals remove all leaf entries; non-tuple unchanged.
  - `cleanup_remove_place_root` unchanged for non-tuple conservative removal; add a tuple-path helper used by field moves/drops.
- Produces (interpreter, in `eval.rs`): moved tuple fields set to `Value::Unit` in the source tuple/root; `drop_frame_locals` recursively drops live tuple locals via `drop_value_typed`.

- [x] **Step 1: Update/add cross-engine panic regression tests in `crates/zyl-driver/tests/cli.rs`**

Update `panic_after_partial_tuple_move_drops_moved_value_once` expected stdout from `"after G1 "` to `"after G1 G2 "`.

Add these tests using `assert_panic_drops_once_all_engines` with the existing `struct G { id: int }` / `Drop` print `G<id> ` pattern:

```rust
#[test]
fn panic_drops_untouched_tuple_fields_once() {
    assert_panic_drops_once_all_engines(
        "untouched-tuple",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let t = (G { id: 1 }, G { id: 2 });\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v);\n}\n",
        "after G1 G2 ",
    );
}

#[test]
fn panic_after_whole_tuple_move_drops_once() {
    assert_panic_drops_once_all_engines(
        "whole-tuple-move",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let t = (G { id: 1 }, G { id: 2 });\n    let u = t;\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v);\n}\n",
        "after G1 G2 ",
    );
}

#[test]
fn panic_after_tuple_literal_consumption_drops_once() {
    assert_panic_drops_once_all_engines(
        "tuple-literal-consumption",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let t = (G { id: 1 }, G { id: 2 });\n    let u = (t, G { id: 3 });\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v);\n}\n",
        "after G1 G2 G3 ",
    );
}

#[test]
fn panic_after_nested_tuple_field_move_drops_live_leaves_once() {
    assert_panic_drops_once_all_engines(
        "nested-tuple-field-move",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let t = ((G { id: 1 }, G { id: 2 }), G { id: 3 });\n    let x = t.0.1;\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v + x.id);\n}\n",
        "after G2 G1 G3 ",
    );
}

#[test]
fn panic_after_tuple_partial_move_and_replacement_drops_once() {
    assert_panic_drops_once_all_engines(
        "tuple-partial-replace",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn take(x: G) -> () {}\nfn main() -> () {\n    let mut t = (G { id: 1 }, G { id: 2 });\n    take(t.1);\n    t = (G { id: 3 }, G { id: 4 });\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v);\n}\n",
        "G2 G1 after G3 G4 ",
    );
}

#[test]
fn panic_drops_tuple_fields_in_declaration_order() {
    assert_panic_drops_once_all_engines(
        "tuple-declaration-order",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let t = (G { id: 1 }, G { id: 2 });\n    let later = G { id: 3 };\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v + later.id);\n}\n",
        "after G3 G1 G2 ",
    );
}
```

- [x] **Step 2: Run the targeted CLI tests to verify they fail**

Run: `cargo test -p zyl-driver --test cli panic_ -- --nocapture`
Expected: FAIL on new tuple tests (and updated partial-tuple test) because tuple fields are not dropped on unwind.

- [x] **Step 3: Implement tuple cleanup helpers in `crates/zyl-codegen/src/emit.rs`**

- Add `cleanup_tuple_leaves` (front-to-back recursion over `MirTy::Tuple`, only descending nested tuples and emitting leaves when `self.is_drop_local_ty(elem)`; call `is_drop_local_ty` through `&mut self`).
- Add `tuple_leaf_address` (walk path via `self.ty(&MirTy::Tuple(...))` + `self.builder.gep(tuple_llvm, addr, &[zero32, idx_const])`).
- Add `cleanup_has_entries`.
- Add `cleanup_register_local`: for non-tuple only push root when `is_drop_local_ty`; for tuple, get leaves, iterate `.rev()`, compute address, call `glue_for(&leaf_ty, func_index, local, span)` and `emit_cleanup_push(glue, addr, frame_tag)`. Use `state.allocas[&local]` as base.
- Add `cleanup_remove_tuple_under(state, local, prefix, span)` removing each leaf whose path starts with `prefix` via `emit_cleanup_remove(addr)`.
- Extend `cleanup_remove_local`: if local type is `MirTy::Tuple(_)`, compute leaves and remove every leaf address; otherwise keep existing root-entry behavior.
- In `generate_function`: use `cleanup_has_entries` for `needs_cleanup_pop`; replace param registration with `cleanup_register_local`; replace assignment-local registration with `cleanup_register_local`; in `Stmt::Drop` local branch use `cleanup_remove_local` guarded by `cleanup_has_entries` (or let helper no-op) and for projection branch: if `place` is a pure `Place::Field` chain rooted at a tuple local (validate tuple types along the chain), call `cleanup_remove_tuple_under(root, path, span)`; otherwise keep existing `ty_needs_drop_action` + `cleanup_remove_place_root`.
- In `gen_rvalue`:
  - `Rvalue::Field { place, index }`: after non-Copy field load, if base/root path is a tuple field path (all steps `Local`/`Field` within tuple types), remove cleanup entries under `base_path + [index]`; else keep `cleanup_remove_place_root`.
  - `Rvalue::Index { place, index }`: if the base place type is `MirTy::Array(..)` (after deref), do **not** remove cleanup root (keep buffer entry); otherwise keep existing `cleanup_remove_place_root`.
  - `Rvalue::Use(local)` keeps `cleanup_remove_local` which now handles tuples; `Deref`/`EnumPayload` keep existing root removal.
- Verify no other call site needs changing for tuple leaves; `cleanup_remove_place_root` continues to remove root address for non-tuple types.

- [x] **Step 4: Implement interpreter tuple move/unwind tracking in `crates/zyl-interp/src/eval.rs`**

- Add a helper that decides whether a `Place` `Field`-chain is a tuple-rooted path for the current function's local types; use it in `Stmt::Assign` cleanup.
- In `Stmt::Assign`:
  - After `computed` is evaluated, for `Rvalue::Field { place, index }` when `!result_copy` and the moved place `Place::Field(place.clone(), *index)` is a tuple-rooted field path, clear it with `self.set_place(func, locals, &moved_place, Value::Unit, *span)?;`. Do this before/independently of `moved_roots`; do not add tuple roots to `moved_roots` (skip removing tuple locals from `inits` for projection moves).
  - For `Rvalue::Index`/`Deref`/`EnumPayload`, keep existing `moved_roots` behavior except skip root removal when the root local's declared type is `MirTy::Tuple(_)` (tuple ownership is handled by field clearing / whole-local moves).
  - In consumed locals loop (`Rvalue::Use`, `Struct`/`Variant`/`Tuple`/`Array` fields, `BoxCast`), also clear non-Copy tuple locals: `if matches!(func.local_ty(src), MirTy::Tuple(_)) && !Self::mir_is_copy(&func.local_ty(src)) { locals[src] = Value::Unit; inits.remove(&src); }` (skip when `Some(src) == dest_local` as existing).
- In `drop_frame_locals`:
  - Unwrap `Value::Ref` for declared tuple as well as owned ADTs.
  - Add tuple branch: if `matches!(declared.deref_ref(), MirTy::Tuple(_))`, set slot to `Value::Unit` and call `let _ = self.drop_value_typed(&owned, &declared, span);` then continue. Do not double-drop; existing ADT/enum branches remain unchanged.
- Ensure `drop_value_typed` tuple path drops fields front-to-back and `Value::Unit` fields are no-ops (already true).

- [x] **Step 5: Run targeted CLI tests to verify all engines pass**

Run: `cargo test -p zyl-driver --test cli panic_ -- --nocapture`
Expected: PASS all `panic_*` tests, including the updated partial-tuple expectation and new tuple tests.

- [x] **Step 6: Run std drop fixture**

Run: `cargo test -p zyl-driver --test std std_agrees_across_engines -- --nocapture`
Expected: PASS (includes `pattern_drop`, `param_drop`, `tuple_drop`, `enum_drop`, `assign_drop`).

- [x] **Step 7: Commit**

```bash
git add crates/zyl-codegen/src/emit.rs crates/zyl-interp/src/eval.rs crates/zyl-driver/tests/cli.rs
git commit -m "codegen: drop live tuple fields on panic unwind"
```

---

### Task 2: Stage-1 LLVM emitter mirror + LLVM corpus fixture

**Files:**
- Modify: `bootstrap/src/llvm_emit.zyl`
- Create: `bootstrap/llvm-corpus/tuple_unwind.zyl`
- Test: `bootstrap_llvm_ir_compiles_and_runs` (in `crates/zyl-driver/tests/bootstrap.rs`)

**Interfaces:**
- Consumes: stage-1 emitter helpers `em_is_cleanup_ty`, `em_cleanup_glue`, `em_cleanup_push`, `em_cleanup_remove`, `em_cleanup_remove_local`, `em_drop_place`, `em_stmt`, `em_emit_fn`, `em_place_of`, `em_field_ty`, `em_llvm_ty`, `em_place_root_id`.
- Produces (`bootstrap/src/llvm_emit.zyl`):
  - tuple cleanup-leaf enumeration over MIR type strings, mirroring stage-0 `cleanup_tuple_leaves` (recursive tuple field split with `em_split_commas`, leaf when `em_is_cleanup_ty(types, drops, field_ty)`)
  - `em_cleanup_has_entries(types, drops, t)` used for `needs_pop` detection (true for cleanup types and tuples containing any cleanup leaf)
  - `em_cleanup_register_local(s, f, id, ty)` registering root entry for non-tuple or per-leaf entries at GEP field addresses in reverse leaf order for tuple type (glue via `em_cleanup_glue`)
  - `em_cleanup_remove_tuple_under(s, f, local, path)` / removal at a place address for `Stmt::Drop` and field-move projections
  - extended `em_cleanup_remove_local(s, f, id)` removing all tuple leaf entries when local type is a tuple.

- [x] **Step 1: Add `bootstrap/llvm-corpus/tuple_unwind.zyl`**

```zyl
// Panic unwind drops live tuple leaves only: moved fields live in their
// destination locals, untouched leaves are removed at their exact field
// addresses, and nested tuple leaves register/remove recursively.

struct Guard {
    id: int,
}

impl Drop for Guard {
    fn drop(&mut self) -> () {
        print("G");
        print(self.id);
        print(" ");
    }
}

fn main() -> () {
    let t = (Guard { id: 1 }, Guard { id: 2 }, Guard { id: 3 });
    let x = t.1;
    let u = (Guard { id: 4 }, Guard { id: 5 });
    let y = u.0;
    let nested = ((Guard { id: 6 }, Guard { id: 7 }), Guard { id: 8 });
    let n = nested.0.1;
    print("before ");
    let zero = 0;
    let v = 1 / zero;
    print(v + x.id + y.id + n.id);
}
```

Expected stage-0/stage-1 stdout: `"before G7 G4 G5 G2 G1 G3 "` with exit code 1 (the gate compares stage-1 IR compiled output to stage-0).

- [x] **Step 2: Run the LLVM gate to confirm the new fixture fails before the mirror**

Run: `cargo test -p zyl-driver --test bootstrap bootstrap_llvm_ir_compiles_and_runs -- --nocapture`
Expected: FAIL with stdout mismatch for `tuple_unwind.zyl` (stage 1 only drops the moved binding locals, not remaining tuple leaves). Note: this gate takes several minutes.

- [x] **Step 3: Mirror the stage-0 tuple cleanup logic in `bootstrap/src/llvm_emit.zyl`**

Implement the stage-1 equivalents in Zyl using existing string-type helpers:

- Add helper(s) to recursively process tuple MIR types from field type strings:
  - tuple type string detection `(T1, T2, ...)` with `em_split_commas`;
  - for registration: recurse tuple fields in reverse index order, emitting `em_cleanup_push` at GEP address `getelementptr <tuple_llvm_ty>, ptr <addr>, i32 0, i32 <idx>` with glue from `em_cleanup_glue(s, field_ty)` for leaf field types (`em_is_cleanup_ty` true); recurse for nested tuple fields.
  - for removal of all leaves under a place path/address: recurse and emit `em_cleanup_remove(addr)` for each leaf (or compute leaf path text and use `em_place_of`), guarded by `em_is_cleanup_ty`.
- Add `em_cleanup_has_entries(types, drops, t)` and use it:
  - in `em_emit_fn` `needs_pop` checks for params and locals;
  - param cleanup registration at function entry (replace `em_is_cleanup_ty` check with `em_cleanup_register_local` / tuple leaf registration);
  - `em_stmt` local assignment registration (replace root push when `em_is_cleanup_ty` with `em_cleanup_register_local`, skipping aliases_receiver as today).
- Extend `em_cleanup_remove_local`:
  - if local type is a tuple, compute base `%s<id>` and recursively remove every tuple leaf entry;
  - else keep existing root removal when `em_is_cleanup_ty`.
- Update `em_drop_place`:
  - local drop (`id >= 0`) already calls `em_cleanup_remove_local`, now tuple-aware; also ensure local tuple drop removal runs even if `em_needs_drop` false? Use cleanup-aware condition (existing calls local unconditionally at end; keep).
  - projected drop: after computing `p = em_place_of(s, f, ptxt)`, if the root local MIR type is a tuple and `ptxt` is a pure dot-field path (no `[`, `payload(` or `*`), remove cleanup entries under that place address/type via recursive leaf removal; otherwise keep existing `else if needs { em_cleanup_remove_place_root }`.
- Update projection move cleanup in `em_stmt_inner`:
  - `Rvalue::Field` is parsed in the `em_starts(body, "_")` fallback path (`em_place_value`/`em_place_of`). Before/with non-Copy move, if the place is a tuple-rooted pure dot-field path (root local type is tuple), remove cleanup entries under that field place address (recursive descendant leaves) instead of `em_cleanup_remove_place_root`; otherwise keep root removal. Ensure `em_place_of` can compute field address/type for nested tuple paths (`_0.0.1`).
  - `Rvalue::Index` on an array base: do not call `em_cleanup_remove_place_root` for non-Copy element moves (keep large-array buffer cleanup); keep existing behavior for other roots.
  - `Rvalue::Use(local)` calls `em_cleanup_remove_local` which now handles tuples; consumed args via `em_cleanup_remove_consumed_args` likewise.
- Avoid changing MIR text/sema/lowerer files; only `bootstrap/src/llvm_emit.zyl`.

- [x] **Step 4: Re-run the LLVM gate to verify all corpus files including `tuple_unwind.zyl` pass**

Run: `cargo test -p zyl-driver --test bootstrap bootstrap_llvm_ir_compiles_and_runs -- --nocapture`
Expected: PASS (stage-1 IR at O0/O2/O3/debug and stage-0 match exit code and stdout on all corpus files).

- [x] **Step 5: Verify MIR parity is unaffected**

Run: `cargo test -p zyl-driver --test bootstrap bootstrap_mir_matches_stage0 -- --nocapture`
Expected: PASS (no lowering changes; MIR byte-identical). Optional if time is tight, but preferred because `bootstrap/src/llvm_emit.zyl` changed and stage-1 MIR compiler compiles it.

- [x] **Step 6: Commit**

```bash
git add bootstrap/src/llvm_emit.zyl bootstrap/llvm-corpus/tuple_unwind.zyl
git commit -m "bootstrap: mirror tuple panic cleanup in LLVM emitter"
```

---

### Task 3: Docs, stage-2/full verification, final commit

**Files:**
- Modify: `docs/DESIGN.md`
- Modify: `docs/plans/2026-12-13-self-hosting-bootstrap.md`
- Modify: `docs/superpowers/specs/2026-12-25-tuple-cleanup-parity-design.md` (status to landed/accepted wording if desired)

**Interfaces:**
- Consumes: landed Tasks 1–2.
- Produces: updated design/plan docs and verified branch.

- [x] **Step 1: Update docs**

- In `docs/DESIGN.md` drop-policy section (near partial-move/pattern ownership notes), add a short paragraph: panic unwind registers per-leaf cleanup entries for tuple locals/params (nested tuples recurse) in both emitters, removes exact leaf entries on field moves/whole moves/drops/reassignments, retains large-array buffer cleanup across element moves, and the interpreter clears moved tuple fields and drops live tuple fields on unwind. Note out-of-scope unchanged gaps (enum/Box panic cleanup beyond existing behavior).
- In `docs/plans/2026-12-13-self-hosting-bootstrap.md` follow-up ledger, add the tuple panic-cleanup parity entry and test/corpus coverage (`tuple_unwind.zyl` in `bootstrap/llvm-corpus`, new CLI panic tests). Do not change the "twenty-eight mir-corpus files" count because no new MIR corpus file is added.

- [x] **Step 2: Run stage-2 fixpoint gate**

Run: `cargo test -p zyl-driver --test bootstrap bootstrap_stage2_fixpoint -- --nocapture`
Expected: PASS (B2/B3 outputs byte-identical on corpus/own sources and match stage 0; `bootstrap/src/llvm_emit.zyl` changes compile through B1→B2→B3).

- [x] **Step 3: Run remaining verification sweeps**

Run:
```powershell
cargo test -p zyl-driver --test cli --test std --test corpus --test conformance --test contracts --test ffi --test generics --test never_panics --test slice
cargo test -p zyl-driver --test bootstrap -- --skip bootstrap_stage2_fixpoint --skip bootstrap_llvm_ir_compiles_and_runs --skip bootstrap_mir_matches_stage0
cargo test --workspace --lib
cargo build -p zyl-driver --bin zyl
```
Expected: all PASS. (If `bootstrap_mir_matches_stage0` was skipped in Task 2, run it here instead of skipping; it should pass because lowering is unchanged.)

- [x] **Step 4: Commit docs and push**

```bash
git add docs/DESIGN.md docs/plans/2026-12-13-self-hosting-bootstrap.md docs/superpowers/specs/2026-12-25-tuple-cleanup-parity-design.md docs/superpowers/plans/2026-12-25-tuple-cleanup-parity.md
git commit -m "docs: record tuple panic cleanup parity"
git push origin main
```

- [x] **Step 5: Confirm clean tree and report verification**

Run: `git status --short; git log -3 --oneline`
Expected: clean tree, synced with `origin/main`.
