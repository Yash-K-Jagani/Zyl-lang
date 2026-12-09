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
struct Box<T> { v: T }
impl<T> Box<T> {
    fn get(&self) -> T { self.v }
}
fn use_it() -> int {
    let b = Box { v: 3 };
    b.get()
}
";
    assert!(error_codes(source).is_empty(), "{:?}", diagnostics(source));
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
