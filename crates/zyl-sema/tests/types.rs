use zyl_sema::intern::Interner;
use zyl_sema::ty::Ty;

fn codes(source: &str) -> Vec<String> {
    let (_, diagnostics) = zyl_sema::check_text("t.zyl", source);
    diagnostics.iter().map(|d| d.code.0.to_string()).collect()
}

fn error_codes(source: &str) -> Vec<String> {
    let (_, diagnostics) = zyl_sema::check_text("t.zyl", source);
    diagnostics
        .iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.0.to_string())
        .collect()
}

#[test]
fn int_and_i64_are_the_same_type_by_construction() {
    // There is a single `Ty::Int` variant; `i64` is an alias spelling.
    assert_eq!(Ty::Int.primitive_name(), Some("int"));
    let (min, max) = Ty::Int.int_range().expect("int range");
    assert_eq!((min, max), (i64::MIN as i128, i64::MAX as u128));
    let codes = error_codes("fn f(x: i64) -> int { x }");
    assert!(codes.is_empty(), "{codes:?}");
    let codes = error_codes("fn f(x: f64) -> float { x }");
    assert!(codes.is_empty(), "{codes:?}");
}

#[test]
fn types_with_the_same_name_are_nominal() {
    // Two `Point` definitions in different modules are different types even
    // with identical fields, so this assignment must fail.
    let source = "\
mod a { pub struct Point { x: int } }
mod b { pub struct Point { x: int } }
fn f(p: a::Point) -> b::Point { p }
";
    let codes = error_codes(source);
    assert!(codes.iter().any(|code| code == "E2009"), "{codes:?}");
}

#[test]
fn same_definition_is_the_same_type() {
    let source = "\
struct Point { x: int }
fn f(p: Point) -> Point { p }
";
    assert!(error_codes(source).is_empty());
}

#[test]
fn parenthesised_type_is_a_parse_error() {
    let codes = codes("fn f(x: (int)) -> int { 0 }");
    assert!(codes.iter().any(|code| code == "E0001"), "{codes:?}");
    let (_, diagnostics) = zyl_sema::check_text("t.zyl", "fn f(x: (int)) -> int { 0 }");
    assert!(
        diagnostics
            .iter()
            .any(|d| d.message.contains("arity at least 2")),
        "{diagnostics:?}"
    );
}

#[test]
fn one_tuple_is_not_a_type() {
    let codes = error_codes("fn f(x: (int,)) -> int { 0 }");
    assert!(codes.iter().any(|code| code == "E2009"), "{codes:?}");
}

#[test]
fn unit_and_tuples() {
    assert!(error_codes("fn f(x: ()) -> () {}").is_empty());
    assert!(error_codes("fn f(t: (int, float)) -> float { t.1 }").is_empty());
}

#[test]
fn arrays_need_constant_lengths() {
    assert!(error_codes("fn f(x: [int; 3]) -> () {}").is_empty());
    let codes = error_codes("fn f(x: [int; n]) -> () {}");
    assert!(codes.iter().any(|code| code == "E2014"), "{codes:?}");
}

#[test]
fn slices_are_unsized_outside_references() {
    assert!(error_codes("fn f(x: &[int]) -> () {}").is_empty());
    let codes = error_codes("fn f(x: [int]) -> () {}");
    assert!(codes.iter().any(|code| code == "E2015"), "{codes:?}");
}

#[test]
fn interning_gives_equal_types_equal_ids() {
    let mut interner = Interner::default();
    let a = interner.intern(Ty::Int);
    let b = interner.intern(Ty::Int);
    assert_eq!(a, b);
}
