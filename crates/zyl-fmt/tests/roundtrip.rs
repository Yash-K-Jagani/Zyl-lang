use std::path::{Path, PathBuf};

use zyl_common::FileId;
use zyl_fmt::{FormatOptions, format_source};
use zyl_parser::{NodeId, NodeKind, parse};

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../corpus")
}

fn corpus_files() -> Vec<(String, String)> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(corpus_dir()).expect("corpus directory") {
        let path = entry.expect("entry").path();
        if path.extension().is_some_and(|ext| ext == "zyl") {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let text = std::fs::read_to_string(&path).expect("read corpus file");
            files.push((name, text));
        }
    }
    files.sort();
    files
}

/// Node kinds in preorder, ignoring tokens: the shape formatting must keep.
fn node_shape(tree: &zyl_parser::Tree) -> Vec<NodeKind> {
    fn walk(tree: &zyl_parser::Tree, id: NodeId, out: &mut Vec<NodeKind>) {
        out.push(tree.kind(id));
        for child in tree.child_nodes(id) {
            walk(tree, child, out);
        }
    }
    let mut out = Vec::new();
    walk(tree, tree.root(), &mut out);
    out
}

fn format_or_panic(source: &str) -> String {
    match format_source(source, FileId(0)) {
        Ok(text) => text,
        Err(diagnostics) => panic!("format failed for {source:?}: {diagnostics:?}"),
    }
}

#[test]
fn semicolon_mod_formats_without_a_stray_block() {
    // Regression: `mod name;` went through the brace-body printer and
    // gained a `{}` that no longer parses.
    let source = "mod tokens;\n\nfn f() -> int { 1 }\n";
    let formatted = format_or_panic(source);
    assert!(
        formatted.contains("mod tokens;"),
        "semicolon mod lost its form: {formatted:?}"
    );
    assert!(
        !formatted.contains("mod tokens; {}"),
        "stray block emitted: {formatted:?}"
    );
    let (reparsed, _) = parse(&formatted, FileId(0));
    let (before_tree, _) = parse(source, FileId(0));
    let shape_before = node_shape(&before_tree);
    let shape_after = node_shape(&reparsed);
    assert_eq!(shape_before, shape_after);
}

#[test]
fn the_corpus_has_twenty_programs() {
    assert_eq!(corpus_files().len(), 20);
}

#[test]
fn every_corpus_program_parses_cleanly() {
    for (name, source) in corpus_files() {
        let (_, diagnostics) = parse(&source, FileId(0));
        assert!(
            diagnostics.is_empty(),
            "{name} should parse cleanly: {diagnostics:?}"
        );
    }
}

#[test]
fn formatting_is_idempotent_and_preserves_the_tree_shape() {
    for (name, source) in corpus_files() {
        let once = format_or_panic(&source);
        let twice = format_or_panic(&once);
        assert_eq!(once, twice, "{name} is not a formatting fixed point");

        let (before, _) = parse(&source, FileId(0));
        let (after, _) = parse(&once, FileId(0));
        assert_eq!(
            node_shape(&before),
            node_shape(&after),
            "{name} changed shape under formatting:\n--- original ---\n{source}\n--- formatted ---\n{once}"
        );
    }
}

#[test]
fn canonical_choices_hold() {
    for (name, source) in corpus_files() {
        let formatted = format_or_panic(&source);
        assert!(
            formatted.ends_with('\n') && !formatted.ends_with("\n\n"),
            "{name} must end with exactly one newline"
        );
        assert!(!formatted.contains('\t'), "{name} contains a tab");
        assert!(!formatted.contains('\r'), "{name} contains CR");
        for line in formatted.lines() {
            assert_eq!(
                line,
                line.trim_end(),
                "{name} has trailing whitespace: {line:?}"
            );
            let indent = line.len() - line.trim_start().len();
            assert_eq!(
                indent % 4,
                0,
                "{name} indent is not a multiple of 4: {line:?}"
            );
        }
    }
}

#[test]
fn exercises() {
    // A compact source becomes the canonical multi-line block layout.
    let source = "fn f(x:int)->int{if x>0{x}else{0-x}}";
    let formatted = format_or_panic(source);
    assert_eq!(
        formatted,
        "fn f(x: int) -> int {\n    if x > 0 {\n        x\n    } else {\n        0 - x\n    }\n}\n"
    );
}

#[test]
fn blank_line_between_items_but_not_after_attributes() {
    let source = "fn a() -> () {}\n@level(strict)\nfn b() -> () {}\nfn c() -> () {}";
    let formatted = format_or_panic(source);
    assert!(
        formatted.contains("}\n\n@level(strict)\nfn b"),
        "{formatted}"
    );
    assert!(formatted.contains("}\n\nfn c"), "{formatted}");
}

#[test]
fn comments_survive_formatting() {
    let source = "// heading\nfn f() -> () {\n    // inside\n    print(1); // trailing-ish\n}\n";
    let formatted = format_or_panic(source);
    assert!(formatted.contains("// heading"), "{formatted}");
    assert!(formatted.contains("// inside"), "{formatted}");
    assert!(formatted.contains("// trailing-ish"), "{formatted}");
    assert_eq!(
        formatted,
        format_or_panic(&formatted),
        "idempotent with comments"
    );
}

#[test]
fn long_lists_expand_by_width() {
    let wide = FormatOptions {
        width: 20,
        indent_size: 4,
    };
    let source = "fn f(alpha: int, beta: int, gamma: int) -> () {}";
    let formatted = zyl_fmt::format_source_with(source, FileId(0), wide).expect("formats");
    assert!(formatted.contains("alpha: int,\n"), "{formatted}");
    assert_eq!(
        formatted,
        zyl_fmt::format_source_with(&formatted, FileId(0), wide).expect("reformats"),
        "width decisions are stable"
    );
}

#[test]
fn broken_input_is_refused_not_rewritten() {
    let result = format_source("fn f() -> () { let x = ; }", FileId(0));
    assert!(result.is_err());
    let diagnostics = result.unwrap_err();
    assert!(!diagnostics.is_empty());
}

#[test]
fn empty_and_comment_only_files() {
    assert_eq!(format_or_panic(""), "");
    assert_eq!(format_or_panic("   \n\n"), "");
    let formatted = format_or_panic("// just a comment\n");
    assert_eq!(formatted, "// just a comment\n");
}
