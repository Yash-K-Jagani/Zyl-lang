//! Translation from checked syntax into the decidable fragment
//! (`zyl_verify::Prop`): boolean combinations of linear integer
//! comparisons. Anything outside — division, calls, field access,
//! floats — becomes an opaque atom named by its (whitespace-normalized)
//! source text: identical expressions share an atom, different ones
//! are unrelated. That is conservative: it can fail to prove, never
//! prove falsely.
//!
//! Substitutions map parameter names to linear forms (call arguments
//! at a `prove` call site, `result` in an `ensures` clause).

use std::collections::HashMap;

use zyl_lexer::TokenKind;
use zyl_parser::{Element, NodeId, NodeKind};
use zyl_verify::{CmpOp, Lin, Prop};

use crate::check::Checker;
use crate::module::ModuleId;
use crate::syntax;

pub type Subst = HashMap<String, Lin>;

fn atom(checker: &Checker, module: ModuleId, node: NodeId) -> Lin {
    let tree = checker.tree_of(module);
    let source = checker.source_of(module);
    let text = syntax::node_text_owned(tree, source, node);
    let collapsed: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    Lin::var(format!("@{collapsed}"))
}

fn binary_parts(
    checker: &Checker,
    module: ModuleId,
    node: NodeId,
) -> Option<(TokenKind, NodeId, NodeId)> {
    let tree = checker.tree_of(module);
    let children = syntax::child_nodes(tree, node);
    let (lhs, rhs) = (children.first().copied()?, children.get(1).copied()?);
    let op = syntax::sig_children(tree, node)
        .into_iter()
        .find_map(|element| {
            if let Element::Token(t) = element {
                let token = tree.token(t);
                if zyl_parser::prec::infix_binding(token.kind).is_some() {
                    return Some(token.kind);
                }
            }
            None
        })?;
    Some((op, lhs, rhs))
}

/// Translate an expression in boolean position.
pub fn translate_bool(
    checker: &Checker,
    module: ModuleId,
    node: NodeId,
    subst: &Subst,
) -> Option<Prop> {
    let tree = checker.tree_of(module);
    match tree.kind(node) {
        NodeKind::Binary => {
            let (op, lhs, rhs) = binary_parts(checker, module, node)?;
            match op {
                TokenKind::AmpAmp => Some(Prop::And(
                    Box::new(translate_bool(checker, module, lhs, subst)?),
                    Box::new(translate_bool(checker, module, rhs, subst)?),
                )),
                TokenKind::PipePipe => Some(Prop::Or(
                    Box::new(translate_bool(checker, module, lhs, subst)?),
                    Box::new(translate_bool(checker, module, rhs, subst)?),
                )),
                TokenKind::EqEq
                | TokenKind::BangEq
                | TokenKind::Lt
                | TokenKind::LtEq
                | TokenKind::Gt
                | TokenKind::GtEq => {
                    let l = translate_lin(checker, module, lhs, subst)?;
                    let r = translate_lin(checker, module, rhs, subst)?;
                    Some(match op {
                        TokenKind::EqEq => Prop::Cmp(l, CmpOp::Eq, r),
                        TokenKind::BangEq => Prop::Cmp(l, CmpOp::Ne, r),
                        TokenKind::Lt => Prop::Cmp(l, CmpOp::Lt, r),
                        TokenKind::LtEq => Prop::Cmp(l, CmpOp::Le, r),
                        TokenKind::Gt => Prop::Cmp(r, CmpOp::Lt, l),
                        _ => Prop::Cmp(r, CmpOp::Le, l),
                    })
                }
                _ => None,
            }
        }
        NodeKind::Unary => {
            let children = syntax::child_nodes(tree, node);
            let inner = children.first().copied()?;
            let is_not = syntax::sig_children(tree, node).into_iter().any(|element| {
                matches!(element, Element::Token(t) if tree.token(t).kind == TokenKind::Bang)
            });
            if is_not {
                Some(Prop::Not(Box::new(translate_bool(
                    checker, module, inner, subst,
                )?)))
            } else {
                None
            }
        }
        NodeKind::Literal => {
            // Only `true`/`false` literals are propositions here.
            let text = syntax::node_text_owned(tree, checker.source_of(module), node);
            match text.trim() {
                "true" => Some(Prop::Const(true)),
                "false" => Some(Prop::Const(false)),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Translate an expression in arithmetic position.
pub fn translate_lin(
    checker: &Checker,
    module: ModuleId,
    node: NodeId,
    subst: &Subst,
) -> Option<Lin> {
    let tree = checker.tree_of(module);
    let source = checker.source_of(module);
    match tree.kind(node) {
        NodeKind::Literal => {
            let text = first_int_text(tree, source, node)?;
            let value = zyl_lexer::literal::parse_int(&text)?;
            Some(Lin::constant(i128::try_from(value).ok()?))
        }
        NodeKind::PathExpr => {
            let segments = syntax::path_segments(tree, source, node);
            if segments.len() == 1 {
                let name = &segments[0].0;
                if let Some(lin) = subst.get(name) {
                    return Some(lin.clone());
                }
                Some(Lin::var(name.clone()))
            } else {
                Some(atom(checker, module, node))
            }
        }
        NodeKind::Unary => {
            let children = syntax::child_nodes(tree, node);
            let inner = children.first().copied()?;
            let is_neg = syntax::sig_children(tree, node).into_iter().any(|element| {
                matches!(element, Element::Token(t) if tree.token(t).kind == TokenKind::Minus)
            });
            if is_neg {
                translate_lin(checker, module, inner, subst)?.neg()
            } else {
                Some(atom(checker, module, node))
            }
        }
        NodeKind::Binary => {
            let (op, lhs, rhs) = binary_parts(checker, module, node)?;
            match op {
                TokenKind::Plus => {
                    let l = translate_lin(checker, module, lhs, subst)?;
                    let r = translate_lin(checker, module, rhs, subst)?;
                    l.add(&r)
                }
                TokenKind::Minus => {
                    let l = translate_lin(checker, module, lhs, subst)?;
                    let r = translate_lin(checker, module, rhs, subst)?;
                    l.sub(&r)
                }
                TokenKind::Star => {
                    let l = translate_lin(checker, module, lhs, subst)?;
                    let r = translate_lin(checker, module, rhs, subst)?;
                    if l.terms.is_empty() {
                        r.scale(l.konst)
                    } else if r.terms.is_empty() {
                        l.scale(r.konst)
                    } else {
                        Some(atom(checker, module, node))
                    }
                }
                // Division, remainder, and everything else: opaque atom.
                _ => Some(atom(checker, module, node)),
            }
        }
        _ => Some(atom(checker, module, node)),
    }
}

fn first_int_text(tree: &zyl_parser::Tree, source: &str, node: NodeId) -> Option<String> {
    for element in syntax::sig_children(tree, node) {
        if let Element::Token(t) = element {
            let token = tree.token(t);
            if token.kind == TokenKind::Int {
                return Some(token.text(source).to_string());
            }
        }
    }
    None
}

/// A function's contract clauses as `(clause index, word, expr node)`,
/// in declaration order. Clause indices match MIR's emission order.
pub fn fn_clauses(checker: &Checker, fn_id: usize) -> Vec<(usize, String, NodeId, ModuleId)> {
    let def = &checker.fns[fn_id];
    let (module, node) = (def.module, def.node);
    let tree = checker.tree_of(module);
    let source = checker.source_of(module);
    let mut out = Vec::new();
    for child in syntax::child_nodes(tree, node) {
        if tree.kind(child) != NodeKind::Contract {
            continue;
        }
        let mut word: Option<String> = None;
        let mut expr: Option<NodeId> = None;
        for element in syntax::sig_children(tree, child) {
            match element {
                Element::Token(t) if word.is_none() => {
                    word = Some(tree.token(t).text(source).to_string());
                }
                Element::Node(inner) if expr.is_none() => expr = Some(inner),
                _ => {}
            }
        }
        if let (Some(word), Some(expr)) = (word, expr) {
            let index = out.len();
            out.push((index, word, expr, module));
        }
    }
    out
}

/// The span key recorded for discharged sites.
pub fn span_key(span: zyl_common::Span) -> (u32, u32, u32) {
    (span.file.0, span.start, span.end)
}
