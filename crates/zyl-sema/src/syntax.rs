//! Small accessors over the lossless tree, shared by every sema pass.
//! These are deliberately shallow: they look at one node's significant
//! children (trivia skipped) and never descend more than one level, so the
//! passes that walk the tree stay in control of recursion.

use zyl_common::Span;
use zyl_lexer::{Keyword, TokenKind};
use zyl_parser::{Element, NodeId, NodeKind, Tree};

/// Significant direct children: non-trivia tokens and child nodes, in order.
pub fn sig_children(tree: &Tree, id: NodeId) -> Vec<Element> {
    tree.children(id)
        .iter()
        .copied()
        .filter(|element| match *element {
            Element::Node(_) => true,
            Element::Token(t) => {
                let kind = tree.token(t).kind;
                !kind.is_trivia() && kind != TokenKind::Eof
            }
        })
        .collect()
}

pub fn child_nodes(tree: &Tree, id: NodeId) -> Vec<NodeId> {
    tree.child_nodes(id).collect()
}

pub fn child_nodes_of_kind(tree: &Tree, id: NodeId, kind: NodeKind) -> Vec<NodeId> {
    tree.child_nodes(id)
        .filter(|child| tree.kind(*child) == kind)
        .collect()
}

pub fn first_child_of_kind(tree: &Tree, id: NodeId, kind: NodeKind) -> Option<NodeId> {
    tree.child_nodes(id).find(|child| tree.kind(*child) == kind)
}

pub fn has_direct_token(tree: &Tree, id: NodeId, kind: TokenKind) -> bool {
    tree.children(id)
        .iter()
        .any(|element| matches!(element, Element::Token(t) if tree.token(*t).kind == kind))
}

pub fn has_direct_kw(tree: &Tree, id: NodeId, keyword: Keyword) -> bool {
    has_direct_token(tree, id, TokenKind::Keyword(keyword))
}

/// Identifiers inside one attribute node, in order (name first).
fn attr_idents(tree: &Tree, source: &str, node: NodeId) -> Vec<String> {
    fn collect_idents(tree: &Tree, source: &str, node: NodeId, out: &mut Vec<String>) {
        for element in sig_children(tree, node) {
            match element {
                Element::Token(t) => {
                    let token = tree.token(t);
                    if token.kind == TokenKind::Ident {
                        out.push(token.text(source).to_string());
                    }
                }
                Element::Node(child) => collect_idents(tree, source, child, out),
            }
        }
    }
    let mut idents = Vec::new();
    collect_idents(tree, source, node, &mut idents);
    idents
}

/// All attribute idents lists on the run of attributes directly
/// preceding an item (nearest first). Stops at the first preceding
/// sibling that carries a significant token.
fn preceding_attrs(tree: &Tree, source: &str, id: NodeId) -> Vec<Vec<String>> {
    let mut attrs = Vec::new();
    let mut sibling = tree.previous_sibling(id);
    while let Some(current) = sibling {
        if tree.kind(current) == NodeKind::Attribute {
            attrs.push(attr_idents(tree, source, current));
        } else if first_significant_token(tree, current).is_some() {
            break;
        }
        sibling = tree.previous_sibling(current);
    }
    attrs
}

/// The `@level(...)` value on an item, if present (`check`/`strict`/
/// `prove`); semantics validates the word.
pub fn fn_level_raw(tree: &Tree, source: &str, id: NodeId) -> Option<String> {
    for idents in preceding_attrs(tree, source, id) {
        if idents.first().map(String::as_str) == Some("level") {
            return idents.get(1).cloned();
        }
    }
    None
}

/// Whether an item carries `@pure`.
pub fn fn_is_pure(tree: &Tree, source: &str, id: NodeId) -> bool {
    preceding_attrs(tree, source, id)
        .iter()
        .any(|idents| idents.first().map(String::as_str) == Some("pure"))
}

/// Contract strictness for an item: 0 = check (default), 1 = strict,
/// 2 = prove. Unknown words fall back to `default` and are diagnosed
/// in sema.
pub fn fn_level(tree: &Tree, source: &str, id: NodeId, default: u8) -> u8 {
    match fn_level_raw(tree, source, id).as_deref() {
        Some("strict") => 1,
        Some("prove") => 2,
        Some("check") => 0,
        _ => default,
    }
}

/// Whether a function-like item carries a `requires` contract clause.
/// The words are contextual identifiers, so the check reads the first
/// token of each direct `Contract` child.
pub fn has_requires_contract(tree: &Tree, source: &str, id: NodeId) -> bool {
    tree.child_nodes(id).any(|child| {
        if tree.kind(child) != NodeKind::Contract {
            return false;
        }
        sig_children(tree, child).into_iter().any(|element| {
            matches!(element, Element::Token(t) if tree.token(t).text(source) == "requires")
        })
    })
}

pub fn token_text<'a>(tree: &Tree, source: &'a str, id: u32) -> &'a str {
    tree.token(id).text(source)
}

pub fn node_text_owned(tree: &Tree, source: &str, id: NodeId) -> String {
    tree.node_text(id, source).trim().to_string()
}

/// The first significant token inside a node, recursively.
pub fn first_significant_token(tree: &Tree, id: NodeId) -> Option<(u32, TokenKind, Span)> {
    for element in tree.children(id) {
        match *element {
            Element::Token(t) => {
                let token = tree.token(t);
                if !token.kind.is_trivia() && token.kind != TokenKind::Eof {
                    return Some((t, token.kind, token.span));
                }
            }
            Element::Node(child) => {
                if let Some(found) = first_significant_token(tree, child) {
                    return Some(found);
                }
            }
        }
    }
    None
}

/// Path segments of a `PathExpr`/`PathType` node, in order: `(text, span, kind)`.
/// Generic argument nodes are not segments.
pub fn path_segments(tree: &Tree, source: &str, id: NodeId) -> Vec<(String, Span, TokenKind)> {
    let mut segments = Vec::new();
    for element in tree.children(id) {
        if let Element::Token(t) = *element {
            let token = tree.token(t);
            if matches!(token.kind, TokenKind::Ident | TokenKind::Primitive(_))
                || matches!(
                    token.kind,
                    TokenKind::Keyword(Keyword::Crate | Keyword::SelfValue | Keyword::SelfType)
                )
                || matches!(token.kind, TokenKind::Star)
            {
                segments.push((token.text(source).to_string(), token.span, token.kind));
            }
        }
    }
    segments
}

/// Item kinds that can appear as module members.
pub fn is_item_kind(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Fn
            | NodeKind::Struct
            | NodeKind::Enum
            | NodeKind::Trait
            | NodeKind::Impl
            | NodeKind::TypeAlias
            | NodeKind::Mod
            | NodeKind::Import
            | NodeKind::ConstItem
            | NodeKind::ExternBlock
    )
}

/// The item nodes directly inside a container (SourceFile or Mod body).
pub fn items_in(tree: &Tree, container: NodeId) -> Vec<NodeId> {
    tree.child_nodes(container)
        .filter(|child| is_item_kind(tree.kind(*child)))
        .collect()
}

/// `(name, name span)` for a declaration node: the token after its keyword.
/// Prefixes (`pub`, `unsafe`, `extern "C"`) precede the keyword.
pub fn item_name(tree: &Tree, source: &str, id: NodeId) -> Option<(String, Span)> {
    let elements = sig_children(tree, id);
    let mut after_keyword = false;
    for element in &elements {
        if let Element::Token(t) = *element {
            let token = tree.token(t);
            if after_keyword {
                if matches!(token.kind, TokenKind::Ident | TokenKind::Primitive(_))
                    || token.kind == TokenKind::Keyword(Keyword::SelfType)
                {
                    return Some((token.text(source).to_string(), token.span));
                }
                return None;
            }
            if matches!(
                token.kind,
                TokenKind::Keyword(
                    Keyword::Fn
                        | Keyword::Struct
                        | Keyword::Enum
                        | Keyword::Trait
                        | Keyword::Type
                        | Keyword::Mod
                        | Keyword::Const
                        | Keyword::Impl
                )
            ) {
                // `impl` has no name; callers must not ask for one.
                after_keyword = true;
            }
        }
    }
    None
}

pub fn is_pub(tree: &Tree, id: NodeId) -> bool {
    has_direct_kw(tree, id, Keyword::Pub)
}

/// Edit distance (Levenshtein), for "did you mean" suggestions.
pub fn edit_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut cur = vec![i];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            cur.push((prev[j] + 1).min(cur[j - 1] + 1).min(prev[j - 1] + cost));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// Nearest candidate by edit distance within a small threshold, if any.
pub fn nearest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut best: Option<(&str, usize)> = None;
    for candidate in candidates {
        let distance = edit_distance(name, candidate);
        let threshold = (name.len() / 3).max(1);
        if distance <= threshold && best.is_none_or(|(_, d)| distance < d) {
            best = Some((candidate, distance));
        }
    }
    best.map(|(candidate, _)| candidate)
}
