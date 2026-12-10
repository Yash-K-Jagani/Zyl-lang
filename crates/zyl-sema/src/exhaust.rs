//! Match exhaustiveness (R11) and arm overlap.
//!
//! Scope is deliberately small: enums (including `bool` and the prelude
//! `Option`/`Result`), tuples whose components are covered, and
//! wildcard/binding coverage for everything else. No integer-interval
//! analysis (Phase 8). Guards never count toward coverage.

use std::collections::HashSet;

use zyl_lexer::TokenKind;
use zyl_parser::{Element, NodeId, NodeKind};

use crate::check::Checker;
use crate::intern::TyId;
use crate::module::ModuleId;
use crate::pat::ArmInfo;
use crate::syntax;
use crate::ty::Ty;

impl<'g> Checker<'g> {
    pub fn check_match_arms(
        &mut self,
        module: ModuleId,
        match_node: NodeId,
        scrutinee_ty: TyId,
        arms: &[ArmInfo],
    ) {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        // Ergonomic matching: `&Enum` scrutinees cover like `Enum`.
        let scrutinee_ty = match self.interner.get(scrutinee_ty).clone() {
            Ty::Ref { inner, .. } => inner,
            _ => scrutinee_ty,
        };
        let mut covered_variants: HashSet<usize> = HashSet::new();
        let mut covered_literals: HashSet<String> = HashSet::new();
        let mut covered_bool: HashSet<bool> = HashSet::new();
        let mut wildcard_seen = false;
        let mut any_covering_arm = false;
        let mut full_cover = false;

        let scrut_adt = match self.interner.get(scrutinee_ty).clone() {
            Ty::Adt(id, _) => Some(id),
            _ => None,
        };
        let is_bool = matches!(self.interner.get(scrutinee_ty), Ty::Bool);

        for arm in arms {
            let pattern_span = tree.span(arm.pattern);
            if wildcard_seen && !arm.has_guard {
                self.diagnostics.push(
                    zyl_common::Diagnostic::error(
                        "E8003",
                        "unreachable arm".to_string(),
                        pattern_span,
                    )
                    .with_primary_label("already covered by an earlier arm")
                    .with_help("remove this arm, or move the wildcard last"),
                );
                continue;
            }
            if arm.has_guard {
                continue;
            }

            let cover = classify_pattern(self, module, arm.pattern, scrutinee_ty);
            match cover {
                CoverKind::Wildcard => {
                    if scrut_adt.is_some() || is_bool {
                        self.warn(
                            "E8005",
                            "`_` arm hides future variants".to_string(),
                            pattern_span,
                        );
                    }
                    wildcard_seen = true;
                    any_covering_arm = true;
                }
                CoverKind::Binding => {
                    wildcard_seen = true;
                    any_covering_arm = true;
                }
                CoverKind::Variant(index, adt) => {
                    let _ = scrut_adt;
                    if !covered_variants.insert(index) {
                        let variant_name = self.adts[adt.0 as usize].variants[index].name.clone();
                        self.diagnostics.push(
                            zyl_common::Diagnostic::error(
                                "E8002",
                                format!("overlapping arm for variant `{variant_name}`"),
                                pattern_span,
                            )
                            .with_primary_label("already matched above"),
                        );
                    }
                    any_covering_arm = true;
                }
                CoverKind::BoolLit(value) => {
                    if !covered_bool.insert(value) {
                        self.diagnostics.push(
                            zyl_common::Diagnostic::error(
                                "E8002",
                                format!("overlapping arm for `{value}`"),
                                pattern_span,
                            )
                            .with_primary_label("already matched above"),
                        );
                    }
                    any_covering_arm = true;
                }
                CoverKind::Literal(key) => {
                    if !covered_literals.insert(key) {
                        self.diagnostics.push(
                            zyl_common::Diagnostic::error(
                                "E8002",
                                "overlapping literal arm".to_string(),
                                pattern_span,
                            )
                            .with_primary_label("already matched above"),
                        );
                    }
                }
                CoverKind::TupleRecursive => {
                    any_covering_arm = true;
                    full_cover = true;
                }
                CoverKind::Other => {}
            }
            let _ = source;
        }

        // Exhaustiveness.
        let exhaustive = if wildcard_seen || any_covering_arm && scrut_adt.is_none() && !is_bool {
            // For non-enum types only a wildcard/binding covers (handled by
            // wildcard_seen); `any_covering_arm` from tuple recursion is
            // checked separately below.
            wildcard_seen
        } else {
            false
        };
        let exhaustive = exhaustive
            || full_cover
            || (is_bool && covered_bool.len() >= 2)
            || (scrut_adt.is_some_and(|adt| {
                let total = self.adts[adt.0 as usize].variants.len();
                total > 0 && covered_variants.len() >= total
            }))
            || tuple_exhaustive(self, module, scrutinee_ty, arms);

        if !exhaustive {
            let message =
                missing_message(self, module, scrutinee_ty, &covered_variants, &covered_bool);
            self.diagnostics.push(
                zyl_common::Diagnostic::error("E8001", message, tree.span(match_node))
                    .with_primary_label("non-exhaustive match")
                    .with_help("add an arm for each missing case, or a `_` arm"),
            );
        }
    }
}

fn missing_message(
    checker: &Checker,
    _module: ModuleId,
    scrutinee_ty: TyId,
    covered_variants: &HashSet<usize>,
    covered_bool: &HashSet<bool>,
) -> String {
    match checker.interner.get(scrutinee_ty).clone() {
        Ty::Adt(id, _) => {
            let missing: Vec<String> = checker.adts[id.0 as usize]
                .variants
                .iter()
                .enumerate()
                .filter(|(index, _)| !covered_variants.contains(index))
                .map(|(_, variant)| format!("`{}::{}`", checker.adt_name(id), variant.name))
                .collect();
            if missing.is_empty() {
                "non-exhaustive match".to_string()
            } else {
                format!("non-exhaustive match: missing {}", missing.join(", "))
            }
        }
        Ty::Bool => {
            let mut missing = Vec::new();
            if !covered_bool.contains(&true) {
                missing.push("`true`");
            }
            if !covered_bool.contains(&false) {
                missing.push("`false`");
            }
            format!("non-exhaustive match: missing {}", missing.join(", "))
        }
        Ty::Never | Ty::Error => "non-exhaustive match".to_string(),
        _ => "non-exhaustive match: add a `_` arm".to_string(),
    }
}

/// Classification replicated here to keep exhaust self-contained (the enum
/// is local; see classify_pattern).
enum CoverKind {
    Wildcard,
    Binding,
    Variant(usize, crate::ty::AdtId),
    BoolLit(bool),
    Literal(String),
    TupleRecursive,
    Other,
}

fn classify_pattern(
    checker: &Checker,
    module: ModuleId,
    pattern: NodeId,
    scrutinee_ty: TyId,
) -> CoverKind {
    let tree = checker.tree_of(module);
    match tree.kind(pattern) {
        NodeKind::WildcardPattern => CoverKind::Wildcard,
        NodeKind::BindingPattern => {
            // `p @ sub` covers only what `sub` covers; a bare binding
            // covers everything.
            match syntax::child_nodes(tree, pattern).first() {
                Some(sub) => classify_pattern(checker, module, *sub, scrutinee_ty),
                None => CoverKind::Binding,
            }
        }
        NodeKind::OrPattern => {
            // Covers if any alternative is a wildcard/binding, or all
            // alternatives together cover (keep simple: any wildcard wins).
            if let Some(child) = syntax::child_nodes(tree, pattern).into_iter().next() {
                match classify_pattern(checker, module, child, scrutinee_ty) {
                    CoverKind::Wildcard | CoverKind::Binding => return CoverKind::Wildcard,
                    other => return other,
                }
            }
            CoverKind::Other
        }
        NodeKind::LiteralPattern => {
            let source = checker.source_of(module);
            let mut text = String::new();
            let mut bool_value = None;
            for element in syntax::sig_children(tree, pattern) {
                if let Element::Token(t) = element {
                    let token = tree.token(t);
                    text.push_str(token.text(source));
                    if token.kind == TokenKind::Keyword(zyl_lexer::Keyword::True) {
                        bool_value = Some(true);
                    }
                    if token.kind == TokenKind::Keyword(zyl_lexer::Keyword::False) {
                        bool_value = Some(false);
                    }
                }
            }
            if let Some(value) = bool_value {
                CoverKind::BoolLit(value)
            } else {
                CoverKind::Literal(text)
            }
        }
        NodeKind::RangePattern => CoverKind::Other,
        NodeKind::TuplePattern => {
            if pattern_covers_tuple(checker, module, pattern, scrutinee_ty) {
                CoverKind::TupleRecursive
            } else {
                CoverKind::Other
            }
        }
        NodeKind::Pattern | NodeKind::PathExpr => {
            // Variant path?
            let path_node = if tree.kind(pattern) == NodeKind::Pattern {
                syntax::first_child_of_kind(tree, pattern, NodeKind::PathExpr).unwrap_or(pattern)
            } else {
                pattern
            };
            let source = checker.source_of(module);
            let segments: Vec<String> = syntax::path_segments(tree, source, path_node)
                .into_iter()
                .map(|(text, _, _)| text)
                .collect();
            if let Ty::Adt(adt, _) = checker.interner.get(scrutinee_ty).clone() {
                if let Some(variant_name) = segments.last()
                    && let Some(index) = checker.adts[adt.0 as usize]
                        .variants
                        .iter()
                        .position(|variant| variant.name == *variant_name)
                {
                    return CoverKind::Variant(index, adt);
                }
                // Struct patterns: `..` rest, or naming every field, covers.
                if checker.adts[adt.0 as usize].kind == crate::check::AdtKind::Struct {
                    let has_rest = tree.children(pattern).iter().any(|element| {
                        matches!(element, Element::Token(t) if tree.token(*t).kind == TokenKind::DotDot)
                    });
                    if has_rest {
                        return CoverKind::TupleRecursive;
                    }
                    let mut named: Vec<String> = Vec::new();
                    for child in syntax::child_nodes_of_kind(tree, pattern, NodeKind::FieldInit) {
                        for element in syntax::sig_children(tree, child) {
                            if let Element::Token(t) = element
                                && tree.token(t).kind == TokenKind::Ident
                            {
                                named.push(
                                    tree.token(t).text(checker.source_of(module)).to_string(),
                                );
                                break;
                            }
                        }
                    }
                    let all_fields = checker.adts[adt.0 as usize]
                        .fields
                        .iter()
                        .all(|field| named.contains(&field.name));
                    if all_fields && !named.is_empty() {
                        return CoverKind::TupleRecursive;
                    }
                }
            }
            CoverKind::Other
        }
        _ => CoverKind::Other,
    }
}

fn pattern_covers_tuple(
    checker: &Checker,
    module: ModuleId,
    pattern: NodeId,
    scrutinee_ty: TyId,
) -> bool {
    let tree = checker.tree_of(module);
    let Ty::Tuple(elems) = checker.interner.get(scrutinee_ty).clone() else {
        return false;
    };
    let children = syntax::child_nodes(tree, pattern);
    if children.len() != elems.len() {
        return false;
    }
    children.iter().zip(elems.iter()).all(|(child, elem_ty)| {
        matches!(
            classify_pattern(checker, module, *child, *elem_ty),
            CoverKind::Wildcard | CoverKind::Binding | CoverKind::TupleRecursive
        )
    })
}

fn tuple_exhaustive(
    checker: &Checker,
    module: ModuleId,
    scrutinee_ty: TyId,
    arms: &[ArmInfo],
) -> bool {
    if !matches!(checker.interner.get(scrutinee_ty), Ty::Tuple(_)) {
        return false;
    }
    arms.iter().any(|arm| {
        !arm.has_guard
            && matches!(
                classify_pattern(checker, module, arm.pattern, scrutinee_ty),
                CoverKind::Wildcard | CoverKind::Binding | CoverKind::TupleRecursive
            )
    })
}
