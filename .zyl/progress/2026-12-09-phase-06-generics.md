# Phase 6 progress

**Started:** 2026-12-09
**Status:** in progress — generics + monomorphization slice complete locally, gate green; traits next.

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

## Next

Traits: declarations, impls, default methods, bounds, coherence; then
`dyn` + object safety; then the operator-trait set.
