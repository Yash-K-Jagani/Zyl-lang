use std::path::{Path, PathBuf};

use zyl_common::FileId;
use zyl_lexer::{Token, TokenKind, lex};
use zyl_parser::{Element, NodeKind, Tree, TreeBuilder};

fn tokens(source: &str) -> Vec<Token> {
    let (tokens, diagnostics) = lex(source, FileId(0));
    assert!(
        diagnostics.is_empty(),
        "unexpected diagnostics: {diagnostics:?}"
    );
    tokens
}

/// Build the structure for `fn f() {}` by hand, one node per construct, to
/// prove the builder nests and preserves trivia.
#[test]
fn a_nested_tree_keeps_every_token() {
    let source = "fn f() {}";
    let tokens = tokens(source);

    let mut builder = TreeBuilder::new(FileId(0));
    builder.start_node(NodeKind::SourceFile);
    builder.start_node(NodeKind::Fn);
    builder.token(tokens[0]); // fn
    builder.token(tokens[1]); // space
    builder.token(tokens[2]); // f
    builder.start_node(NodeKind::ParamList);
    builder.token(tokens[3]); // (
    builder.token(tokens[4]); // )
    builder.finish_node();
    builder.token(tokens[5]); // space
    builder.start_node(NodeKind::Block);
    builder.token(tokens[6]); // {
    builder.token(tokens[7]); // }
    builder.finish_node();
    builder.finish_node(); // Fn
    builder.token(tokens[8]); // EOF
    builder.finish_node(); // SourceFile
    let tree = builder.finish();

    assert_eq!(tree.text(source), source);
    assert_eq!(tree.root_kind(), NodeKind::SourceFile);
    tree.check_invariants().expect("consistent tree");

    let root = tree.root();
    let fn_node = tree
        .child_nodes(root)
        .next()
        .expect("the fn node is the first child");
    assert_eq!(tree.kind(fn_node), NodeKind::Fn);
    assert_eq!(tree.node_text(fn_node, source), "fn f() {}");
    assert_eq!(tree.span(fn_node).start, 0);
    assert_eq!(tree.span(fn_node).end, source.len() as u32);

    let children: Vec<_> = tree.child_nodes(fn_node).map(|id| tree.kind(id)).collect();
    assert_eq!(children, [NodeKind::ParamList, NodeKind::Block]);

    assert_eq!(
        tree.first_token(fn_node).map(|token| token.kind),
        Some(TokenKind::Keyword(zyl_lexer::Keyword::Fn))
    );

    // The significant children of the file are `fn` and `f`, the two child
    // nodes, then EOF. The space between them is trivia and is still present.
    let significant: Vec<_> = tree
        .significant_children(root)
        .map(|child| match child {
            Element::Node(id) => format!("node:{:?}", tree.kind(id)),
            Element::Token(id) => format!("token:{:?}", tree.token(id).kind),
        })
        .collect();
    assert_eq!(significant, ["node:Fn", "token:Eof"]);
}

#[test]
fn a_flat_tree_is_lossless() {
    let source = "let x: int = 1; // hi\n";
    let tree = Tree::flat(tokens(source));
    assert_eq!(tree.text(source), source);
    tree.check_invariants().expect("consistent tree");
    assert_eq!(tree.root_kind(), NodeKind::SourceFile);
    assert_eq!(tree.token_count(), 15);
}

#[test]
fn a_tree_without_tokens_has_an_empty_root() {
    let tree = Tree::flat(tokens(""));
    assert_eq!(tree.text(""), "");
    assert_eq!(tree.root_kind(), NodeKind::SourceFile);
    assert_eq!(tree.span(tree.root()).start, 0);
    assert_eq!(tree.span(tree.root()).end, 0);
    tree.check_invariants().expect("consistent tree");
}

#[test]
fn an_empty_node_has_an_insertion_span() {
    let source = "fn";
    let tokens = tokens(source);
    let mut builder = TreeBuilder::new(FileId(0));
    builder.start_node(NodeKind::SourceFile);
    builder.token(tokens[0]); // fn
    builder.start_node(NodeKind::Error);
    builder.finish_node();
    builder.token(tokens[1]); // EOF
    builder.finish_node();
    let tree = builder.finish();

    let error = tree.child_nodes(tree.root()).next().expect("error node");
    assert_eq!(tree.kind(error), NodeKind::Error);
    assert_eq!(tree.span(error).start, 2);
    assert_eq!(tree.span(error).end, 2);
    assert!(tree.span(error).is_empty());
    assert_eq!(tree.text(source), source);
    tree.check_invariants().expect("consistent tree");
}

fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../zyl-driver/tests/corpus/diagnostics")
}

fn corpus_inputs() -> Vec<(String, String)> {
    let mut inputs = Vec::new();
    for entry in std::fs::read_dir(corpus_dir()).expect("corpus directory") {
        let dir = entry.expect("entry").path();
        let Ok(text) = std::fs::read_to_string(dir.join("input.zyl")) else {
            continue;
        };
        inputs.push((
            dir.file_name().unwrap().to_string_lossy().into_owned(),
            text,
        ));
    }
    inputs.sort();
    inputs
}

#[test]
fn every_corpus_file_is_lossless_even_when_malformed() {
    let inputs = corpus_inputs();
    assert_eq!(inputs.len(), 100);
    for (name, source) in inputs {
        let (tokens, _) = lex(&source, FileId(0));
        let tree = Tree::flat(tokens);
        assert_eq!(tree.text(&source), source, "case {name} lost bytes");
        tree.check_invariants()
            .unwrap_or_else(|error| panic!("case {name}: {error}"));
    }
}
