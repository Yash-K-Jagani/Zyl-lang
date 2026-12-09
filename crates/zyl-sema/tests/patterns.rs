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

#[test]
fn missing_variant_is_named() {
    let source = "\
enum E { A, B, C }
fn f(e: E) -> int {
    match e {
        E::A => 1,
        E::B => 2,
    }
}
";
    let diagnostics = diagnostics(source);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].code.0, "E8001");
    assert!(
        diagnostics[0].message.contains("E::C"),
        "{}",
        diagnostics[0].message
    );
}

#[test]
fn guards_do_not_count_toward_exhaustiveness() {
    let source = "\
enum E { A, B }
fn f(e: E) -> int {
    match e {
        E::A if true => 1,
        E::B => 2,
    }
}
";
    assert_eq!(error_codes(source), ["E8001"]);
}

#[test]
fn wildcard_is_accepted_and_warned_on_enums() {
    let source = "\
enum E { A, B }
fn f(e: E) -> int {
    match e {
        E::A => 1,
        _ => 2,
    }
}
";
    let diagnostics = diagnostics(source);
    assert!(diagnostics.iter().all(|d| !d.is_error()), "{diagnostics:?}");
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code.0 == "E8005" && !d.is_error()),
        "{diagnostics:?}"
    );
}

#[test]
fn duplicate_variant_is_overlapping() {
    let source = "\
enum E { A, B }
fn f(e: E) -> int {
    match e {
        E::A => 1,
        E::A => 2,
        E::B => 3,
    }
}
";
    assert_eq!(error_codes(source), ["E8002"]);
}

#[test]
fn arm_after_wildcard_is_unreachable() {
    let source = "\
fn f(n: int) -> int {
    match n {
        _ => 1,
        5 => 2,
    }
}
";
    assert_eq!(error_codes(source), ["E8003"]);
}

#[test]
fn range_patterns_need_a_comparable_type() {
    let source = "\
fn f(b: bool) -> int {
    match b {
        1..=9 => 1,
        _ => 0,
    }
}
";
    assert_eq!(error_codes(source), ["E8004"]);
}

#[test]
fn bool_matches_need_both_sides() {
    let source = "fn f(b: bool) -> int { match b { true => 1 } }";
    let diagnostics = diagnostics(source);
    assert!(
        diagnostics.iter().any(|d| d.code.0 == "E8001"),
        "{diagnostics:?}"
    );
    assert!(
        diagnostics.iter().any(|d| d.message.contains("`false`")),
        "{diagnostics:?}"
    );
}

#[test]
fn binding_patterns_bind_with_the_scrutinee_type() {
    let source = "\
fn f(n: int) -> int {
    match n {
        p @ 1..=9 => p,
        _ => 0,
    }
}
";
    assert!(error_codes(source).is_empty(), "{:?}", diagnostics(source));
}

#[test]
fn struct_patterns_check_field_names() {
    let source = "\
struct R { w: int, h: int }
fn f(r: R) -> int {
    match r {
        R { w, missing, .. } => w,
    }
}
";
    assert_eq!(error_codes(source), ["E2011"]);
}
