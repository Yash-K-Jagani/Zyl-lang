use std::path::{Path, PathBuf};

use zyl_common::FileId;
use zyl_fmt::{FormatOptions, format_source};
use zyl_lexer::TokenKind;
use zyl_parser::{NodeId, NodeKind, Tree, parse};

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

// -- services, layers, bundles, needs, provide, and tests ----------------------

fn matching_token_texts(
    tree: &Tree,
    source: &str,
    predicate: impl Fn(TokenKind) -> bool,
) -> Vec<String> {
    tree.tokens()
        .iter()
        .filter(|token| predicate(token.kind))
        .map(|token| token.text(source).to_string())
        .collect()
}

/// Formatting must preserve the exact node shape, every non-trivia token in
/// order, all comments, and be a fixed point.
fn assert_roundtrip(source: &str) {
    let formatted = format_or_panic(source);
    let (before, diagnostics) = parse(source, FileId(0));
    assert!(
        diagnostics.is_empty(),
        "source should parse cleanly: {diagnostics:?}"
    );
    let (after, diagnostics) = parse(&formatted, FileId(0));
    assert!(
        diagnostics.is_empty(),
        "formatted output should parse cleanly: {diagnostics:?}\n{formatted}"
    );
    assert_eq!(
        node_shape(&before),
        node_shape(&after),
        "formatted output changed node shape:\n{formatted}"
    );
    assert_eq!(
        matching_token_texts(&before, source, |kind| !kind.is_trivia()
            && kind != TokenKind::Eof),
        matching_token_texts(&after, &formatted, |kind| !kind.is_trivia()
            && kind != TokenKind::Eof),
        "formatted output changed non-trivia tokens:\n{formatted}"
    );
    assert_eq!(
        matching_token_texts(&before, source, TokenKind::is_comment),
        matching_token_texts(&after, &formatted, TokenKind::is_comment),
        "formatted output changed comments:\n{formatted}"
    );
    assert_eq!(
        formatted,
        format_or_panic(&formatted),
        "formatting is not idempotent:\n{formatted}"
    );
}

fn assert_formats(source: &str, expected: &str) {
    let formatted = format_or_panic(source);
    assert_eq!(formatted, expected);
    assert_roundtrip(source);
}

#[test]
fn services_layers_bundles_and_needs_round_trip() {
    let source = r#"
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

fn read_pair() -> int needs { Clock, Logger } {
    Logger::log("read");
    Clock::now()
}
"#;
    assert_roundtrip(source);
}

#[test]
fn formats_service_declarations_and_comments_canonically() {
    assert_formats(
        "service Clock default SystemClock{fn now()->int;fn sleep_ms(ms:int)->();}",
        "service Clock default SystemClock { fn now() -> int; fn sleep_ms(ms: int) -> (); }\n",
    );
    assert_formats(
        "service Logger{// logs\nfn log(message:&str)->();}",
        "service Logger {\n    // logs\n    fn log(message: &str) -> ();\n}\n",
    );
}

#[test]
fn formats_layer_fields_operations_and_comments_canonically() {
    assert_formats(
        "layer FixedClock(start:int):Clock{// start\nlet now_ms:int=start;\n// op\nfn now()->int{self.now_ms}}",
        "layer FixedClock(start: int): Clock {\n    // start\n    let now_ms: int = start;\n    // op\n    fn now() -> int {\n        self.now_ms\n    }\n}\n",
    );
    assert_formats(
        "layer LoggedClock:Clock needs{Clock,Logger}{}",
        "layer LoggedClock: Clock needs { Clock, Logger } {}\n",
    );
}

#[test]
fn formats_bundles_with_trailing_commas_and_comments() {
    assert_formats(
        "bundle Host={SystemClock,MemoryLogger};",
        "bundle Host = { SystemClock, MemoryLogger };\n",
    );
    assert_formats(
        "bundle Host = { SystemClock, MemoryLogger, };",
        "bundle Host = { SystemClock, MemoryLogger, };\n",
    );
    assert_formats(
        "bundle Host = {\n    // system\n    SystemClock,\n    MemoryLogger,\n};",
        "bundle Host = {\n    // system\n    SystemClock,\n    MemoryLogger,\n};\n",
    );
}

#[test]
fn formats_needs_clauses_on_functions_with_comments_and_trailing_commas() {
    assert_formats(
        r#"fn read_pair() -> int needs {
    // services
    Clock,
    Logger,
} {
    Logger::log("read");
    Clock::now()
}"#,
        "fn read_pair() -> int needs {\n    // services\n    Clock,\n    Logger,\n} {\n    Logger::log(\"read\");\n    Clock::now()\n}\n",
    );
    assert_formats(
        "fn with_needs() -> int needs { A, B, } requires true { 1 }",
        "fn with_needs() -> int needs { A, B, } requires true {\n    1\n}\n",
    );
}

#[test]
fn formats_named_test_declarations() {
    assert_formats(
        r#"test "name" { assert(true); }"#,
        "test \"name\" {\n    assert(true);\n}\n",
    );
}

#[test]
fn formats_provide_entries_nesting_comments_and_trailing_commas() {
    assert_formats(
        r#"fn f() -> int {
    provide {
        FixedClock(10,), // clock
        // logger
        MemoryLogger,
    } {
        let a: int = provide { FixedClock(5), } { read_pair() };
        a
    }
}"#,
        "fn f() -> int {\n    provide {\n        FixedClock(10,),\n        // clock\n        // logger\n        MemoryLogger,\n    } {\n        let a: int = provide { FixedClock(5), } {\n            read_pair()\n        };\n        a\n    }\n}\n",
    );
    assert_formats(
        "fn f() -> int { provide { FixedClock(10), MemoryLogger } { read_pair() } }",
        "fn f() -> int {\n    provide { FixedClock(10), MemoryLogger } {\n        read_pair()\n    }\n}\n",
    );
}

#[test]
fn formats_superset_generic_and_contract_shapes_unchanged() {
    let source = r#"
service Generic<T>{}
layer GenericLayer<T>:Base{}
bundle GenericBundle<T> = { L };
service Superset{fn op<U>(x:int)->int requires x>0 where U:Ord{x}}
layer L:S{fn op<T>(x:int)->int requires x>0{x}}
fn with_needs() -> int needs { A, B, } requires true { 1 }
test "superset"(x:int) needs { S } { assert(true); }
"#;
    assert_formats(
        source,
        "service Generic<T> {}\n\nlayer GenericLayer<T>: Base {}\n\nbundle GenericBundle<T> = { L };\n\nservice Superset { fn op<U>(x: int) -> int requires x > 0 where U: Ord { x } }\n\nlayer L: S { fn op<T>(x: int) -> int requires x > 0 { x } }\n\nfn with_needs() -> int needs { A, B, } requires true {\n    1\n}\n\ntest \"superset\"(x: int) needs { S } {\n    assert(true);\n}\n",
    );
}

#[test]
fn contextual_words_stay_ordinary_identifiers_under_formatting() {
    let source = r#"
fn contextual() -> int {
    let service = 1;
    let provide = 2;
    let layer = 3;
    let bundle = 4;
    let default = 5;
    let needs = 6;
    let test = 7;
    let assert = true;
    provide(provide);
    service + layer + bundle + default + needs + test + provide
}
fn provide(x: int) -> int { x }
struct Holds { layer: int, default: int, test: int, provide: int, service: int }
fn fields(h: Holds) -> int { h.layer + h.default + h.test + h.provide + h.service }
"#;
    assert_roundtrip(source);
    let (tree, _) = parse(source, FileId(0));
    for kind in [
        NodeKind::ServiceDecl,
        NodeKind::LayerDecl,
        NodeKind::BundleDecl,
        NodeKind::TestDecl,
        NodeKind::ProvideExpr,
        NodeKind::NeedsClause,
    ] {
        fn has(tree: &Tree, id: NodeId, kind: NodeKind) -> bool {
            tree.kind(id) == kind || tree.child_nodes(id).any(|child| has(tree, child, kind))
        }
        assert!(!has(&tree, tree.root(), kind), "unexpected {kind:?}");
    }
}
