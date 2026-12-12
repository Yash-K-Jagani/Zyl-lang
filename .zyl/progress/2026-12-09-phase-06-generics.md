# Phase 6 progress

**Started:** 2026-12-09
**Status:** gate passed 2026-12-10 (with recorded exceptions below). All four slices committed and pushed: generics (`bf2195e`), traits+bounds (`03dd182`), dyn (`418e099`), Box<dyn> (`29a8c85`), operators (`fa02816`).

## Done - generic items (sema)

- `Ty::Param(u32)` with per-item parameter scopes for functions, ADTs,
  aliases and impls (`generic_params`, `owner_generic_params`,
  `impl_self_ty`); methods inherit the impl's arguments, e.g. a method of
  `impl<T> Pair<T>` sees `self: &Pair<T>`.
- Bidirectional inference: literals take the formal type when it is
  concrete; a still-generic formal leaves the argument unconstrained, and
  the call's type arguments come from unifying the parameter templates
  against the actual argument types. Struct literals and variant
  constructors unify field/payload templates the same way.
- Generic aliases now resolve their target in the alias's own parameter
  scope (`type Pair2<T> = Pair<T>;` no longer reports `E1002`).
- `E3011`: a type parameter used by no field or signature is an error.
- Generics are no longer gated by `E0000`; only traits/`dyn` still are.

## Done - monomorphization (MIR)

- One instance per (function, type-argument tuple), keyed by rendered
  arguments; recursion reuses the queued instance instead of looping.
- Instances are lowered from a work queue so callees created mid-lowering
  are appended and lowered in the same pass.
- Symbols get a deterministic suffix from the type arguments:
  `crate.Pair.first__int`, `crate.Wrap.get__Pair_int_`; non-generic
  symbols are unchanged.
- Substitution is applied to locals, places, struct/variant fields and
  call return types; `MirTy::Param` never reaches codegen.
- Cap: 100k instances (`E3010`), overridable with `ZYL_MAX_INSTANCES`.
  The diagnostic names the function and its growing type arguments, and
  lowering stops instead of hanging. `tests/generics/deep.zyl` is the
  regression fixture.

## Tests

- `crates/zyl-mir/tests/lower.rs`: sharing/mangling across call sites,
  cap diagnostic.
- `crates/zyl-sema/tests/check.rs`: inference for generic functions,
  structs, methods, generic aliases, `E3011`.
- `crates/zyl-driver/tests/generics.rs`: interpreter and native agree on
  `tests/generics/basics.zyl` (structs, enums, methods, nested generic
  arguments, recursion).

## Done - traits + bounds

- `trait` declarations (required/default methods, associated types with
  optional defaults), `impl Trait for Type`, supertraits (`trait O: E`),
  generic traits and generic impls. Trait bodies wrap members in
  `TraitItem` nodes — declaration collection unwraps them.
- Dispatch is monomorphized: MIR resolves inherent → impl method →
  trait default (instantiated per impl with `Self` + trait args seeded),
  so default methods calling `self.required()` land on the impl.
- Coherence: overlapping impls `E3002`, orphan rule `E3001` (prelude
  trait + foreign type only; a local trait may target a prelude type —
  the `Display for Result<T, MyError>` pattern), missing/extra methods
  `E3003`/`E3004`, signature mismatch `E3005`, ambiguity `E3006`,
  missing supertrait `E3008`, assoc types `E3015`–`E3017`.
- Bounds: inline `<T: Ord>` and `where` clauses recorded on functions,
  ADTs, traits and impls; enforced at generic calls, ADT instantiation
  and struct literals (`E3013`); bound-provided methods callable on
  type-parameter receivers. Parametric impls can satisfy bounds when
  their own impl bounds hold recursively.
- `Self` as a type in impl signatures resolves to the impl's self type
  (new `current_self_ty` context); in trait declarations it stays
  parameter 0. Bare `type Item;` parses in trait bodies only.
- Fixed latent MIR bug: `&self` methods called on an already-reference
  receiver (`self` inside a default method) produced `&&T`; the receiver
  is now passed through. Borrow checker: field moves tracked at the
  root place so `self.w * self.h` on a by-value receiver checks.
- Corpus case `e0000-feature-traits` renamed to `e0000-feature-dyn`
  (traits are enabled now; `dyn` is the remaining `E0000`).

## Tests (traits slice)

- `crates/zyl-sema/tests/check.rs`: dispatch through impls/defaults,
  `E3002`–`E3008` validation, assoc types, bounds (`E3013`/`E3014`).
- `tests/generics/traits.zyl` (+`.out`): required/default/overridden
  methods, supertrait default calling both traits, generic impl,
  associated type definition — interp and native agree byte-for-byte.

## Known limits

- Associated-type projection (`T::Item`) — **supported** since the
  2026-12-11 sweep (`Ty::Projection` with impl lookup, `E3020` when
  unresolvable; `associated_type_projections_resolve`).
- Bound dispatch on type parameters is scope-index based; exotic
  cross-scope generic trait-method calls may be loose in sema (MIR
  always resolves concretely).

## Done - dyn (&dyn forms)

- `dyn Trait` is a fat pointer (data + vtable) in both engines; the
  only unsizing site is the explicit cast `&x as &dyn Trait`
  (implicit unsizing is a type error). `&mut dyn` works, mutations
  through it are visible to the owner.
- `Ty::Dyn(TraitId, args)` in sema, `MirTy::Dyn` in MIR (`&dyn` *is*
  the fat pointer; no extra reference layer). `Rvalue::DynCast` /
  `Rvalue::CallDyn`, `Program::vtables` built at cast sites in slot
  order (`Checker::dyn_slots`: own methods, then supertraits).
- Object safety `E3018`: generic methods, associated functions
  returning `Self`, and by-value `self` receivers (implicit `Sized`)
  are rejected when a trait is used as `dyn`. Bare `dyn T` by value
  is `E2015`.
- Parser: the `dyn` path is now a `PathType` with generic arguments.
- `E0000` machinery retired (no remaining callers): corpus cases and
  `docs/errors/E0000.md` removed, code reserved in `DIAGNOSTICS.md`.
- MIR text format round-trips dyn casts/calls and vtable tables.

## Tests (dyn slice)

- `tests/generics/shapes.zyl` (plan gate demo) and
  `tests/generics/dynmut.zyl`: interp and native agree byte-for-byte.
- `crates/zyl-sema/tests/check.rs`: explicit-cast requirement,
  `E2015`, `E3018` (generic/by-value).
- `crates/zyl-mir/tests/lower.rs`: dyn program round-trips print/parse.

## Done - Box<dyn Trait>

- `Box<T>` is the sixth prelude type (opaque). Layout: one heap
  pointer for `Box<T>`, the fat (data, vtable) pair for
  `Box<dyn Trait>`.
- Construction is the cast `value as Box<dyn Trait>` (the value moves
  to the heap via `zyl_alloc`); `&value as Box<dyn Trait>` is refused
  (it would clone). Method calls on `Box<dyn>` dispatch through the
  same vtable path as `&dyn`.
- Known limits (both **closed 2026-12-12**): box storage freed on drop
  (concrete glue + vtable header), and method autoderef on
  `Box<Concrete>` supported. See "Recorded exceptions" at the top.

## Tests (box slice)

- `tests/generics/boxdyn.zyl`: interp and native agree byte-for-byte.
- Sema: boxing cast compiles; boxing a reference is `E2009`.
- MIR round-trip covers `box_dyn` casts.

## Done - operator traits

- The closed set is registered as prelude traits with synthetic,
  pre-resolved signatures: arithmetic by value, `Eq::eq(&self, &Self)`,
  `Ord::cmp` (supertrait `Eq`), `Index<Elem>`/`IndexMut<Elem>` with the
  element as a trait parameter. Prelude trait names cannot be
  redefined (`E1004`); `impl Add for Option<int>` is the orphan rule
  (`E3001`, fixture `tests/generics/orphan.zyl`).
- Sema dispatches binary/unary/index/compound-assignment operators to
  the trait impl (or a declared bound on a type parameter); `!=` is
  `!eq(...)` with no `ne` method. MIR lowers operators to ordinary
  calls through the same slot resolution as method calls. Indexing a
  trait type is a call returning `&Elem`, place = deref of the result.
- Fixed pre-existing deref bugs found along the way: `Rvalue::Deref`
  semantics are now uniform (the place holds the reference) across
  MIR constructors, codegen, interp, and the text format (`*place`).

## Known limits

- Interp references are copies: writing through `IndexMut` to a
  primitive element does not propagate back in the interpreter
  (native is correct). Differential fixtures avoid that pattern.
- Associated-type projection (`T::Item`): **supported** since the
  2026-12-11 sweep (`associated_type_projections_resolve`).

## Tests (operator slice)

- `tests/generics/vec2.zyl`, `operators.zyl`, `stack.zyl`: interp and
  native agree byte-for-byte.
- Sema: orphan `E3001`, separate `ne` `E3004`, no-Deref-autoderef
  `E2019`, Mul/Div/Rem compile.
- Manual: `IndexMut` write, `&mut dyn` mutation — native correct.

## Phase gate (2026-12-10)

- `zyl run tests/generics/stack.zyl` → `330201` ✓
- `zyl run tests/generics/shapes.zyl` → `3.1415912false` ✓ (plan demo
  text is illustrative; actual output is the concatenated form)
- `zyl run tests/generics/vec2.zyl` → `4.56.5-1.5-2` ✓
- `zyl check tests/generics/orphan.zyl` → `E3001` orphan ✓
- `ZYL_MAX_INSTANCES=20 zyl build tests/generics/deep.zyl` → `E3010`
  naming the growing instantiation, no hang ✓
- `./scripts/gate.ps1` green (fmt, clippy -D warnings, runtime,
  workspace tests). One flaky test-step failure observed and not
  reproduced on rerun (no failing test identified; watch).

## Recorded exceptions / known limits (status 2026-12-12)

1. ~~Associated-type *projection* (`T::Item`)~~ — **closed 2026-12-11**:
   projections resolve through trait impls (`Ty::Projection`, `E3020`),
   `associated_type_projections_resolve`.
2. ~~`Box<T>`/`Box<dyn>` storage is not freed on drop~~ — **closed
   2026-12-12**: concrete boxes run the pointee drop then free;
   trait-object vtables carry a `[drop, size, align]` header so dyn
   boxes drop through the concrete `Drop` instance and free.
   `tests/generics/boxdrop.zyl` pins exactly-once drops on both engines.
3. ~~No method autoderef on `Box<Concrete>`~~ — **closed 2026-12-12**:
   `b.m()`, `b.field` and `*b` all autoderef the pointee (sema peeling +
   MIR `Deref` receiver places), same fixture.
4. Interp references are copies: a write through `IndexMut` to a
   primitive element of a by-value receiver does not propagate in the
   interpreter (native is correct). `&mut` parameters of `Vec`/arrays
   do propagate. **Accepted limit**, documented in the ledger.

## Next

Phase 7 (unsafe / FFI) per plan order:
`docs/plans/2026-12-09-phase-07-*.md`.
