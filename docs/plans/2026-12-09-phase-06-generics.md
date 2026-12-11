# Phase 6 — Generics

**Goal:** Make code reusable without inheritance, and make dispatch a choice rather than a default.

**Outcome:** Generic functions, structs and enums; trait bounds; default methods; associated types; coherence; `dyn` with object safety; the closed operator-trait set; monomorphization with a hard cap.

**Time:** ~8 weeks.
**Depends on:** Phase 5 gate.
**Spec:** [`../DESIGN.md`](../DESIGN.md) §5, §7, §12, §18.4, R4.

## Why this phase

The standard library is the first consumer. Building collections on non-generic traits forces a second stdlib rewrite, which is the mistake this ordering exists to avoid.

## Deliverables

### Task 1: Generic items

- [x] Type parameters on functions, structs, enums and traits; inline bounds and `where` clauses (enforced at instantiation, `E3013`; non-trait bound `E3014`).
- [x] Type arguments in type position only; inference from arguments; no turbofish.
- [x] A type parameter used by no field or signature is an error (`E3011`).
- [x] Monomorphization at MIR, one instance per argument tuple, deterministic symbol names.
- [x] **Monomorphization cap:** default 100k instances per crate; exceeding it is a diagnostic naming the recursive instantiation, not a compile-time hang (`E3010`, `ZYL_MAX_INSTANCES` override for tests).

### Task 2: Traits

- [x] `trait` with required methods, default methods, associated types. (Declarations/definitions validated — `E3015`–`E3017`; associated-type references (`T::Item`, `Self::Item`, concrete `S::Item`) resolve via `Ty::Projection` with impl lookup at substitution/monomorphization, `E3020` when unresolvable.)
- [x] `impl Trait for Type`; coherence: one impl per (trait, type) (`E3002`); the orphan rule (`E3001`) — a prelude trait needs a local type, a local trait may target a prelude type.
- [x] Supertraits: `trait Ord: Eq` (must be implemented too, `E3008`; supertrait methods reachable from defaults).
- [x] Method resolution is by receiver type; no inheritance, no `super`.
- [x] A missing required method or an extra method is one error each (`E3003`/`E3004`), naming the trait and method.

### Task 3: `dyn`

- [x] Object safety: no generic methods, no associated function returning `Self`, no by-value `self` receiver (implicit `Sized`).
- [x] `dyn Trait` is a fat pointer (data + vtable); dispatch is explicit.
- [x] `Box<dyn Trait>` and `&dyn Trait` are the two forms; no implicit unsizing from `T` to `dyn Trait` without a cast site. (Cast sites: `&x as &dyn Trait`, `value as Box<dyn Trait>`; implicit unsizing is `E2009`. Box storage is not freed on drop yet.)
- [x] A non-object-safe trait used as `dyn` is `E3018` naming the offending method.

### Task 4: Operator traits

- [x] `Add`, `Sub`, `Mul`, `Div`, `Rem`, `Neg`, `Eq`, `Ord`, `Index`, `IndexMut` exactly as the design lists. (`Ord` is `cmp`-based; `Index`/`IndexMut` take the element as a trait parameter.)
- [x] `!=` is derived from `Eq`; implementing `!=` separately is an error (`E3004` — `ne` is not a declared method).
- [x] No `Deref`. A test asserts that a `Deref`-shaped impl does not compile as a coercion (`E2019`, no autoderef).
- [x] Operator lowering is the same code path as a method call; no special semantics.

## Gate

```console
$ zyl run tests/generics/stack.zyl        # generic Vec<T>
$ zyl run tests/generics/shapes.zyl       # dyn Shape
$ zyl run tests/generics/vec2.zyl         # impl Add for Vec2
$ zyl check tests/generics/orphan.zyl
error[E3001]: cannot implement a foreign trait for a foreign type
$ zyl build tests/generics/deep.zyl       # exceeds the cap, reports, does not hang
```

## Demo

```console
$ zyl run tests/generics/shapes.zyl
circle 3.14159
rect 12
```

## Risks

- **Monomorphization blow-up.** The cap and its diagnostic are part of the gate, not a follow-up.
- **Coherence vs. the prelude.** `Option` and `Result` are prelude types; the orphan rule must still let a user impl `Display` for their own `Result<T, MyError>` usage pattern. Decide the rule with a test, not prose.
- **`dyn` safety rules creeping.** Three rules, tested; anything else is post-1.0.
