use std::path::PathBuf;

use zyl_common::FileId;
use zyl_parser::{NodeKind, parse};

fn parsed(source: &str) -> (zyl_parser::Tree, Vec<zyl_common::Diagnostic>) {
    let (tree, diagnostics) = parse(source, FileId(0));
    assert_eq!(
        tree.text(source),
        source,
        "tree must stay lossless for {source:?}"
    );
    if let Err(error) = tree.check_invariants() {
        panic!("invariants violated for {source:?}: {error}");
    }
    (tree, diagnostics)
}

fn count_kind(tree: &zyl_parser::Tree, kind: NodeKind) -> usize {
    fn walk(tree: &zyl_parser::Tree, id: zyl_parser::NodeId, kind: NodeKind) -> usize {
        let mut count = usize::from(tree.kind(id) == kind);
        for child in tree.child_nodes(id) {
            count += walk(tree, child, kind);
        }
        count
    }
    walk(tree, tree.root(), kind)
}

#[test]
fn missing_semicolon_is_one_diagnostic_and_parsing_continues() {
    let source = "fn f() -> bool { let x = 1 let y = 2; true }";
    let (tree, diagnostics) = parsed(source);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].code.0, "E0001");
    assert!(
        diagnostics[0].message.contains("expected `;`"),
        "{}",
        diagnostics[0].message
    );
    // Both bindings survived: recovery did not swallow the second `let`.
    assert_eq!(count_kind(&tree, NodeKind::LetStmt), 2);
}

#[test]
fn missing_semicolon_after_expression_is_one_diagnostic() {
    let source = "fn f() -> () { print(1) print(2); }";
    let (_, diagnostics) = parsed(source);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
}

#[test]
fn a_missing_equals_recovers_at_the_value() {
    let source = "fn f() -> () { let x 1; }";
    let (tree, diagnostics) = parsed(source);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(count_kind(&tree, NodeKind::LetStmt), 1);
}

#[test]
fn a_lone_brace_is_one_diagnostic() {
    let (_, diagnostics) = parsed("}");
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
}

#[test]
fn an_empty_file_is_not_an_error_for_the_parser() {
    let (tree, diagnostics) = parsed("");
    assert!(diagnostics.is_empty());
    assert_eq!(tree.root_kind(), NodeKind::SourceFile);
}

#[test]
fn an_unterminated_block_is_one_diagnostic() {
    let source = "fn f() -> () { let x = 1;";
    let (_, diagnostics) = parsed(source);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert!(
        diagnostics[0].message.contains('}'),
        "{}",
        diagnostics[0].message
    );
}

#[test]
fn garbage_recovers_to_the_next_item() {
    let source = "frobnicate x; fn ok() -> () {}";
    let (tree, diagnostics) = parsed(source);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(count_kind(&tree, NodeKind::Fn), 1);
}

#[test]
fn records_of_garbage_never_panic() {
    for source in [
        "@#$",
        "fn (",
        "let",
        "match {",
        "()",
        "((((",
        "fn f() -> ",
        "struct {",
        "impl for {",
        "|",
        "||",
        "\"${",
        "'a",
        "1..=",
        "a = = b;",
        "fn f() -> () { if }",
        "fn f() -> () { match x { _ } }",
    ] {
        let (_, _) = parsed(source);
    }
}

#[test]
fn deep_nesting_is_reported_not_stack_overflowing() {
    let mut source = String::from("fn f() -> () { let x = ");
    for _ in 0..400 {
        source.push('(');
    }
    source.push('1');
    for _ in 0..400 {
        source.push(')');
    }
    source.push_str("; }");
    let (_, diagnostics) = parsed(&source);
    assert!(!diagnostics.is_empty(), "depth guard should report");
}

#[test]
fn every_prefix_of_a_program_parses_losslessly() {
    let program = "\
pub fn area<T: Ord>(r: Rect, n: int) -> float\n\
    requires n > 0\n\
{\n\
    let mut total: float = 0.0;\n\
    while total < r.w {\n\
        total += 1.5;\n\
    }\n\
    match n {\n\
        0 => 0.0,\n\
        1..=9 => r.w * r.h,\n\
        p @ _ => total,\n\
    }\n\
}\n\
struct Rect { w: float, h: float }\n\
enum Shape { Circle(float), Empty }\n";
    for (offset, _) in program.char_indices() {
        parsed(&program[..offset]);
    }
    parsed(program);
}

fn corpus_inputs() -> Vec<(String, String)> {
    let dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../zyl-driver/tests/corpus/diagnostics");
    let mut inputs = Vec::new();
    for entry in std::fs::read_dir(dir).expect("corpus directory") {
        let path = entry.expect("entry").path();
        if let Ok(text) = std::fs::read_to_string(path.join("input.zyl")) {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            inputs.push((name, text));
        }
    }
    inputs.sort();
    inputs
}

#[test]
fn every_prefix_of_every_corpus_file_parses_losslessly() {
    let inputs = corpus_inputs();
    assert_eq!(inputs.len(), 100);
    for (name, source) in &inputs {
        for (offset, _) in source.char_indices() {
            let (tree, _) = parse(&source[..offset], FileId(0));
            assert_eq!(
                tree.text(&source[..offset]),
                &source[..offset],
                "prefix of corpus case {name} at {offset}"
            );
        }
        let _ = parse(source, FileId(0));
    }
}

fn xorshift(state: &mut u64) -> u64 {
    let mut value = *state;
    value ^= value << 13;
    value ^= value >> 7;
    value ^= value << 17;
    *state = value;
    value
}

#[test]
fn random_token_soup_never_panics() {
    let pieces = [
        "fn", "let", "x", "1", ";", "{", "}", "(", ")", "=", "->", "int", "match", "=>", ",", ":",
        "::", "|", "&", "mut", "return", "\"s\"", ".", "[", "]", "if", "else", "loop", "break",
        "self", "struct", "impl", "for",
    ];
    let mut state = 0x2545_f491_4f6c_dd1d;
    for _ in 0..800 {
        let length = (xorshift(&mut state) % 40) as usize;
        let mut source = String::new();
        for _ in 0..length {
            let index = (xorshift(&mut state) as usize) % pieces.len();
            source.push_str(pieces[index]);
            source.push(' ');
        }
        let (tree, _) = parse(&source, FileId(0));
        assert_eq!(tree.text(&source), source, "lossless for {source:?}");
        tree.check_invariants()
            .unwrap_or_else(|e| panic!("invariants for {source:?}: {e}"));
    }
}
