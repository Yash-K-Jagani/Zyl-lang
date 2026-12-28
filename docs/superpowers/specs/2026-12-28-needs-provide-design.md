# Static services with `needs` and `provide` (design)

Date: 2026-12-28
Status: approved

## Intent

Zyl programs reach host facilities through global modules (`std::fs`,
`std::env`) or compiler builtins. There is no way for a library function to
declare the authority it uses, and no way for a test to substitute a
deterministic implementation without changing the function or branching on a
global switch.

This slice adds Blood-style capabilities to Zyl: `service` declarations,
`layer` implementations, `bundle` sets, `needs` clauses, lexical `provide`
blocks, root defaults for `main`, and named `test` blocks with a built-in
`assert`. A function that needs a clock says so in its signature; callers
select the concrete provider at the call site or at the root, and tests wire
their own deterministic providers.

The implementation model is **static specialization with direct calls**: each
service call is resolved at compile time to the concrete layer selected by the
lexical wiring, functions are specialized for the wiring they run under, and
layer state is passed as hidden provider parameters. There is no runtime
service table, dictionary, or virtual dispatch.

## Goals

- Add Zyl syntax and semantics for:
  - `service` declarations with operations and an optional stateless default
    layer;
  - `layer` implementations with constructor parameters, state fields,
    operations, and their own `needs`;
  - `bundle` sets usable in `needs` and `provide` listings;
  - `needs { ... }` on functions and layers;
  - lexically scoped `provide { ... } { ... }` expressions;
  - automatic default wiring for a `main` function's declared needs;
  - named `test` blocks with a built-in `assert` checked by `zyl test`.
- Resolve service operations to direct calls of the selected concrete layer
  implementation. A function with `needs` is monomorphized per concrete
  wiring, in addition to its existing type specialization.
- Construct layer state in dependency order and destroy it in strict LIFO
  order on every exit from a `provide` scope: normal fallthrough, `return`,
  `break`, `continue`, and panic/assert-unwind.
- Support multiple services from one layer with one shared state instance,
  wrapper layers that provide a service and need the next inner provider of
  that same service, nested `provide` scopes that shadow or wrap outer
  providers, and deterministic provider resolution.
- Report missing providers, ambiguous/duplicate providers, cyclic provider
  dependencies, malformed layers/services/bundles, and illegal service uses at
  compile time with source spans and actionable fixes.
- Keep `provide` an expression returning the value of its body, and keep all
  existing programs and MIR output for programs without services unchanged.
- Preserve cross-engine parity: interpreter, native, and JIT execute the same
  lowered MIR and produce byte-identical stdout, drop output, exit codes, and
  assertion-failure behavior.

## Non-goals

- No `fails { ... }` error effects, `try`/`catch`, `?` changes, or algebraic
  effect handlers. Zyl's existing `Result`/`Option` and contracts remain
  unchanged.
- No standard-library migration in this slice. `std::fs`, `std::env`, and a
  new clock service are not rewritten as services here; host layers are a
  follow-up once bootstrap parity covers this syntax. This slice ships the
  language mechanism and pure fixtures.
- No service/layer/bundle generics and no async services, async service calls,
  or service use inside `async fn`/async blocks.
- No trait-like service dispatch, `dyn Service`, runtime dictionaries, or
  runtime provider registries. Services are not traits and layers are not
  types visible to user code.
- No first-class service operations or service-requiring functions: no
  function pointers, fn-item values, closures, thread captures, or `spawn`
  callbacks for code that calls services or has `needs`. Direct calls and
  generic functions are supported.
- No service capture or service calls inside closures or nested function
  items. A closure cannot capture a provider; call a top-level `needs` helper
  inside `provide` instead.
- No contracts on service or layer operation declarations, no default method
  bodies in services, and no service/layer method overloading. Contracts on
  ordinary functions with `needs` are allowed and use the same provider
  environment.
- No borrowed layer state: state field types must not contain references, and
  service operation return types must not contain references. Service
  parameters may be references. This keeps provider state from escaping a
  `provide` scope.
- No stateful or parameterized default layers. Defaults are zero-argument,
  stateless layers. Tests do not auto-wire defaults; they write `provide`.
- No test runner additions beyond named blocks and `assert`: no filters,
  tags, seeds, tape parameters, shrinking, replay, or parallel test changes.
- No bootstrap parser/sema support for the new syntax in this slice; fixtures
  stay outside the bootstrap gate corpora as detailed below.
- No performance claim or optimization measurement. The slice must not
  regress existing behavior or MIR dumps.

## Approaches considered

- **Trait/dictionary reuse.** Express a service as a trait and layers as
  types implementing it, reusing existing trait monomorphization or `dyn`
  dispatch. Rejected: trait inference and ambiguity leak into ordinary method
  resolution, trait objects would need runtime dispatch, and wiring order,
  bundles, LIFO layer teardown, wrapper semantics, and root defaults would all
  still need custom machinery on top.
- **Runtime service-context tables.** Pass an ambient table of service
  implementations or opaque state pointers at runtime and resolve operations
  through it. Rejected: it adds indirect calls and runtime plumbing, does not
  match Blood's compile-time wiring model, and makes missing-provider and
  ambiguity errors runtime concerns instead of static ones.
- **Static specialization with direct calls (selected).** Resolve every
  service operation to a concrete layer operation during compilation, pass
  layer state through hidden parameters, and monomorphize functions by
  concrete wiring. This is the largest front-end change but preserves direct
  calls, static diagnostics, deterministic construction/teardown, and exact
  Blood-style semantics. The user selected this approach.

## Constraints

- Zyl syntax uses semicolons, `::` paths, and contextual identifiers for new
  words. `service`, `layer`, `bundle`, `default`, `needs`, `provide`, `test`,
  and `assert` do not become lexer keywords and remain usable as ordinary
  names where their contextual form cannot apply. No new lexer tokens are
  required.
- Existing Zyl 1.0 programs must parse, check, lower, and run as before.
  Programs with no service/layer/bundle/test items must lower to the same MIR
  functions, symbols, locals, and dumps as before.
- Service wiring is lexical. A function body may use a service operation only
  when the service is in the function's declared `needs` or an enclosing
  `provide` supplies it. A call to a function with `needs` must occur where
  the caller's environment supplies every needed service.
- Layer state and hidden provider references are ordinary MIR locals and
  parameters. They integrate with `zyl-borrow` (`E4001`–`E4011`) without
  exempting provider state from ownership, initialization, loan, return, or
  drop checks.
- Provider resolution is deterministic and independent of hash-map order.
  All tie-breaking uses source/declaration order.
- Observable behavior is defined by the MIR lowering and must match in the
  interpreter and native/JIT codegen. No service-specific runtime ABI is
  added beyond the existing panic/unwind/drop machinery and the `assert`
  failure path.
- The runtime and codegen keep their existing ownership/drop/panic cleanup
  semantics; provider teardown must ride those paths rather than inventing a
  second cleanup mechanism.

## Design

### Surface syntax

New contextual item forms:

```zyl
service Clock default SystemClock {
    fn now() -> int;
    fn sleep_ms(ms: int) -> ();
}

layer SystemClock: Clock {
    fn now() -> int { 0 }
    fn sleep_ms(ms: int) -> () { let _ = ms; }
}

layer FixedClock(start: int): Clock {
    let now_ms: int = start;
    fn now() -> int { self.now_ms }
    fn sleep_ms(ms: int) -> () { self.now_ms = self.now_ms + ms; }
}

layer LoggedClock: Clock needs { Clock, Logger } {
    let calls: int = 0;
    fn now() -> int {
        self.calls = self.calls + 1;
        Logger::log("clock");
        Clock::now()
    }
    fn sleep_ms(ms: int) -> () { Clock::sleep_ms(ms) }
}

service Logger {
    fn log(message: &str) -> ();
}

layer MemoryLogger: Logger {
    let writes: int = 0;
    fn log(message: &str) -> () { self.writes = self.writes + 1; let _ = message; }
}

bundle Host = { SystemClock, MemoryLogger };
```

Function and layer `needs` clauses list services or bundles:

```zyl
fn read_pair() -> int needs { Clock, Logger } {
    Logger::log("read");
    Clock::now()
}

layer BoundedClock(limit: int): Clock needs { Clock, Logger } {
    let count: int = 0;
    fn now() -> int {
        self.count = self.count + 1;
        if self.count > limit { 0 } else { Clock::now() }
    }
    fn sleep_ms(ms: int) -> () { Clock::sleep_ms(ms) }
}
```

`provide` is an expression with a layer list and a body block:

```zyl
let value: int = provide { FixedClock(10), MemoryLogger } {
    read_pair()
};
```

`provide` may appear in any runtime expression position. It is rejected in
compile-time-evaluated expression contexts — `const` initializers, fixed-array
lengths, and enum discriminants — with `E9007`. `needs` appears after a
function's return type and before any `requires`/`ensures` clauses or `where`
clause. A layer's `needs` appears after its provided-service list and before
its body.

`service`, `layer`, `bundle`, and `test` declarations are module-scope items:
they may appear at a file's root or inside a `mod` declaration, but not inside
function or block bodies, `impl`/`trait` blocks, or `extern` blocks; a
misplaced declaration is `E9006`. `needs` is allowed only on module-level free
functions and inherent methods. Nested function items, trait methods, `extern`
declarations, and `async` functions reject `needs` (`E9006`).

A bundle is a named set of layer references; members may be layer names or
other bundles and are flattened in source order with cycle detection.
`provide` accepts layer constructors (`Layer` or `Layer(args...)`) or bundle
names (a bundle member that takes arguments is not allowed; layer entries in a
bundle are bare layer names). `needs` accepts service names or bundles; a
bundle expands to the services its member layers provide.

A test block is an item:

```zyl
test "fixed clock reports its start" {
    provide { FixedClock(10) } {
        assert(Clock::now() == 10);
    }
}

test "counter state is fresh per provide" {
    provide { FixedClock(5), MemoryLogger } {
        let a: int = provide { FixedClock(5) } { read_pair() };
        assert(a == 5, "fixed clock read");
    }
}
```

`test` blocks have no parameters or `needs` clause in this slice. They run as
roots with an empty provider environment, so they must use lexical `provide`
to call helpers that need services. Test names are string literals, unique
per module.

`assert` is a compiler builtin callable only lexically inside a test block
(including blocks, control flow, and `provide` expressions inside it, but not
inside a nested closure or nested function item). Forms are
`assert(condition);` and `assert(condition, message);`, where `condition` is
`bool` and `message` is `string` or `&str`. The condition is always evaluated.
The optional message expression is evaluated only when the condition is false,
immediately before panicking; a passing assertion has no message side effects
and drops no message temporary. A false assertion follows the normal panic
path with the assertion's source location and either `assertion failed` or the
evaluated message.

Grammar additions (contextual words shown as identifiers):

```ebnf
Item        += ServiceDecl | LayerDecl | BundleDecl | TestDecl ;
ServiceDecl = [ "pub" ] "service" Ident [ "default" Path ]
              "{" { ServiceOp } "}" ;
ServiceOp   = "fn" Ident "(" Params? ")" "->" Type ";" ;
LayerDecl   = [ "pub" ] "layer" Ident [ "(" Params? ")" ]
              ":" Path { "," Path }
              [ "needs" "{" NeedList? "}" ]
              "{" { LayerField | LayerOp } "}" ;
LayerField  = "let" [ "mut" ] Ident ":" Type "=" Expr ";" ;
LayerOp     = "fn" Ident "(" Params? ")" "->" Type Block ;
BundleDecl  = [ "pub" ] "bundle" Ident "="
              "{" Path { "," Path } ","? "}" ";" ;
TestDecl    = "test" StrLit Block ;
FnDecl      := "fn" Ident Generics? "(" Params? ")" "->" Type
               [ "needs" "{" NeedList? "}" ]
               { Contract } [ WhereClause ] Block ;
NeedList    = Path { "," Path } ","? ;

ProvideExpr = "provide" "{" [ ProvideEntry { "," ProvideEntry } ","? ] "}"
              Block ;
ProvideEntry = Path [ "(" [ Expr { "," Expr } ","? ] ")" ] ;
```

`needs` is allowed on module-level free functions and inherent methods, and
on layers. It is rejected on nested function items, trait declarations, trait
implementation methods, `extern` declarations, and `async` functions. `provide`
is recognized as a prefix expression only when `provide` is followed by `{`;
elsewhere it remains an ordinary identifier. Item recognition uses lookahead
(`service`/`layer` followed by an identifier, `bundle` followed by `=` after
its name, `test` followed by a string literal). `default` is recognized only
between a service name and its body.

### Services, layers, and bundles

- A `service` is an open nominal interface: a unique item with a name, zero
  or more operations, and an optional default layer path. Service operations
  have ordinary parameter/return types, no receiver, no generics, no
  contracts, and no body. A return type or any type nested in a return type
  must not contain a reference type. Parameter types may contain references.
- A `layer` implements one or more services listed after `:`. The list must
  contain distinct services; a layer must implement every operation of every
  listed service exactly once, with matching parameter types (binding names
  and `mut` bindings may differ) and matching return type. Extra operations,
  missing operations, or an operation name shared by two services the layer
  implements are errors. Operation bodies have no source `self` parameter;
  they see a hidden `&mut` reference to the layer state and access fields as
  `self.field`.
- Layer state fields are declared with `let [mut] name: Type = expr;`. Their
  types must be owned/non-reference types. Initializer expressions are
  evaluated in field declaration order; they may use the layer's constructor
  parameters, module items, and the layer's declared `needs` services, but
  not `self` or other state fields. Assignment to `self.field` in an
  operation requires that field be declared `let mut`. Field names are unique.
- A layer has a single state instance per `provide` entry, shared by all
  services it provides. A layer declaration is not a user-visible type and
  its state fields are private; only service operations and the layer's own
  operations can access the state.
- A bundle groups layers and is not itself a service or a layer. Its members
  resolve in the module where the bundle is declared; a public bundle may
  group private layers. A bundle expands to its member layers in `provide`
  and to the union of services those layers provide in `needs`. Nested bundles
  flatten in source order; bundle cycles are errors. Duplicate layers or
  services produced by expansion are handled by the normal `provide`/`needs`
  rules below.
- A default layer named by `service S default L` must resolve in the
  service's module and must be a stateless, zero-argument layer: no
  constructor parameters and no state fields. It may have `needs`, which are
  recursively satisfied from other defaults at the root as described below.
  A default layer may implement multiple services.

### Provider resolution and lexical environments

Every body is checked against a provider environment mapping services to
their currently selected providers. For a function with `needs { S1, S2 }` or
a layer with `needs`, its declared needs start out bound to abstract
caller-supplied providers; a lexical `provide` updates the environment for its
body and restores the outer environment afterward. A test body starts with an
empty environment. A `main` body's authority is exactly its declared needs
(after bundle expansion), each bound to its root default provider chain.
Services incidentally provided by layers selected for root defaults are not
exposed to `main`'s body and cannot be called from it or supplied to callees
unless `main` declares them too or provides them lexically.

Within one `provide` scope, operate on the entered layer entries against the
outer environment:

1. Expand bundles in source order into concrete layer entries. After
   expansion, the same layer declaration may not occur twice in one `provide`
   (even if it implements multiple services); a duplicate is an ambiguous
   provider error.
2. For every service `S` that any entered layer provides or any entered layer
   needs, collect entered layers that provide `S`. A layer that provides `S`
   and also lists `S` in its own `needs` is a **wrapper** for `S`; a layer that
   provides `S` and does not list `S` is a **base** for `S`.
3. At most one entered layer may be a base for `S`. If there are two or more
   bases, report an ambiguous provider error. If there is one base, it becomes
   the innermost provider for `S` in this scope; if there is none, the outer
   environment's provider chain for `S` is reused as the base. If neither
   exists, report a missing provider.
4. Append all entered wrappers for `S` above that base in their layer-list
   order: the earliest-listed wrapper is closest to the base and the
   last-listed wrapper is closest to the body. The base's position in the
   list is irrelevant. Each wrapper's own `S` need resolves to the chain built
   below it, never to itself.
5. A base in an inner `provide` replaces (shadows) the outer chain for `S`.
   A wrapper-only inner `provide` extends the outer chain. Services unaffected
   by the entered layers keep their outer binding.

A layer's needs are resolved against the completed scope, except a service
the layer itself provides (and therefore wraps) resolves to the inner chain
below that layer. Dependencies are therefore a finite directed graph of layer
instances; any cycle among layer instances (including a service dependency
that loops through different services or defaults) is a cyclic provider
error. A wrapper with no base anywhere is a missing-provider error, not an
infinite chain.

A bundle in `needs` requires all services its member layers provide; no
distinction is made between base layers and wrappers when expanding needs.

### Service calls and authority

A service operation is called as a path call `S::op(args...)` (or a
module-qualified path ending in a service item). It type-checks against the
service operation signature and is legal only when `S` is present in the
current provider environment. If `S` is not in the function/layer's declared
`needs` and not supplied by an enclosing `provide`, report an undeclared
service-use error rather than silently using a provider. The fix is to add
the service or an appropriate bundle to `needs`, or to wrap the call in
`provide`.

Calling any function or inherent method that declares `needs { ... }`
requires the caller's current environment to supply every one of those
services. Otherwise report a missing provider at the call site. This applies
to generic and non-generic calls, and to calls from layer constructors and
operations. No service authority is inferred through transitive calls: a
function that needs a service must either declare it or provide it locally.

A function with no `needs` but whose body contains lexical `provide` blocks
needs no wiring from its callers; its provider selections are fixed within
that body or specialize relative to its own caller-supplied needs if it has
any. A function with `needs` is specialized for the concrete provider chains
resolved for its needs in each caller's environment. Service operations,
`needs` functions, and `provide` expressions are runtime constructs and are
rejected in compile-time-evaluated expression contexts (`E9007`).

Service operations are not values: `S::op` must be called directly (or
through generic code that invokes it statically); taking a function value,
storing it in a function pointer, or passing it as a closure is rejected. A
function with `needs` likewise cannot be used as a function value. Closures,
nested function items, `async` bodies, and spawned callbacks have no provider
environment of their own and cannot call services or see an outer
function's providers; they may call a top-level helper only from inside a
`provide` in a non-closure context. Surface code using `needs`/`provide` in
those places is rejected.

### Layer construction, arguments, and teardown

Evaluate a `provide` expression in this order:

1. In the enclosing environment (before the new providers are installed),
   evaluate the constructor argument expressions of the entered layers in
   source order after bundle expansion. Arguments may call services available
   in the outer environment, but cannot name layers being entered by this
   `provide`. Correct arity is checked against each layer's constructor
   parameters.
2. Construct only the layer instances owned by this `provide` (the entered
   layers, not inherited outer layers) in dependency order. Every layer
   instance a layer needs from this same `provide` is constructed first;
   independent layers keep their layer-list order; wrappers are constructed
   after their inner provider. Within one layer, state fields are initialized
   in declaration order using the already-evaluated constructor arguments and
   the layer's provider environment; these initializers may call the layer's
   `needs` operations because dependencies are already constructed.
3. Execute the body block in the updated provider environment. The body's
   value is produced as the result of the `provide` expression.
4. After the body value is ready, destroy the layer states constructed in
   step 2 in exact reverse construction order. Layers inherited from an outer
   scope are not destroyed here. Every layer instance is constructed fresh
   each time the `provide` expression executes; there is no reuse across
   loop iterations or calls.

Teardown happens on all exits from the body: normal fallthrough, `return`,
`break`, and `continue` leaving the `provide` expression, and panic/assert
unwind. If an argument evaluation or a layer initializer panics after earlier
layers were constructed, those completed layer states drop in reverse
construction order during unwinding; partially initialized fields drop by the
normal temporary/struct-init cleanup. A layer with multiple fields drops its
fields by the ordinary struct drop order when that layer's state drops.

Because operations receive a hidden `&mut` state reference, a layer may
mutate fields declared `let mut`. Service operations cannot return references
and state fields cannot contain references, so no borrow of layer state can
escape the `provide` scope or be returned from a helper using the services.

### Static specialization and lowering

- Each layer declaration gets a compiler-synthesized private state struct ADT
  whose fields are the layer's state fields, a synthetic constructor function
  (constructor parameters plus hidden provider references, returning the
  state ADT), and one synthetic method per implemented service operation
  (hidden `&mut self`, service parameters, hidden provider references for the
  layer's own needs, returning the operation result). These synthetic items
  are not nameable in source and are emitted only when a layer exists.
- Every function, inherent method, layer constructor, and layer operation
  with non-empty needs carries hidden provider parameters, one for each
  distinct layer instance in the transitive closure of its resolved needs.
  Hidden parameters are ordered canonically by service declaration order,
  provider chain from innermost base to outermost wrapper, and each layer's
  needs order, with shared layer instances deduplicated. They are placed
  after source parameters (and after the hidden `self` state parameter for a
  layer operation) and are not nameable from source. Hidden parameters have
  ordinary `&mut LayerState` reference types and are reborrowed/passed like
  normal reference parameters. A shared multi-service layer contributes one
  provider reference, not one per service.
- A function instance key extends the existing `(function id, type arguments)`
  key with a canonical wiring key for the concrete provider chains of its
  declared needs (including the transitive needs of those provider layers).
  The wiring key contains layer declaration identities and chain structure,
  including multiplicity for repeated wrapper layers in a chain; it excludes
  runtime constructor argument values and provide source locations. Two call
  sites with the same layer graph therefore share one specialization while
  supplying their own runtime state references. Functions with empty needs
  keep the existing instance key, symbol naming, and MIR shape exactly.
- A service call `S::op(...)` lowers to a direct `Callee::Fn` call of the
  concrete layer operation instance selected by the current wiring, passing
  the selected layer's state reference as the hidden self argument, the
  hidden provider references required by that layer's own needs, and the
  source arguments. No vtable, service table, or indirect service call is
  introduced. Calls between layer operations follow the same resolution, so
  a wrapper's own-service call goes to the next inner provider and a layer
  calling an unrelated needed service goes to that service's current provider.
- A function/layer body with a lexical `provide` lowers to nested MIR scopes:
  evaluate constructor arguments into temporaries, allocate/initialize owned
  layer state locals in dependency order, lower the body with direct provider
  references to those locals or outer hidden parameters, and emit LIFO drops
  on every control-flow exit. Hidden provider parameters for nested scopes are
  ordinary borrowed locals/parameters and are checked by `zyl-borrow` with no
  exceptions. Ordinary local drop and panic-cleanup registration handle
  provider state teardown; the lowering must ensure construction order is the
  registration order so existing reverse cleanup produces LIFO teardown.
- Instance symbols for functions/layers with wiring append a deterministic,
  collision-free wiring suffix; existing symbols for no-service programs are
  untouched. All existing MIR passes (contract checks, range elision, async
  poll transform where applicable) see ordinary MIR functions and locals.
  Service use in async is rejected before lowering, so poll transforms do not
  need service-specific handling.

### Root wiring and defaults

A root `main` with `needs { S1, S2, ... }` is automatically wired from the
defaults declared on those services. Root wiring constructs a canonical layer
list in discovery order, then resolves it with the same provider-resolution
rules as an explicit `provide`:

1. Expand bundles in `main`'s `needs` in source order and deduplicate services
   by first occurrence.
2. Walk those services in order. For each service whose default layer has not
   been selected yet, select its declared default layer and append it to the
   root layer list at first selection. Then recursively walk that layer's own
   `needs` in source order (bundles expanded), selecting and appending unseen
   default layers the same way. Selecting the same default layer declaration
   for multiple services reuses one root layer instance.
3. Resolve the resulting root layer list with the normal base/wrapper rules.
   The list order is the wrapper order for any service wrapped by selected
   defaults, so the last-listed wrapper is closest to `main`'s body. Two
   selected default layers that are both bases for one service are ambiguous
   (`E9003`); cycles among default layers are cyclic-provider errors
   (`E9004`).
4. `main`'s body authority is exactly the services produced by expanding its
   declared `needs`, mapped to their root provider chains. Services
   incidentally provided by selected default layers but not named in `main`'s
   `needs` are used only to construct and satisfy the root provider graph;
   they are not callable from `main`'s body and are not supplied to callees
   from `main`.

Defaults must be stateless and zero-argument, so root construction has no
argument evaluation or teardown state. A `main` with non-empty `needs` is
lowered like any other function with hidden provider parameters, named as its
specialized body instance. Lowering synthesizes a private zero-argument entry
wrapper function that constructs the selected root default layer instances in
dependency order, calls the specialized `main` body with hidden provider
references, drops the constructed states in reverse order on every exit, and
returns `main`'s result. `Program.entry` points to this wrapper. The wrapper is
ordinary MIR consumed identically by interpreter and native/JIT backends; no
engine-specific entry ABI is introduced. A `main` with empty needs synthesizes
no wrapper and keeps its existing entry function and MIR unchanged.

A `main` need whose service has no default is a missing-provider error
(`E9002`) with a help suggesting declaring a default or providing the service
explicitly inside `main` instead of listing it in `needs`. A `main` without
`needs` has no root providers; it may still use lexical `provide` expressions
in its body. A `main` may have both root-wired needs and inner `provide`
expressions that shadow or wrap them. Root defaults are for `main` only: named
test blocks and ordinary functions do not auto-wire defaults.

### Named tests and `assert`

- `test "name" { ... }` declares a named test root. Test names must be unique
  within a module; duplicate names are a duplicate-definition error. Test
  bodies are type-checked like other code with an empty provider environment
  and with the test-lexical `assert` builtin available.
- Test blocks are collected from the target file's root module and from inline
  `mod` declarations in that same file, recursively. Imported modules from
  other files are not collected for the target; they are tested when
  discovered as their own target (for example in directory mode).
- A test's qualified name is its test name for a root-module test, or
  `<module>::...::<test-name>` for a test in inline modules. Human output and
  JSON identify tests by `<file>::<qualified-name>` and the qualified name
  respectively, so same-named tests in different inline modules remain
  distinct.
- `zyl test` behavior:
  - A target file containing one or more `test` blocks runs each test as an
    independent root with a fresh engine/runtime and fresh provider state.
    One failure does not stop the remaining tests in the file. `main` is not
    run for a file that has test blocks.
  - A target file with no `test` blocks retains the existing whole-program
    behavior and output, so current `tests/std` files continue to pass.
  - Directory targets retain sorted file discovery and the existing flags
    (`--engine`, `--workers` for interpreter, `--link-lib`, `--json`).
  - If a file with test blocks fails to compile/check, it is reported once as
    a failed file with diagnostics, as today; individual tests are counted as
    passed/failed test cases once compilation succeeds.
  - Legacy output lines for whole-program files remain byte-identical. Named
    tests identify both file and test name in human output (for example
    `pass <file>::<qualified-name>` and
    `FAIL <file>::<qualified-name> (exit N)`) and carry a separate `"test"`
    field with the qualified name in JSON alongside `"file"` and the existing
    fields. The summary counts individual named tests.
  - Assertion failure is a normal panic (`exit 1`, stderr panic line naming
    the assertion's source location); on native/JIT the generated panic path
    runs cleanup unwinding first, and the interpreter unwinds frame locals the
    same way. A false assertion message is `assertion failed` unless the
    optional message argument is given; the message is evaluated only on the
    failing branch.
- `assert` uses the existing panic path and is not a general prelude function
  outside test bodies. `zyl check` still checks test blocks; production
  `zyl run`/`zyl build` lower the main entry path without requiring test roots
  to run, though test bodies remain semantically checked.

### Diagnostics

Reuse existing name/visibility/duplicate-definition/type/argument diagnostics
where they apply: unknown paths (`E1002`), private explicitly referenced items
(`E1003`), duplicate module items and duplicate test names (`E1005`), wrong
argument count/types (`E2006`/`E2009`), implicit field/type errors, and
ordinary contract/borrow errors. Add a service diagnostic range appended to
the code space:

| Code | Cause |
|---|---|
| `E9001` | Service operation used where the service is not in the enclosing function/layer `needs` and not supplied by an enclosing `provide`. Help: add the service or bundle to `needs`, or wrap the use in `provide`. |
| `E9002` | Missing provider: a `needs` requirement or layer dependency has no provider in scope; a wrapper has no base; a call site cannot supply a callee's needs; or a `main` need has no default. Help: add a layer to the relevant `provide`, satisfy the requirement in the caller, declare a default, or provide locally instead of listing the need. |
| `E9003` | Ambiguous/duplicate provider: more than one base layer for one service in a `provide` or root default set, or the same layer declaration appears twice after bundle expansion in one `provide`. Help: keep one base and use wrappers for decoration. |
| `E9004` | Cyclic provider dependency among layer instances, provider chains, or root defaults. Help: break the cycle with a base layer or remove the cyclic need. |
| `E9005` | Invalid layer implementation: a listed service is duplicated, a required operation is missing, an extra operation is present, operation signatures disagree with the service, or two implemented services expose the same operation name. |
| `E9006` | Invalid service/layer/bundle/test declaration or placement: unsupported shape (generic service/layer/bundle, contracts/generics/self on service ops, contract/reference return in a service op, reference-containing state field, invalid default layer with params/state, invalid bundle member or cycle, misplaced `needs` on unsupported function forms, or a new declaration outside module scope). |
| `E9007` | Unsupported service value/context: service operation or `needs` function used as a function value/closure/fn pointer, service use in a closure/async/spawned context, a service operation/`needs` call/`provide` in a compile-time-evaluated expression context, or `assert` outside a test body. |

Each error points at the smallest responsible source span and produces one
primary diagnostic without cascades. Where possible, secondary spans name the
callee/layer requirement or the other provider causing ambiguity. The service
diagnostic range and new grammar are documented in `docs/DIAGNOSTICS.md` and
`docs/GRAMMAR.md`.

### Backends, borrow checking, and tooling

- Because MIR contains only ordinary functions, synthetic state ADTs, hidden
  reference parameters, locals, direct calls, and existing drop/panic
  operations, the interpreter and LLVM/JIT backend need no service-specific
  runtime or ABI. Codegen emits the synthetic ADTs/functions like any other
  MIR items. `assert` lowers to a conditional branch through the existing
  panic call with the assertion's span/message; the interpreter returns the
  same panic outcome and diagnostic text.
- `zyl-borrow` checks hidden provider state like any other locals/parameters.
  Provider state locals are initialized by constructor calls, borrowed for
  service calls and nested provide scopes, and dropped in reverse construction
  order; no exemption or special-case escape hatch is added. If borrow
  checking exposes a genuine rule gap for synthetic locals, the fix must
  preserve the ordinary ownership semantics and add a focused test, not bypass
  the checker for providers.
- The formatter learns the new item and expression node shapes and preserves
  comments/tokens losslessly. New parser node kinds are appended after existing
  `NodeKind` variants so existing node numbering and dumps stay stable.
- Driver/test-runner integration collects named test roots, selects them for
  `zyl test`, and runs each test in isolation across interpreter, native, and
  JIT. `zyl check` reports service diagnostics and borrow errors in the normal
  pipeline; no new cached-state shortcut bypasses service checking.

### Bootstrap and fixture scope

This slice adds language support in the stage-0 compiler without teaching the
self-hosted bootstrap compiler to parse or check the new syntax:

- All new `.zyl` fixtures (services, layers, bundles, named tests, assert
  cases, runtime/drop fixtures, and compile-fail fixtures) live under a new
  directory such as `tests/services/` and are not placed in `tests/std`,
  `crates/zyl-stdlib/src`, `crates/zyl-sema/tests/corpus`, or
  `bootstrap/mir-corpus`. Stage-0 diagnostic tests may also live as Rust unit
  tests.
- `crates/zyl-stdlib/src` and `bootstrap/src` are not changed. The embedded
  stdlib remains service-free in this slice.
- New `NodeKind` variants are appended at the end of the enum. Because no new
  syntax appears in lexer/parser/sema/MIR corpus files, the bootstrap lexer,
  parser, check-dump, and MIR gates compare unchanged outputs and continue to
  pass without bootstrap source changes. Programs without service items must
  lower to byte-identical MIR dumps so `bootstrap_mir_matches_stage0` stays
  unchanged.
- The bootstrap stage-2 fixpoint continues compiling `bootstrap/src/main.zyl`;
  it uses no new syntax. Teaching bootstrap lexer/parser/sema/MIR about
  services is explicitly deferred to a follow-up slice, as is migrating
  standard-library host facilities.

## Verification

- Parser/formatter tests:
  - Contextual disambiguation: locals/fields named `service`, `layer`,
    `bundle`, `default`, `needs`, `provide`, `test`, and `assert` still work
    where not in their contextual forms; `provide` remains an identifier when
    not followed by `{`.
  - Lossless parse dumps for every new item/expression, malformed-input
    recovery, and formatter round-trip/idempotence preserving tree shape and
    comments.
  - Placement checks: new declaration kinds accepted at module root and in
    inline `mod` blocks and rejected inside function/block/`impl`/`trait`/
    `extern` bodies; nested function items cannot declare `needs`.
- Sema/compile-fail tests for every `E9001`–`E9007` cause, with span, message,
  and help checks, plus existing code reuse (`E1002`/`E1003`/`E1005`/
  `E2006`/`E2009`), duplicate test names, unknown/private paths, bad bundle
  members/cycles, invalid defaults, invalid layer op signatures, and
  `provide`/`needs` placement restrictions including `provide` and service
  calls in const initializers, fixed-array lengths, and enum discriminants.
  Verify no cascade diagnostics. Test that a root default's incidental service
  is rejected in `main` when not declared in `main`'s `needs`, that root
  default bases for the same service are rejected as ambiguous, and that `main`
  declarations in inline modules do not affect root authority.
- Provider-resolution tests covering base+wrapper ordering independent of base
  position, wrapper-only nested provide over an outer base, inner base
  shadowing an outer chain, multi-service shared state, duplicate layer entry
  after bundle expansion, two base ambiguity, missing provider/missing
  default, cyclic layer/dependency/default graphs, and bundle expansion in
  both `needs` and `provide`. Root-default tests cover canonical discovery
  order for wrappers pulled in through `main`'s `needs`, shared multi-service
  default deduplication, recursive defaults for a default layer's own needs,
  missing defaults, ambiguous defaults, and default cycles.
- Cross-engine fixtures in `tests/services/` run on interpreter, native, and
  JIT with byte-identical stdout/drop output and matching exit behavior:
  - stateless layer and function `needs` under explicit `provide`;
  - stateful layer with constructor args and `self.field` mutation; fresh
    state per provide invocation and per loop iteration;
  - wrapper layer calling an inner provider (including inner state) and
    multi-service layer sharing one state instance;
  - dependency-order construction and LIFO teardown observed through drop
    output, including multiple fields/layers and `return`/`break`/`continue`
    exits from a `provide` expression; panic/assert-failure unwind drops
    completed layers LIFO;
  - nested provides and shadowing; bundles (including nested) in needs and
    provide;
  - generic function with `needs` specialized for two different concrete
    wirings in one program; direct recursive `needs` function;
  - root `main` defaults (stateless, zero-arg, recursive default needs,
    shared multi-service default, wrapper order determined by canonical
    discovery) and explicit inner `provide` overriding or wrapping the root
    default; verify a passing `assert` does not evaluate a side-effecting
    message expression while a failing one does;
  - `provide` used as an expression yielding values.
- `zyl test` CLI fixtures: multiple named test blocks per file pass/fail
  independently, duplicate names rejected, tests in inline modules are
  collected and reported with qualified names while imported modules' tests
  are not collected for the target file, `assert` with and without message
  reports source location and fails with exit 1, `assert` optional message is
  lazy, `provide` inside tests works on all engines, `--json` includes file and
  qualified test identity, counts count test cases, failures do not stop later
  tests, and legacy files without test blocks retain the existing output and
  behavior. Check that `assert` outside a test is rejected and that tests do
  not auto-wire defaults.
- MIR/lowering checks: service calls lower to direct `Callee::Fn` targets;
  functions with different wiring produce distinct instances and symbols while
  identical wiring graphs share one; hidden provider parameters/locals pass
  ordinary borrow checking; a `main` with needs lowers through a synthetic
  zero-argument entry wrapper while a `main` without needs adds no wrapper; a
  program with no service items has unchanged MIR dumps/symbols compared with
  the pre-slice compiler.
- Existing gates: workspace builds/tests for touched crates, `tests/std` and
  stdlib suites, CLI tests, formatter tests, `scripts\eval.ps1 --compare`, and
  the bootstrap lexer, parser, diagnostics/check-dump, MIR, LLVM, and stage-2
  fixpoint gates (expected unchanged and passing because gate corpora remain
  service-free).

## Left to the builder

- Exact `NodeKind` names/splits for service/layer/bundle/test/needs/provide
  nodes, provided the tree is lossless and existing variants keep their
  order/numbering.
- Internal Rust decomposition for service/layer definitions, synthetic ADT and
  function creation, provider-resolution helpers shared between sema and MIR,
  canonical wiring-key formatting, and hidden-parameter ordering representation
  within the semantics above.
- Exact deterministic wiring suffix format in symbols, as long as it is
  stable, collision-free, and absent for empty wiring so existing symbols/MIR
  are unchanged.
- Exact lowering of `assert` into existing MIR panic/branch operations and
  the precise shared panic text wrapping for the optional message, matching
  existing `file:line:col: panic: ...` formatting.
- Human/JSON test-output wording details within the stated naming/counting
  rules, and isolation mechanism for running native/JIT test roots (separate
  invocation or selector) as long as each test gets fresh state and failures
  are independent.
- Fixture file names, concrete layer/service examples, and deterministic
  workload/printing details, as long as they cover all listed semantics,
  diagnostics, engines, and teardown paths.
- Documentation placement/examples in `docs/GRAMMAR.md`, `docs/DESIGN.md`, and
  `docs/DIAGNOSTICS.md`.
