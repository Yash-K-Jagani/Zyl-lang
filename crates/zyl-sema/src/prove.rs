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
                    // Float comparisons take a restricted path (below);
                    // everything else is the integer fragment.
                    let (l, r) = if contains_float_literal(checker, module, lhs)
                        || contains_float_literal(checker, module, rhs)
                    {
                        translate_float_cmp(
                            checker,
                            module,
                            lhs,
                            rhs,
                            subst,
                            matches!(op, TokenKind::LtEq | TokenKind::GtEq),
                        )?
                    } else {
                        (
                            translate_lin(checker, module, lhs, subst)?,
                            translate_lin(checker, module, rhs, subst)?,
                        )
                    };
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

/// Whether the subtree contains a float literal token.
fn contains_float_literal(checker: &Checker, module: ModuleId, node: NodeId) -> bool {
    let tree = checker.tree_of(module);
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if tree.kind(current) == NodeKind::Literal
            && syntax::sig_children(tree, current).into_iter().any(|element| {
                matches!(element, Element::Token(t) if tree.token(t).kind == TokenKind::Float)
            })
        {
            return true;
        }
        stack.extend(syntax::child_nodes(tree, current));
    }
    false
}

/// Float comparison operands, scaled to integers by the common
/// denominator. Sound subset only: operands are affine forms over
/// variables/atoms with `+`, `-`, unary `-`, multiplication or
/// division by constants, and literals that are *exactly*
/// representable as `f64` dyadic rationals (`exact_dyadic`).
/// Arithmetic is modelled over the rationals; because rounding is
/// monotone, a proved *non-strict* comparison (`>=`/`<=`) of such
/// affine forms cannot be inverted by rounding, while strict and
/// equality goals over arithmetic stay outside the fragment
/// (`allow_arith` is false for them). Overflow to infinity and
/// subnormals are not modelled.
fn translate_float_cmp(
    checker: &Checker,
    module: ModuleId,
    lhs: NodeId,
    rhs: NodeId,
    subst: &Subst,
    allow_arith: bool,
) -> Option<(Lin, Lin)> {
    let (l, l_den, l_arith) = translate_float_lin(checker, module, lhs, subst)?;
    let (r, r_den, r_arith) = translate_float_lin(checker, module, rhs, subst)?;
    if (l_arith || r_arith) && !allow_arith {
        return None;
    }
    let common = lcm(l_den, r_den)?;
    let l = l.scale(common.checked_div(l_den)?)?;
    let r = r.scale(common.checked_div(r_den)?)?;
    Some((l, r))
}

/// A float operand as `(linear form, denominator, used_arithmetic)`:
/// the exact rational value is `form / denominator`.
fn translate_float_lin(
    checker: &Checker,
    module: ModuleId,
    node: NodeId,
    subst: &Subst,
) -> Option<(Lin, i128, bool)> {
    let tree = checker.tree_of(module);
    let source = checker.source_of(module);
    match tree.kind(node) {
        NodeKind::Literal => {
            for element in syntax::sig_children(tree, node) {
                if let Element::Token(t) = element {
                    let token = tree.token(t);
                    match token.kind {
                        TokenKind::Float => {
                            let (num, den) = exact_dyadic(token.text(source))?;
                            return Some((Lin::constant(num), den, false));
                        }
                        TokenKind::Int => {
                            let value = zyl_lexer::literal::parse_int(token.text(source))?;
                            return Some((Lin::constant(i128::try_from(value).ok()?), 1, false));
                        }
                        _ => {}
                    }
                }
            }
            None
        }
        NodeKind::PathExpr => {
            let segments = syntax::path_segments(tree, source, node);
            if segments.len() == 1 {
                let name = &segments[0].0;
                if let Some(lin) = subst.get(name) {
                    return Some((lin.clone(), 1, false));
                }
                Some((Lin::var(name.clone()), 1, false))
            } else {
                Some((atom(checker, module, node), 1, false))
            }
        }
        NodeKind::Unary => {
            let inner = syntax::child_nodes(tree, node).first().copied()?;
            let is_neg = syntax::sig_children(tree, node).into_iter().any(|element| {
                matches!(element, Element::Token(t) if tree.token(t).kind == TokenKind::Minus)
            });
            if is_neg {
                let (lin, den, arith) = translate_float_lin(checker, module, inner, subst)?;
                Some((lin.neg()?, den, arith))
            } else {
                Some((atom(checker, module, node), 1, false))
            }
        }
        NodeKind::Paren => {
            let inner = syntax::child_nodes(tree, node).first().copied()?;
            translate_float_lin(checker, module, inner, subst)
        }
        NodeKind::Binary => {
            let (op, lhs, rhs) = binary_parts(checker, module, node)?;
            let normalize = |lin: Lin, den: i128| -> Option<(Lin, i128)> {
                if den < 0 {
                    Some((lin.scale(-1)?, den.checked_neg()?))
                } else {
                    Some((lin, den))
                }
            };
            match op {
                TokenKind::Plus | TokenKind::Minus => {
                    let (l, l_den, _) = translate_float_lin(checker, module, lhs, subst)?;
                    let (r, r_den, _) = translate_float_lin(checker, module, rhs, subst)?;
                    let common = lcm(l_den, r_den)?;
                    let l = l.scale(common.checked_div(l_den)?)?;
                    let r = r.scale(common.checked_div(r_den)?)?;
                    let combined = if op == TokenKind::Plus {
                        l.add(&r)?
                    } else {
                        l.sub(&r)?
                    };
                    Some((combined, common, true))
                }
                TokenKind::Star => {
                    let (l, l_den, _) = translate_float_lin(checker, module, lhs, subst)?;
                    let (r, r_den, _) = translate_float_lin(checker, module, rhs, subst)?;
                    if l.terms.is_empty() {
                        let (lin, den) = normalize(r.scale(l.konst)?, r_den.checked_mul(l_den)?)?;
                        Some((lin, den, true))
                    } else if r.terms.is_empty() {
                        let (lin, den) = normalize(l.scale(r.konst)?, l_den.checked_mul(r_den)?)?;
                        Some((lin, den, true))
                    } else {
                        None
                    }
                }
                TokenKind::Slash => {
                    let (l, l_den, _) = translate_float_lin(checker, module, lhs, subst)?;
                    let (r, r_den, _) = translate_float_lin(checker, module, rhs, subst)?;
                    if !r.terms.is_empty() || r.konst == 0 {
                        return None;
                    }
                    // l/l_den / (r.konst/r_den) = l*r_den / (l_den*r.konst)
                    let (lin, den) = normalize(l.scale(r_den)?, l_den.checked_mul(r.konst)?)?;
                    Some((lin, den, true))
                }
                // Any other whole operand (call, field, %, …) is opaque:
                // identical texts share an atom, different ones unrelated.
                _ => Some((atom(checker, module, node), 1, false)),
            }
        }
        _ => Some((atom(checker, module, node), 1, false)),
    }
}

fn gcd128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

fn lcm(a: i128, b: i128) -> Option<i128> {
    if a <= 0 || b <= 0 {
        return None;
    }
    let g = gcd128(a as u128, b as u128) as i128;
    a.checked_div(g)?.checked_mul(b)
}

/// The exact rational value of a float literal's text, but only when
/// the text denotes exactly the `f64` it parses to (dyadic rational
/// with a 53-bit mantissa). Returns the reduced `(numerator,
/// denominator)` with `denominator > 0`; `None` otherwise (the caller
/// then leaves the clause runtime-checked).
fn exact_dyadic(text: &str) -> Option<(i128, i128)> {
    let cleaned: String = text.chars().filter(|c| *c != '_').collect();
    let value: f64 = cleaned.parse().ok()?;
    if !value.is_finite() {
        return None;
    }
    if value == 0.0 {
        return if decimal_rational(&cleaned).map(|(n, _)| n) == Some(0) {
            Some((0, 1))
        } else {
            None
        };
    }
    // Exact fraction of the f64: mantissa * 2^exp2.
    let bits = value.to_bits();
    let sign: i128 = if bits >> 63 == 1 { -1 } else { 1 };
    let exp_field = ((bits >> 52) & 0x7ff) as i32;
    let frac = bits & ((1u64 << 52) - 1);
    let (mantissa, exp2): (u128, i32) = if exp_field == 0 {
        (frac as u128, -1074)
    } else {
        ((frac | (1u64 << 52)) as u128, exp_field - 1023 - 52)
    };
    let (mut num, mut den): (i128, i128) = if exp2 >= 0 {
        if exp2 >= 127 {
            return None;
        }
        (i128::try_from(mantissa).ok()?.checked_shl(exp2 as u32)?, 1)
    } else {
        if exp2 <= -127 {
            return None;
        }
        (
            i128::try_from(mantissa).ok()?,
            1i128.checked_shl((-exp2) as u32)?,
        )
    };
    num *= sign;
    let g = gcd128(num.unsigned_abs(), den as u128) as i128;
    if g > 1 {
        num /= g;
        den /= g;
    }
    // The decimal text must denote exactly this fraction.
    let (dec_num, dec_den) = decimal_rational(&cleaned)?;
    if dec_num.checked_mul(den)? == num.checked_mul(dec_den)? {
        Some((num, den))
    } else {
        None
    }
}

/// Exact rational value of a decimal float literal's text
/// (`123.45e-2` etc.), reduced. `None` on overflow.
fn decimal_rational(text: &str) -> Option<(i128, i128)> {
    let (mantissa, exp10) = match text.split_once(['e', 'E']) {
        Some((m, e)) => (m, e.parse::<i32>().ok()?),
        None => (text, 0),
    };
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => (i, f),
        None => (mantissa, ""),
    };
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    if !int_part.chars().all(|c| c.is_ascii_digit())
        || !frac_part.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let digits = format!("{int_part}{frac_part}");
    let digits = digits.trim_start_matches('0');
    let mut num: i128 = if digits.is_empty() {
        0
    } else {
        digits.parse().ok()?
    };
    let scale10 = frac_part.len() as i32 - exp10;
    let mut den: i128 = 1;
    if scale10 >= 0 {
        den = 10i128.checked_pow(scale10 as u32)?;
    } else {
        num = num.checked_mul(10i128.checked_pow((-scale10) as u32)?)?;
    }
    if num == 0 {
        return Some((0, 1));
    }
    let g = gcd128(num.unsigned_abs(), den as u128) as i128;
    Some((num / g, den / g))
}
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
