fn diagnostics(source: &str) -> Vec<zyl_common::Diagnostic> {
    zyl_sema::check_text("t.zyl", source).1
}

fn error_codes(source: &str) -> Vec<String> {
    diagnostics(source)
        .iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.0.to_string())
        .collect()
}

fn assert_codes(source: &str, expected: &[&str]) {
    let codes = error_codes(source);
    assert_eq!(codes, expected, "source:\n{source}");
}

#[test]
fn r1_no_implicit_conversion_between_widths() {
    assert_codes("fn f(a: i32, b: i64) -> i64 { a + b }", &["E2002"]);
}

#[test]
fn r2_no_truthiness() {
    assert_codes("fn f(n: int) -> int { if n { 1 } else { 0 } }", &["E2007"]);
}

#[test]
fn r3_literals_are_range_checked_with_bounds() {
    let source = "fn f() -> int { let x: u8 = 300; 0 }";
    assert_codes(source, &["E2001"]);
    let diagnostics = diagnostics(source);
    assert!(
        diagnostics[0].message.contains("0..=255"),
        "{}",
        diagnostics[0].message
    );
}

#[test]
fn r4_no_overloading_duplicate_definitions() {
    assert_codes("fn f() -> int { 1 }\nfn f() -> int { 2 }", &["E1005"]);
}

#[test]
fn r5_call_arity_is_exact() {
    assert_codes(
        "fn g(a: int) -> int { a }\nfn f() -> int { g(1, 2) }",
        &["E2006"],
    );
}

#[test]
fn r6_shadowing_in_the_same_block_is_an_error() {
    assert_codes("fn f() -> int { let x = 1; let x = 2; x }", &["E1006"]);
    // ...but a nested block may shadow.
    assert!(error_codes("fn f() -> int { let x = 1; { let x = 2; x } }").is_empty());
}

#[test]
fn r7_use_before_initialisation() {
    assert_codes("fn f() -> int { let x = x; x }", &["E1002"]);
}

#[test]
fn mixed_arithmetic_names_both_types_and_the_cast_fix() {
    let source = "fn f(a: int, b: float) -> float {\n    let x = a + b;\n    x\n}";
    let diagnostics = diagnostics(source);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    let diagnostic = &diagnostics[0];
    assert_eq!(diagnostic.code.0, "E2002");
    assert_eq!(diagnostic.message, "cannot apply `+` to `int` and `float`");
    let fix = diagnostic.fix.as_ref().expect("a structured fix");
    assert_eq!(fix.edits.len(), 1);
    assert_eq!(fix.edits[0].replacement, " as float");
    assert!(fix.description.starts_with("insert ` as float` after `a`"));
}

#[test]
fn a_block_ending_in_semicolon_is_e2003_with_the_removal_fix() {
    let source = "fn f() -> int { 1; }";
    let diagnostics = diagnostics(source);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].code.0, "E2003");
    let fix = diagnostics[0].fix.as_ref().expect("removal fix");
    assert_eq!(fix.edits[0].replacement, "");
}

#[test]
fn missing_return_type_is_e2004() {
    assert_codes("fn f() { }", &["E2004"]);
}

#[test]
fn main_must_return_unit_or_result() {
    assert_codes("fn main() -> int { 0 }", &["E2016"]);
    assert!(error_codes("fn main() -> () {}").is_empty());
    assert!(error_codes("fn main() -> Result<(), int> { Ok(()) }").is_empty());
}

#[test]
fn try_requires_result_or_option_and_matching_error_type() {
    let ok = "\
fn g() -> Result<int, bool> { Ok(1) }
fn f() -> Result<int, bool> { let x = g()?; Ok(x) }
";
    assert!(error_codes(ok).is_empty(), "{:?}", diagnostics(ok));

    let bad = "\
fn g() -> Result<int, bool> { Ok(1) }
fn f() -> Result<int, str> { let x = g()?; Ok(x) }
";
    let diagnostics = diagnostics(bad);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].code.0, "E2005");
    assert!(
        diagnostics[0].message.contains("`bool`"),
        "{}",
        diagnostics[0].message
    );
    assert!(
        diagnostics[0].message.contains("`str`"),
        "{}",
        diagnostics[0].message
    );

    assert_codes("fn f() -> int { let x = 1?; x }", &["E2005"]);
}

#[test]
fn assignment_requires_mut() {
    assert_codes("fn f() -> () { let x = 1; x = 2; }", &["E2008"]);
    assert!(error_codes("fn f() -> () { let mut x = 1; x = 2; }").is_empty());
}

#[test]
fn casts_are_explicit_and_validated() {
    assert!(error_codes("fn f(a: int) -> float { a as float }").is_empty());
    assert_codes("fn f(a: int) -> bool { a as bool }", &["E2009"]);
}

#[test]
fn let_annotations_check_non_literal_initializers() {
    // Literals were always range-checked against the annotation; any
    // other initializer used to be accepted and the local retyped.
    assert_codes(
        "fn f() -> int { let b = true; let n: int = b; n }",
        &["E2009"],
    );
    // Constructors whose return parameter is still open resolve it
    // from the annotation (`Vec::new` is `Vec<T>`), so this is clean...
    assert!(error_codes("fn f() -> int { let v: Vec<int> = Vec::new(); v.len() }").is_empty());
    // ... and the element type is really pinned: a conflicting local
    // or argument is rejected instead of the call being retyped.
    assert_codes(
        "fn f() -> int { let v: Vec<int> = Vec::new(); let w: Vec<string> = v; w.len() }",
        &["E2009"],
    );
    assert_codes(
        "fn f() -> int { let mut v: Vec<int> = Vec::new(); v.push(\"x\"); v.len() }",
        &["E2009"],
    );
    // Generic calls take the return type from the annotation as well.
    assert!(
        error_codes("fn id<T>(x: T) -> T { x }\nfn f() -> int { let n: int = id(1); n }")
            .is_empty()
    );
    // An annotation that still mentions the enclosing generic stays
    // open: callee and caller parameter indices are not comparable.
    assert!(error_codes("fn f<T>(x: T) -> int { let v: Vec<T> = Vec::new(); v.len() }").is_empty());
}

#[test]
fn unknown_name_is_one_error_not_one_per_use() {
    let diagnostics = diagnostics("fn f() -> int { missing + missing }");
    let errors: Vec<_> = diagnostics.iter().filter(|d| d.is_error()).collect();
    assert_eq!(errors.len(), 1, "{diagnostics:?}");
    assert_eq!(errors[0].code.0, "E1002");
}

#[test]
fn struct_literals_check_fields() {
    let base = "struct S { x: int, y: int }\n";
    assert!(error_codes(&format!("{base}fn f() -> S {{ S {{ x: 1, y: 2 }} }}")).is_empty());
    assert_codes(&format!("{base}fn f() -> S {{ S {{ x: 1 }} }}"), &["E2012"]);
    assert_codes(
        &format!("{base}fn f() -> S {{ S {{ x: 1, y: 2, z: 3 }} }}"),
        &["E2011"],
    );
}

#[test]
fn methods_resolve_through_inherent_impls() {
    let source = "\
struct Counter { n: int }
impl Counter {
    fn get(self) -> int { self.n }
}
fn f(c: Counter) -> int { c.get() }
";
    assert!(error_codes(source).is_empty(), "{:?}", diagnostics(source));
    let bad = source.replace("c.get()", "c.missing()");
    assert_codes(&bad, &["E2019"]);
}

#[test]
fn closures_have_function_types() {
    let source = "fn f() -> int { let inc = |x: int| x + 1; inc(41) }";
    assert!(error_codes(source).is_empty(), "{:?}", diagnostics(source));
}

#[test]
fn indexing_str_is_rejected() {
    assert_codes("fn f(s: &str) -> u8 { s[0] }", &["E2021"]);
}

#[test]
fn break_with_a_value_needs_loop() {
    assert_codes("fn f() -> int { while true { break 1; } 0 }", &["E2017"]);
    assert!(error_codes("fn f() -> int { loop { break 7; } }").is_empty());
}

#[test]
fn generic_functions_infer_from_arguments() {
    let source = "\
fn id<T>(x: T) -> T { x }
fn use_it() -> int {
    let a: int = id(1);
    let b: float = id(1.5);
    a
}
";
    assert!(error_codes(source).is_empty(), "{:?}", diagnostics(source));
}

#[test]
fn generic_structs_infer_from_literals() {
    let source = "\
struct Pair<T> { a: T, b: T }
fn fst<T>(p: Pair<T>) -> T { p.a }
fn use_it() -> int {
    let p = Pair { a: 1, b: 2 };
    fst(p)
}
";
    assert!(error_codes(source).is_empty(), "{:?}", diagnostics(source));
}

#[test]
fn generic_methods_use_the_adts_parameters() {
    let source = "\
struct Wrap<T> { v: T }
impl<T> Wrap<T> {
    fn get(&self) -> T { self.v }
}
fn use_it() -> int {
    let b = Wrap { v: 3 };
    b.get()
}
";
    assert!(error_codes(source).is_empty(), "{:?}", diagnostics(source));
}

#[test]
fn traits_dispatch_through_impls_and_defaults() {
    let source = "\
trait Area {
    fn area(self) -> float;
    fn is_empty(self) -> bool { self.area() == 0.0 }
}
struct Rect { w: float, h: float }
impl Area for Rect {
    fn area(self) -> float { self.w * self.h }
}
fn use_it() -> bool {
    let r = Rect { w: 2.0, h: 3.0 };
    r.is_empty()
}
";
    assert!(error_codes(source).is_empty(), "{:?}", diagnostics(source));
}

#[test]
fn trait_impl_validation_errors() {
    // Missing required method.
    assert_codes(
        "trait A { fn f(self) -> int; } struct S { } impl A for S { }",
        &["E3003"],
    );
    // Method the trait does not declare.
    assert_codes(
        "trait A { fn f(self) -> int; } struct S { } impl A for S { fn f(self) -> int { 1 } fn g(self) -> int { 2 } }",
        &["E3004"],
    );
    // Conflicting impls for the same type.
    assert_codes(
        "trait A { fn f(self) -> int; } struct S { } impl A for S { fn f(self) -> int { 1 } } impl A for S { fn f(self) -> int { 2 } }",
        &["E3002"],
    );
    // Signature disagreement.
    assert_codes(
        "trait A { fn f(self) -> int; } struct S { } impl A for S { fn f(self) -> bool { true } }",
        &["E3005"],
    );
    // Supertrait not implemented.
    assert_codes(
        "trait E { fn e(self) -> bool; } trait O: E { fn o(self) -> bool; } struct S { } impl O for S { fn o(self) -> bool { true } }",
        &["E3008"],
    );
    // Missing required associated type.
    assert_codes(
        "trait A { type Item; fn f(self) -> int; } struct S { } impl A for S { fn f(self) -> int { 1 } }",
        &["E3015"],
    );
    // Associated type the trait does not declare.
    assert_codes(
        "trait A { fn f(self) -> int; } struct S { } impl A for S { type Item = int; fn f(self) -> int { 1 } }",
        &["E3016"],
    );
    // A defaulted associated type may be omitted.
    assert!(
        error_codes(
            "trait A { type Item = int; fn f(self) -> int; } struct S { } impl A for S { fn f(self) -> int { 1 } }"
        )
        .is_empty(),
        "{:?}",
        diagnostics(
            "trait A { type Item = int; fn f(self) -> int; } struct S { } impl A for S { fn f(self) -> int { 1 } }"
        )
    );
}

#[test]
fn generic_bounds_are_enforced() {
    let prelude = "\
trait Area { fn area(self) -> float; }
struct Rect { w: float, h: float }
impl Area for Rect { fn area(self) -> float { self.w * self.h } }
struct Rock { }
";
    // Satisfied bound (inline and `where` forms).
    let ok = format!(
        "{prelude}fn total<T: Area>(x: T) -> float {{ x.area() }}\nfn use_it() -> float {{ total(Rect {{ w: 1.0, h: 2.0 }}) }}\n"
    );
    assert!(error_codes(&ok).is_empty(), "{:?}", diagnostics(&ok));
    let ok_where = format!(
        "{prelude}fn total<T>(x: T) -> float where T: Area {{ x.area() }}\nfn use_it() -> float {{ total(Rect {{ w: 1.0, h: 2.0 }}) }}\n"
    );
    assert!(
        error_codes(&ok_where).is_empty(),
        "{:?}",
        diagnostics(&ok_where)
    );
    // Violated bound at the call site.
    let bad = format!(
        "{prelude}fn total<T: Area>(x: T) -> float {{ x.area() }}\nfn use_it() -> float {{ total(Rock {{ }}) }}\n"
    );
    assert_codes(&bad, &["E3013"]);
    // Bound on an ADT's parameter, violated by a literal.
    let bad_adt = format!(
        "{prelude}struct Box2<T: Area> {{ v: T }}\nfn use_it() -> float {{ let b = Box2 {{ v: Rock {{ }} }}; 0.0 }}\n"
    );
    assert_codes(&bad_adt, &["E3013"]);
    // A bound naming a non-trait.
    assert_codes("fn f<T: Nope>(x: T) -> int { 0 }", &["E3014"]);
}

#[test]
fn dyn_dispatch_and_object_safety() {
    let prelude = "\
trait Shape { fn area(&self) -> float; }
struct Circle { r: float }
impl Shape for Circle { fn area(&self) -> float { self.r } }
";
    // Explicit cast + dispatch compiles clean.
    let ok = format!(
        "{prelude}fn show(s: &dyn Shape) -> float {{ s.area() }}\nfn use_it() -> float {{ let c = Circle {{ r: 1.0 }}; show(&c as &dyn Shape) }}\n"
    );
    assert!(error_codes(&ok).is_empty(), "{:?}", diagnostics(&ok));
    // Unsizing is never implicit.
    let implicit = format!(
        "{prelude}fn show(s: &dyn Shape) -> float {{ s.area() }}\nfn use_it() -> float {{ let c = Circle {{ r: 1.0 }}; show(&c) }}\n"
    );
    assert_codes(&implicit, &["E2009"]);
    // Bare `dyn` by value is unsized.
    assert_codes(
        "trait T { fn f(&self) -> int; } fn g(x: dyn T) -> int { 0 }",
        &["E2015"],
    );
    // Generic method: not object-safe.
    assert_codes(
        "trait T { fn pick<T>(&self, x: T) -> int; fn f(&self) -> int; } struct S { } impl T for S { fn pick<T>(&self, x: T) -> int { 1 } fn f(&self) -> int { 2 } } fn g(s: &dyn T) -> int { s.f() }",
        &["E3018"],
    );
    // By-value receiver: not object-safe.
    assert_codes(
        "trait T { fn f(self) -> int; } struct S { } impl T for S { fn f(self) -> int { 2 } } fn g(s: &dyn T) -> int { 0 }",
        &["E3018"],
    );
    // `Box<dyn Trait>` is the owning form; casting a value boxes it.
    let boxed = format!(
        "{prelude}fn show(s: Box<dyn Shape>) -> float {{ s.area() }}\nfn use_it() -> float {{ let c = Circle {{ r: 1.0 }}; show(c as Box<dyn Shape>) }}\n"
    );
    assert!(error_codes(&boxed).is_empty(), "{:?}", diagnostics(&boxed));
    // A reference cannot be boxed (it would need to clone the value).
    let bad_box = format!(
        "{prelude}fn show(s: Box<dyn Shape>) -> float {{ s.area() }}\nfn use_it() -> float {{ let c = Circle {{ r: 1.0 }}; show(&c as Box<dyn Shape>) }}\n"
    );
    assert_codes(&bad_box, &["E2009"]);
}

#[test]
fn the_remaining_trait_codes_have_cases() {
    // E3006: a method name provided by more than one implemented trait.
    assert_codes(
        "trait A { fn f(self) -> int; } trait B { fn f(self) -> int; } struct S { } impl A for S { fn f(self) -> int { 1 } } impl B for S { fn f(self) -> int { 2 } } fn g() -> int { let s = S { }; s.f() }",
        &["E3006"],
    );
    // E3007: `impl` followed by something that is not a trait.
    assert_codes("struct S { } impl S for S { }", &["E3007"]);
    // E3009: a supertrait name that does not resolve to a trait.
    assert_codes("struct S { } trait A: S { fn f(self) -> int; }", &["E3009"]);
    // E3012: a trait declares the same method twice.
    assert_codes(
        "trait A { fn f(self) -> int; fn f(self) -> int; }",
        &["E3012"],
    );
    // E3017: an associated type declared twice.
    assert_codes("trait A { type Item; type Item; }", &["E3017"]);
    // E3019: `dyn` followed by a non-trait, or by more than one trait.
    assert_codes("struct S { } fn f(x: dyn S) -> int { 0 }", &["E3019"]);
    assert_codes(
        "trait A { fn a(&self) -> int; } trait B { fn b(&self) -> int; } fn f(x: &dyn A + B) -> int { 0 }",
        &["E3019"],
    );
}

#[test]
fn associated_type_projections_resolve() {
    // Concrete base: `Self::Item` in the impl and in callers.
    let concrete = "\
trait Container { type Item; fn get(&self) -> Self::Item; }
struct Box1 { }
impl Container for Box1 { type Item = int; fn get(&self) -> Self::Item { 42 } }
fn use_it() -> int { let b = Box1 { }; b.get() }
";
    assert!(
        error_codes(concrete).is_empty(),
        "{:?}",
        diagnostics(concrete)
    );
    // Generic base: `T::Item` under a trait bound, monomorphized away.
    let generic = "\
trait Container { type Item; fn get(&self) -> Self::Item; }
struct V { }
impl Container for V { type Item = int; fn get(&self) -> Self::Item { 7 } }
fn first<T: Container>(c: T) -> T::Item { c.get() }
fn use_it() -> int { first(V { }) }
";
    assert!(
        error_codes(generic).is_empty(),
        "{:?}",
        diagnostics(generic)
    );
    // Unbounded parameter: E3020.
    assert_codes(
        "trait Container { type Item; }\nfn f<T>(x: T) -> T::Item { loop {} }",
        &["E3020"],
    );
    // Concrete base with no implementation: E3020.
    assert_codes(
        "trait Container { type Item; }\nstruct S { }\nfn f() -> S::Item { loop {} }",
        &["E3020"],
    );
}

#[test]
fn operator_traits() {
    // Orphan rule with prelude traits: a prelude type cannot take one.
    assert_codes(
        "impl Add for Option<int> { fn add(self, other: Option<int>) -> Option<int> { self } }",
        &["E3001"],
    );
    // `!=` is derived from `Eq`: a separate `ne` is not a trait method.
    assert_codes(
        "struct S { } impl Eq for S { fn eq(&self, other: &S) -> bool { true } fn ne(&self, other: &S) -> bool { false } }",
        &["E3004"],
    );
    // Ordinary operator use compiles.
    let ok = "\
struct V { x: int }
impl Add for V { fn add(self, other: V) -> V { V { x: self.x + other.x } } }
fn use_it() -> int { let a = V { x: 1 }; let b = V { x: 2 }; (a + b).x }
";
    assert!(error_codes(ok).is_empty(), "{:?}", diagnostics(ok));
    // Mul/Div/Rem take the same path as Add/Sub.
    let more = "\
struct V { x: int }
impl Mul for V { fn mul(self, other: V) -> V { V { x: self.x * other.x } } }
impl Div for V { fn div(self, other: V) -> V { V { x: self.x / other.x } } }
impl Rem for V { fn rem(self, other: V) -> V { V { x: self.x % other.x } } }
fn use_it() -> int { let a = V { x: 6 }; let b = V { x: 2 }; ((a * b) / b).x + ((a % b).x) }
";
    assert!(error_codes(more).is_empty(), "{:?}", diagnostics(more));
    // No `Deref` coercion: a Deref-shaped impl does not make the inner
    // type's methods callable on the outer value.
    assert_codes(
        "struct Inner { } impl Inner { fn m(&self) -> int { 1 } } struct Outer { inner: Inner } trait Deref { fn deref(&self) -> &Inner; } impl Deref for Outer { fn deref(&self) -> &Inner { &self.inner } } fn use_it(o: Outer) -> int { o.m() }",
        &["E2019"],
    );
}

#[test]
fn unused_type_parameters_are_e3011() {
    assert_codes("fn f<T>() -> int { 0 }", &["E3011"]);
    assert_codes("struct S<T> { x: int }", &["E3011"]);
    assert_codes("type Alias<T> = int;", &["E3011"]);
    // Used in a field or the signature: fine.
    assert!(error_codes("struct S<T> { x: T }").is_empty());
    assert!(error_codes("fn id<T>(x: T) -> T { x }").is_empty());
    assert!(error_codes("type Alias<T> = [T; 2];").is_empty());
}

#[test]
fn result_and_option_match_with_payloads() {
    let source = "\
fn f(x: Option<int>) -> int {
    match x {
        Option::Some(v) => v,
        Option::None => 0,
    }
}
";
    assert!(error_codes(source).is_empty(), "{:?}", diagnostics(source));
}

#[test]
fn unsafe_and_raw_pointers() {
    // Creating a raw pointer from a reference is `unsafe`-only.
    assert_codes(
        "fn f() -> () { let x = 1; let p = &x as *const int; }",
        &["E5002"],
    );
    // Forging a reference from a raw pointer is `unsafe`-only.
    assert_codes(
        "unsafe fn g(p: *const int) -> &int requires p != 0 { p as &int }\nfn f() -> int { 0 }",
        &[],
    );
    assert_codes("fn f(p: *const int) -> &int { p as &int }", &["E5002"]);
    // Raw dereference is `unsafe`-only.
    assert_codes("fn f(p: *const int) -> int { *p }", &["E5001"]);
    // Inside `unsafe`, and in an `unsafe fn` body, it is allowed.
    assert!(error_codes("fn f(p: *const int) -> int { unsafe { *p } }").is_empty());
    assert!(error_codes("unsafe fn g(p: *const int) -> int requires p != 0 { *p }").is_empty());
    // An `unsafe fn` must carry a `requires` contract.
    assert_codes("unsafe fn g() -> int { 0 }", &["E5004"]);
    // Calling an `unsafe fn` outside `unsafe` is rejected.
    assert_codes(
        "unsafe fn g() -> int requires true { 0 }\nfn f() -> int { g() }",
        &["E5003"],
    );
    assert!(
        error_codes("unsafe fn g() -> int requires true { 0 }\nfn f() -> int { unsafe { g() } }")
            .is_empty()
    );
    // Pointer<->integer casts are `unsafe`-only.
    assert_codes("fn f(p: *const int) -> int { p as int }", &["E5002"]);
    assert_codes("fn f(n: int) -> *const int { n as *const int }", &["E5002"]);
    // But a raw pointer may be compared against the zero literal (the
    // null check) and against another raw pointer of the same type.
    assert!(error_codes("fn f(p: *const int) -> bool { p != 0 }").is_empty());
    assert!(error_codes("fn f(p: *const int) -> bool { 0 == p }").is_empty());
    assert!(error_codes("fn f(p: *const int, q: *const int) -> bool { p == q }").is_empty());
    assert_codes("fn f(p: *const int, n: int) -> bool { p == n }", &["E2002"]);
    assert!(
        error_codes("unsafe fn g(p: *const int) -> int requires p != 0 { p as int }").is_empty()
    );
}

#[test]
fn associated_functions_resolve() {
    // `Type::new()` resolves inherent associated functions (no receiver).
    assert!(
        error_codes(
            "struct Counter { n: int } impl Counter { fn new() -> Counter { Counter { n: 0 } } } fn f() -> int { Counter::new().n }"
        )
        .is_empty()
    );
    // Methods are not associated functions.
    assert_codes(
        "struct Counter { n: int } impl Counter { fn get(&self) -> int { self.n } } fn f() -> int { Counter::get() }",
        &["E1002"],
    );
}

#[test]
fn arena_allocations() {
    // A Drop type (owns heap data) cannot be arena-allocated.
    assert_codes(
        "fn f() -> () { arena a { let s = new_in(&a, \"text\"); } }",
        &["E4009"],
    );
    assert_codes(
        "fn f(v: Vec<int>) -> () { arena a { let s = new_in(&a, v); } }",
        &["E4009"],
    );
    // The arena name must be bound by an enclosing `arena` block.
    assert_codes("fn f() -> () { let x = new_in(&nope, 42); }", &["E4010"]);
    // `ArenaVec::new_in` needs a named enclosing arena too, and its
    // element type comes from the annotation.
    assert_codes(
        "fn f() -> () { let v: ArenaVec<int> = ArenaVec::new_in(&nope); }",
        &["E4010"],
    );
    assert!(
        error_codes(
            "fn f() -> () { arena a { let mut v: ArenaVec<int> = ArenaVec::new_in(&a); v.push(1); } }"
        )
        .is_empty(),
        "{:?}",
        diagnostics(
            "fn f() -> () { arena a { let mut v: ArenaVec<int> = ArenaVec::new_in(&a); v.push(1); } }"
        )
    );
    // Plain data allocates fine, and `to_owned()` copies out.
    assert!(
        error_codes("fn f() -> int { arena a { let x = new_in(&a, 42); x.to_owned() } }")
            .is_empty()
    );
    // `to_owned` on a non-reference is a type error.
    assert_codes("fn f(x: int) -> int { x.to_owned() }", &["E2009"]);
}

#[test]
fn interpolated_strings_are_typed_and_restricted() {
    // Primitive and string parts interpolate; the result is `string`.
    assert!(
        error_codes("fn f(x: int, s: &str) -> string { \"x=${x} s=${s} b=${true}\" }").is_empty(),
        "{:?}",
        diagnostics("fn f(x: int, s: &str) -> string { \"x=${x} s=${s} b=${true}\" }")
    );
    // A struct value has no `to_string()`: E2009, never a silent "".
    assert_codes(
        "struct P { x: int } fn f(p: P) -> string { \"p=${p}\" }",
        &["E2009"],
    );
}

#[test]
fn prove_discharge() {
    // Ensures discharged from requires by tail substitution.
    assert!(
        error_codes("@level(prove)\nfn f(x: int) -> int requires x >= 0 ensures result >= 0 { x }")
            .is_empty()
    );
    // Not entailed and not refuted: outside the fragment's reach, so
    // the clause stays runtime-checked (E6005 warning, not E6004).
    let undecided = "@level(prove)\nfn f(x: int) -> int ensures result >= 0 { x }";
    assert!(
        error_codes(undecided).is_empty(),
        "{:?}",
        diagnostics(undecided)
    );
    assert!(
        diagnostics(undecided)
            .iter()
            .any(|d| d.code.0 == "E6005" && !d.is_error()),
        "{:?}",
        diagnostics(undecided)
    );
    // Refuted by the hypotheses: E6004 names the clause.
    assert_codes(
        "@level(prove)\nfn f(x: int) -> int requires x < 0 ensures result >= 0 { x }",
        &["E6004"],
    );
    // Call-site obligations discharge from constants and hypotheses.
    assert!(
        error_codes(
            "fn f(x: int) -> int requires x > 0 { x }\n@level(prove)\nfn g() -> int { f(1) }"
        )
        .is_empty()
    );
    assert_codes(
        "fn f(x: int) -> int requires x > 0 { x }\n@level(prove)\nfn g() -> int { f(0) }",
        &["E6004"],
    );
    assert!(
        error_codes(
            "fn f(x: int) -> int requires x > 0 { x }\n@level(prove)\nfn g(y: int) -> int requires y > 0 { f(y) }"
        )
        .is_empty()
    );
    // Branch-sensitive ensures: each arm proves under its condition.
    assert!(
        error_codes(
            "@level(prove)\nfn f(x: int) -> int requires x >= 0 ensures result >= 0 { if x > 0 { x } else { 0 } }"
        )
        .is_empty(),
        "{:?}",
        diagnostics("@level(prove)\nfn f(x: int) -> int requires x >= 0 ensures result >= 0 { if x > 0 { x } else { 0 } }")
    );
    // A branch that violates the ensures refutes the clause.
    assert_codes(
        "@level(prove)\nfn f(x: int) -> int requires x >= 0 ensures result >= 0 { if x > 0 { x } else { 0 - 1 } }",
        &["E6004"],
    );
    // Float comparisons over exactly-representable (dyadic) literals
    // discharge; merely-decimal literals (0.1 is not the f64 it names)
    // stay runtime-checked rather than risk an unsound proof.
    assert!(
        error_codes(
            "@level(prove)\nfn f(x: float) -> float requires x >= 0.5 ensures result >= 0.5 { x }"
        )
        .is_empty(),
        "{:?}",
        diagnostics(
            "@level(prove)\nfn f(x: float) -> float requires x >= 0.5 ensures result >= 0.5 { x }"
        )
    );
    let fuzzy =
        "@level(prove)\nfn f(x: float) -> float requires x >= 0.1 ensures result >= 0.1 { x }";
    assert!(error_codes(fuzzy).is_empty(), "{:?}", diagnostics(fuzzy));
    assert!(
        diagnostics(fuzzy)
            .iter()
            .any(|d| d.code.0 == "E6005" && !d.is_error()),
        "{:?}",
        diagnostics(fuzzy)
    );
    // Generic callees discharge at call sites like monomorphic ones.
    assert!(
        error_codes(
            "fn pick<T>(x: int, _t: T) -> int requires x >= 0 { x }\n@level(prove)\nfn g(y: int) -> int requires y >= 0 { pick(y, 0) }"
        )
        .is_empty(),
        "{:?}",
        diagnostics("fn pick<T>(x: int, _t: T) -> int requires x >= 0 { x }\n@level(prove)\nfn g(y: int) -> int requires y >= 0 { pick(y, 0) }")
    );
    // Match tails discharge per arm: the equality (or its negation for
    // the catch-all) is added to the hypotheses.
    assert!(
        error_codes(
            "@level(prove)\nfn f(x: int) -> int requires x >= 0 ensures result >= 0 { match x { 0 => 0, _ => x } }"
        )
        .is_empty(),
        "{:?}",
        diagnostics("@level(prove)\nfn f(x: int) -> int requires x >= 0 ensures result >= 0 { match x { 0 => 0, _ => x } }")
    );
    assert_codes(
        "@level(prove)\nfn f(x: int) -> int requires x >= 0 ensures result >= 0 { match x { 0 => 0 - 1, _ => x } }",
        &["E6004"],
    );
    // Guards contribute hypotheses to their arm.
    assert!(
        error_codes(
            "@level(prove)\nfn f(x: int) -> int ensures result >= 0 { match x { n if n > 0 => n, _ => 0 } }"
        )
        .is_empty(),
        "{:?}",
        diagnostics("@level(prove)\nfn f(x: int) -> int ensures result >= 0 { match x { n if n > 0 => n, _ => 0 } }")
    );
    // Float arithmetic over dyadic constants discharges for
    // non-strict goals (affine forms); strict goals over arithmetic
    // stay runtime-checked because rounding can flip them.
    assert!(
        error_codes(
            "@level(prove)\nfn f(x: float) -> float requires x >= 0.5 ensures result >= 1.0 { x * 2.0 }"
        )
        .is_empty(),
        "{:?}",
        diagnostics("@level(prove)\nfn f(x: float) -> float requires x >= 0.5 ensures result >= 1.0 { x * 2.0 }")
    );
    assert!(
        error_codes(
            "@level(prove)\nfn f(x: float) -> float requires x >= 0.0 ensures result + 0.5 >= 0.5 { x }"
        )
        .is_empty(),
        "{:?}",
        diagnostics("@level(prove)\nfn f(x: float) -> float requires x >= 0.0 ensures result + 0.5 >= 0.5 { x }")
    );
    let strict =
        "@level(prove)\nfn f(x: float) -> float requires x > 0.5 ensures result > 1.0 { x * 2.0 }";
    assert!(error_codes(strict).is_empty(), "{:?}", diagnostics(strict));
    assert!(
        diagnostics(strict)
            .iter()
            .any(|d| d.code.0 == "E6005" && !d.is_error()),
        "{:?}",
        diagnostics(strict)
    );
}

#[test]
fn loop_invariants_hypothesize_call_site_proofs() {
    let g = "fn g(x: int, n: int) -> int requires x <= n { x }\n";
    let names_g_requires = |source: &str| {
        diagnostics(source)
            .iter()
            .any(|d| d.message.contains("`requires x <= n` of `g`"))
    };
    // After the invariant (checked this iteration), `i` is a valid
    // hypothesis: the call's requires discharges. The invariant
    // itself stays runtime-checked (locals are not in `requires`),
    // so exactly its own E6005 remains — not `g`'s.
    let ok = format!(
        "{g}@level(prove)\nfn f(n: int) -> int requires n >= 0 {{\n    let mut i = 0;\n    while i < n {{\n        invariant i <= n;\n        i = g(i, n) + 1;\n    }}\n    i\n}}"
    );
    assert!(error_codes(&ok).is_empty(), "{:?}", diagnostics(&ok));
    assert!(!names_g_requires(&ok), "{:?}", diagnostics(&ok));
    assert!(
        diagnostics(&ok)
            .iter()
            .any(|d| d.code.0 == "E6005" && d.message.contains("invariant")),
        "invariant itself remains runtime-checked: {:?}",
        diagnostics(&ok)
    );
    // Before the invariant statement, the fact is not established
    // this iteration: the call must not discharge from it.
    let early = format!(
        "{g}@level(prove)\nfn f(n: int) -> int requires n >= 0 {{\n    let mut i = 0;\n    while i < n {{\n        i = g(i, n) + 1;\n        invariant i <= n;\n    }}\n    i\n}}"
    );
    assert!(names_g_requires(&early), "{:?}", diagnostics(&early));
    // An assignment to `i` between invariant and call invalidates it.
    let mutated = format!(
        "{g}@level(prove)\nfn f(n: int) -> int requires n >= 0 {{\n    let mut i = 0;\n    while i < n {{\n        invariant i <= n;\n        i = i + 1;\n        i = g(i, n);\n    }}\n    i\n}}"
    );
    assert!(names_g_requires(&mutated), "{:?}", diagnostics(&mutated));
    // Outside the loop body, the invariant hypothesis does not leak.
    let leaked = format!(
        "{g}@level(prove)\nfn f(n: int) -> int requires n >= 0 {{\n    let mut i = 0;\n    while i < n {{\n        invariant i <= n;\n        i = i + 1;\n    }}\n    g(i, n)\n}}"
    );
    assert!(names_g_requires(&leaked), "{:?}", diagnostics(&leaked));
    // A match-arm pattern binding shadows the outer `i`: the
    // `requires i <= 10` hypothesis is about the parameter, not the
    // arm's `i` (bound to the scrutinee 20), so the call inside the
    // arm must not discharge from it.
    let shadowed = "fn g(x: int) -> int requires x <= 10 { x }\n@level(prove)\nfn f(i: int) -> int requires i <= 10 { match 20 { i => g(i) } }";
    assert!(
        diagnostics(shadowed)
            .iter()
            .any(|d| d.code.0 == "E6005" && d.message.contains("`requires x <= 10` of `g`")),
        "shadowed arm must not discharge: {:?}",
        diagnostics(shadowed)
    );
    assert!(
        !error_codes(shadowed).iter().any(|c| c == "E6004"),
        "shadowed arm is undecided, not refuted: {:?}",
        diagnostics(shadowed)
    );
}

#[test]
fn pure_functions_are_checked() {
    let has_e6006 = |source: &str| {
        diagnostics(source)
            .iter()
            .any(|d| d.code.0 == "E6006" && d.is_error())
    };
    // Pure-acceptable bodies: comparisons, calls to @pure fns, division
    // by a nonzero constant, wrapping arithmetic inside `unchecked`.
    assert!(
        error_codes("@pure\nfn clamp(x: int) -> int { if x < 0 { 0 } else { x } }").is_empty(),
        "{:?}",
        diagnostics("@pure\nfn clamp(x: int) -> int { if x < 0 { 0 } else { x } }")
    );
    assert!(
        error_codes("@pure\nfn g(x: int) -> int { x }\n@pure\nfn f(x: int) -> int { g(x) }")
            .is_empty()
    );
    assert!(error_codes("@pure\nfn f(x: int) -> int { x / 2 }").is_empty());
    assert!(error_codes("@pure\nfn f(x: int) -> int { unchecked { x + 1 } }").is_empty());

    // Faults: checked arithmetic, division by a parameter, indexing.
    assert!(has_e6006("@pure\nfn f(x: int) -> int { x + 1 }"));
    assert!(has_e6006("@pure\nfn f(x: int, y: int) -> int { x / y }"));
    assert!(has_e6006("@pure\nfn f(v: Vec<int>) -> int { v[0] }"));
    // Printing, allocation, mutation, unbounded loops, non-pure calls.
    assert!(has_e6006("@pure\nfn f() -> () { print(1); }"));
    assert!(has_e6006(
        "@pure\nfn f() -> int { let mut v = Vec::new(); v.push(1); v.len() }"
    ));
    assert!(has_e6006("@pure\nfn f(p: &mut int) -> int { *p = 1; *p }"));
    assert!(has_e6006(
        "@pure\nfn f(x: int) -> int { let mut i = 0; while i < x { i = i + 1; } i }"
    ));
    assert!(has_e6006(
        "fn g(x: int) -> int { x }\n@pure\nfn f(x: int) -> int { g(x) }"
    ));
}

#[test]
fn refinements_are_checked() {
    let decl = "type Percent = int where 0..=100;\n";
    assert!(error_codes(&format!("{decl}fn f() -> int {{ Percent(42).value }}")).is_empty());
    // Out-of-range literal: E6003 at check time, any level.
    assert_codes(
        &format!("{decl}fn f() -> int {{ Percent(101).value }}"),
        &["E6003"],
    );
    // Computed values are not literals: the runtime check catches them.
    assert!(error_codes(&format!("{decl}fn f() -> int {{ Percent(0 - 1).value }}")).is_empty());
    // Struct-literal bypass is refused.
    assert_codes(
        &format!("{decl}fn f() -> int {{ Percent {{ value: 3 }}.value }}"),
        &["E2009"],
    );
    // No arithmetic on the newtype itself: unwrap with `.value` first.
    assert!(
        error_codes(&format!("{decl}fn f(p: Percent) -> int {{ p + 1 }}"))
            .iter()
            .all(|d| d == "E2009")
            && !error_codes(&format!("{decl}fn f(p: Percent) -> int {{ p + 1 }}")).is_empty()
    );
    // Malformed refinements.
    assert_codes("type P = string where 0..=100;", &["E6003"]);
    assert_codes("type P = int where 100..=0;", &["E6003"]);
    // prove discharges a constructor from caller hypotheses.
    assert!(
        error_codes(&format!(
            "{decl}@level(prove)\nfn f(x: int) -> Percent requires x >= 0 && x <= 100 {{ Percent(x) }}"
        ))
        .is_empty()
    );
    // No hypotheses: the bound is undecided (runtime-checked warning),
    // while a refuting hypothesis is E6004.
    let undecided = format!("{decl}@level(prove)\nfn f(x: int) -> Percent {{ Percent(x) }}");
    assert!(
        error_codes(&undecided).is_empty()
            && diagnostics(&undecided).iter().any(|d| d.code.0 == "E6005"),
        "{:?}",
        diagnostics(&undecided)
    );
    assert_codes(
        &format!("{decl}@level(prove)\nfn f(x: int) -> Percent requires x < 0 {{ Percent(x) }}"),
        &["E6004"],
    );
}

#[test]
fn sort_requires_ord() {
    // `sort` requires `T: Ord`: primitives satisfy it by builtin,
    // user types need the impl.
    assert!(error_codes("fn f(v: Vec<int>) -> () { v.sort(); }").is_empty());
    assert_codes(
        "struct S { x: int } fn f(v: Vec<S>) -> () { v.sort(); }",
        &["E3013"],
    );
    assert!(
        error_codes(
            "struct S { x: int } impl Ord for S { fn cmp(&self, other: &S) -> int { self.x - other.x } } fn f(v: Vec<S>) -> () { v.sort(); }"
        )
        .is_empty()
    );
}

#[test]
fn mem_layout_intrinsics() {
    assert!(error_codes("fn f() -> int { std::mem::size_of::<int>() }").is_empty());
    assert!(error_codes("fn f() -> int { std::mem::align_of::<string>() }").is_empty());
    // Unsized types have no layout.
    assert_codes("fn f() -> int { std::mem::size_of::<str>() }", &["E2009"]);
    // The type argument is required and unique.
    assert_codes("fn f() -> int { std::mem::size_of() }", &["E2006"]);
    assert_codes(
        "fn f() -> int { std::mem::size_of::<int, int>() }",
        &["E2006"],
    );
}

#[test]
fn main_error_trait() {
    // Builtin error types need no impl.
    assert!(error_codes("fn main() -> Result<(), int> { Err(7) }").is_empty());
    assert!(error_codes("fn main() -> Result<(), string> { Err(\"x\") }").is_empty());
    // A user error type must implement `Error`.
    assert_codes(
        "enum E { A } fn main() -> Result<(), E> { Err(E::A) }",
        &["E2016"],
    );
    assert!(
        error_codes(
            "enum E { A } impl Error for E { fn message(self) -> string { \"a\" } } fn main() -> Result<(), E> { Err(E::A) }"
        )
        .is_empty()
    );
    // `message()` dispatches through the trait.
    assert!(
        error_codes(
            "enum E { A } impl Error for E { fn message(self) -> string { \"a\" } } fn f(e: E) -> string { e.message() }"
        )
        .is_empty()
    );
}

#[test]
fn contracts_are_checked() {
    // Clauses must be `bool` propositions.
    assert_codes("fn f(x: int) -> int requires x { x }", &["E6001"]);
    assert_codes("fn f(x: int) -> int ensures result { 0 }", &["E6001"]);
    // `result` is bound only in `ensures`.
    assert!(error_codes("fn f() -> int ensures result >= 0 { 0 }").is_empty());
    assert_codes("fn f() -> int requires result >= 0 { 0 }", &["E1002"]);
    // Unknown contract levels are rejected; known ones parse.
    assert_codes(
        "@level(bogus)\nfn f() -> int requires true { 0 }",
        &["E6002"],
    );
    assert!(error_codes("@level(prove)\nfn f() -> int requires true { 0 }").is_empty());
    assert!(error_codes("@level(strict)\nfn f() -> int requires true { 0 }").is_empty());
}

#[test]
fn extern_declarations_and_calls() {
    // A foreign call is unsafe-only.
    assert_codes(
        "extern \"C\" { fn abs(x: i32) -> i32; }\nfn f() -> i32 { abs(1) }",
        &["E5005"],
    );
    assert!(
        error_codes("extern \"C\" { fn abs(x: i32) -> i32; }\nfn f() -> i32 { unsafe { abs(1) } }")
            .is_empty()
    );
    // Every pointer parameter carries an ownership annotation.
    assert_codes("extern \"C\" { fn rd(p: *const u8) -> int; }", &["E5007"]);
    assert_codes("extern \"C\" { fn rd(n: owned int) -> int; }", &["E5009"]);
    // Fat pointers (`&str`, `&[T]`, `&dyn`) have no C representation.
    assert_codes(
        "extern \"C\" { fn puts(s: borrowed &str) -> i32; }",
        &["E5008"],
    );
    // Declarations only: an `extern` item cannot carry a Zyl body yet.
    assert_codes("extern \"C\" fn bad() -> () { }", &["E5010"]);
}

#[test]
fn raw_pointer_arithmetic_needs_unsafe() {
    assert_codes("fn f(p: *mut int) -> *mut int { p + 1 }", &["E5001"]);
    assert_codes("fn f(p: *mut int) -> int { p[0] }", &["E5001"]);
    assert_codes("fn f(p: *mut int) -> int { p - p }", &["E5001"]);
    assert!(
        error_codes("fn f(p: *mut int) -> *mut int { unsafe { p + 1 } }").is_empty(),
        "{:?}",
        diagnostics("fn f(p: *mut int) -> *mut int { unsafe { p + 1 } }")
    );
    assert!(
        error_codes("fn f(p: *mut int) -> int { unsafe { p[0] } }").is_empty(),
        "{:?}",
        diagnostics("fn f(p: *mut int) -> int { unsafe { p[0] } }")
    );
    assert!(
        error_codes("fn f(p: *mut int, q: *mut int) -> int { unsafe { p - q } }").is_empty(),
        "{:?}",
        diagnostics("fn f(p: *mut int, q: *mut int) -> int { unsafe { p - q } }")
    );
}
