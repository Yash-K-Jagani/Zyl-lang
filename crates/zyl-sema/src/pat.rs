//! Pattern checking: a pattern is checked against the scrutinee type,
//! bindings enter the arm's scope, and mismatches are `E8004` (or the
//! literal-range `E2001`). Exhaustiveness itself is `exhaust.rs`.

use zyl_common::Span;
use zyl_lexer::TokenKind;
use zyl_parser::{Element, NodeId, NodeKind};

use crate::check::{Binding, Checker, Env, PayloadTy};
use crate::intern::TyId;
use crate::module::ModuleId;
use crate::syntax;
use crate::ty::Ty;

pub struct ArmInfo {
    pub pattern: NodeId,
    pub has_guard: bool,
}

impl<'g> Checker<'g> {
    /// Check `pattern` against `ty`, binding names in `env`'s top scope.
    pub fn check_pattern(&mut self, module: ModuleId, pattern: NodeId, ty: TyId, env: &mut Env) {
        self.check_pattern_inner(module, pattern, ty, env, false, false);
    }

    /// Ergonomic matching: against a `&T` scrutinee (and no explicit
    /// `&` pattern), payload bindings become references (`by_ref`),
    /// mirroring MIR's payload places.
    fn check_pattern_inner(
        &mut self,
        module: ModuleId,
        pattern: NodeId,
        ty: TyId,
        env: &mut Env,
        by_ref: bool,
        by_ref_mutable: bool,
    ) {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        if !by_ref
            && let Ty::Ref { mutable, inner } = self.interner.get(ty).clone()
            && !(tree.kind(pattern) == NodeKind::Pattern
                && syntax::has_direct_token(tree, pattern, TokenKind::Amp))
        {
            self.check_pattern_inner(module, pattern, inner, env, true, mutable);
            return;
        }
        match tree.kind(pattern) {
            NodeKind::OrPattern => {
                // Each alternative binds independently; keep the first
                // alternative's bindings.
                let alternatives = syntax::child_nodes(tree, pattern);
                for (index, alternative) in alternatives.iter().enumerate() {
                    if index == 0 {
                        self.check_pattern_inner(
                            module,
                            *alternative,
                            ty,
                            env,
                            by_ref,
                            by_ref_mutable,
                        );
                    } else {
                        env.push_scope();
                        self.check_pattern_inner(
                            module,
                            *alternative,
                            ty,
                            env,
                            by_ref,
                            by_ref_mutable,
                        );
                        env.pop_scope();
                    }
                }
            }
            NodeKind::WildcardPattern => {}
            NodeKind::BindingPattern => {
                let mut name: Option<(String, Span)> = None;
                let mut subpattern: Option<NodeId> = None;
                let mut after_at = false;
                for element in syntax::sig_children(tree, pattern) {
                    match element {
                        Element::Token(t) => {
                            let token = tree.token(t);
                            if token.kind == TokenKind::At {
                                after_at = true;
                            } else if token.kind == TokenKind::Ident && name.is_none() && !after_at
                            {
                                name = Some((token.text(source).to_string(), token.span));
                            }
                        }
                        Element::Node(child) => subpattern = Some(child),
                    }
                }
                if let Some(sub) = subpattern {
                    // `name @ subpattern`
                    self.check_pattern_inner(module, sub, ty, env, by_ref, by_ref_mutable);
                    let _ = after_at;
                }
                if let Some((name, span)) = name {
                    let bind_ty = if by_ref && !matches!(self.interner.get(ty), Ty::Ref { .. }) {
                        self.interner.intern(Ty::Ref {
                            mutable: by_ref_mutable,
                            inner: ty,
                        })
                    } else {
                        ty
                    };
                    self.bind_pattern_name(env, name, span, bind_ty);
                }
            }
            NodeKind::LiteralPattern => {
                self.check_literal_pattern(module, pattern, ty);
            }
            NodeKind::RangePattern => {
                self.check_range_pattern(module, pattern, ty);
            }
            NodeKind::TuplePattern => {
                self.check_tuple_pattern(module, pattern, ty, env, by_ref, by_ref_mutable);
            }
            NodeKind::Pattern => {
                // Path pattern with payload, or an `&` pattern wrapper.
                if syntax::has_direct_token(tree, pattern, TokenKind::Amp) {
                    let inner = match self.interner.get(ty).clone() {
                        Ty::Ref { inner, .. } => inner,
                        _ => ty,
                    };
                    if let Some(child) = syntax::child_nodes(tree, pattern).last() {
                        self.check_pattern_inner(module, *child, inner, env, false, false);
                    }
                    return;
                }
                self.check_path_pattern(module, pattern, ty, env, by_ref, by_ref_mutable);
            }
            NodeKind::PathExpr => {
                self.check_path_pattern(module, pattern, ty, env, by_ref, by_ref_mutable);
            }
            _ => {
                // Struct patterns and others arrive as Pattern/PathExpr
                // above; anything else is treated permissively.
                let _ = ty;
            }
        }
    }

    fn bind_pattern_name(&mut self, env: &mut Env, name: String, span: Span, ty: TyId) {
        if name == "_" {
            return;
        }
        if let Some(existing) = env.in_current_scope(&name) {
            let first_span = existing.span;
            self.diagnostics.push(
                zyl_common::Diagnostic::error(
                    "E1006",
                    format!("`{name}` is already defined in this block"),
                    span,
                )
                .with_primary_label("duplicate binding")
                .with_secondary(first_span, "first defined here")
                .with_help("rename one binding, or move it to a nested block"),
            );
        }
        env.bind(
            &name,
            Binding {
                ty,
                span,
                mutable: false,
            },
        );
    }

    /// Bind a let/parameter name, with the same-scope shadowing rule (R6).
    pub fn bind_name(&mut self, env: &mut Env, name: &str, span: Span, ty: TyId, mutable: bool) {
        if name == "_" {
            return;
        }
        if let Some(existing) = env.in_current_scope(name) {
            let first_span = existing.span;
            self.diagnostics.push(
                zyl_common::Diagnostic::error(
                    "E1006",
                    format!("`{name}` is already defined in this block"),
                    span,
                )
                .with_primary_label("shadowing in the same block")
                .with_secondary(first_span, "first defined here")
                .with_help("rename one binding, or move it to a nested block"),
            );
        }
        env.bind(name, Binding { ty, span, mutable });
    }

    fn check_literal_pattern(&mut self, module: ModuleId, pattern: NodeId, ty: TyId) {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let mut matched = false;
        for element in syntax::sig_children(tree, pattern) {
            if let Element::Token(t) = element {
                let token = tree.token(t);
                match token.kind {
                    TokenKind::Int => {
                        matched = true;
                        if let Some(value) = zyl_lexer::literal::parse_int(token.text(source)) {
                            if self.interner.get(ty).int_range().is_some() {
                                self.check_int_range(value, None, token.span, ty);
                            } else if !self.is_error_ty(ty) {
                                self.pattern_mismatch(token.span, ty, "integer literal");
                            }
                        }
                    }
                    TokenKind::Float => {
                        matched = true;
                        if !self.interner.get(ty).is_float() && !self.is_error_ty(ty) {
                            self.pattern_mismatch(token.span, ty, "float literal");
                        }
                    }
                    TokenKind::Char => {
                        matched = true;
                        if !matches!(self.interner.get(ty), Ty::Char) && !self.is_error_ty(ty) {
                            self.pattern_mismatch(token.span, ty, "character literal");
                        }
                    }
                    TokenKind::Str | TokenKind::RawStr => {
                        matched = true;
                        if !matches!(self.interner.get(ty), Ty::Str | Ty::String | Ty::Ref { .. })
                            && !self.is_error_ty(ty)
                        {
                            self.pattern_mismatch(token.span, ty, "string literal");
                        }
                    }
                    TokenKind::Keyword(zyl_lexer::Keyword::True | zyl_lexer::Keyword::False) => {
                        matched = true;
                        if !matches!(self.interner.get(ty), Ty::Bool) && !self.is_error_ty(ty) {
                            self.pattern_mismatch(token.span, ty, "boolean literal");
                        }
                    }
                    TokenKind::Minus => {}
                    _ => {}
                }
            }
        }
        if !matched {
            // e.g. a negative literal whose number token was malformed;
            // the lexer already reported that.
            let _ = matched;
        }
    }

    fn check_range_pattern(&mut self, module: ModuleId, pattern: NodeId, ty: TyId) {
        let tree = self.tree_of(module);
        if !(self.interner.get(ty).is_integral() || matches!(self.interner.get(ty), Ty::Char))
            && !self.is_error_ty(ty)
        {
            self.pattern_mismatch(tree.span(pattern), ty, "range pattern");
            return;
        }
        for child in syntax::child_nodes(tree, pattern) {
            self.check_pattern(module, child, ty, &mut Env::new(ty, None));
        }
    }

    fn check_tuple_pattern(
        &mut self,
        module: ModuleId,
        pattern: NodeId,
        ty: TyId,
        env: &mut Env,
        by_ref: bool,
        by_ref_mutable: bool,
    ) {
        let tree = self.tree_of(module);
        let children = syntax::child_nodes(tree, pattern);
        match self.interner.get(ty).clone() {
            Ty::Tuple(elems) => {
                if children.len() != elems.len() {
                    self.diagnostics.push(
                        zyl_common::Diagnostic::error(
                            "E8004",
                            format!(
                                "tuple pattern has {} fields, expected {}",
                                children.len(),
                                elems.len()
                            ),
                            tree.span(pattern),
                        )
                        .with_primary_label("arity mismatch"),
                    );
                    return;
                }
                for (child, elem_ty) in children.iter().zip(elems.iter()) {
                    self.check_pattern_inner(module, *child, *elem_ty, env, by_ref, by_ref_mutable);
                }
            }
            Ty::Unit => {
                if !children.is_empty() {
                    self.pattern_mismatch(tree.span(pattern), ty, "tuple pattern");
                }
            }
            Ty::Array(elem, _) | Ty::Slice(elem) => {
                for child in &children {
                    self.check_pattern_inner(module, *child, elem, env, by_ref, by_ref_mutable);
                }
            }
            _ => {
                if !self.is_error_ty(ty) {
                    self.pattern_mismatch(tree.span(pattern), ty, "tuple pattern");
                }
            }
        }
    }

    fn check_path_pattern(
        &mut self,
        module: ModuleId,
        pattern: NodeId,
        ty: TyId,
        env: &mut Env,
        by_ref: bool,
        by_ref_mutable: bool,
    ) {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        // Find the path node: for `Pattern` wrappers it is the PathExpr
        // child; for a bare PathExpr pattern it is the node itself.
        let path_node = if tree.kind(pattern) == NodeKind::Pattern {
            syntax::first_child_of_kind(tree, pattern, NodeKind::PathExpr).unwrap_or(pattern)
        } else {
            pattern
        };
        let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, path_node)
            .into_iter()
            .map(|(text, span, _)| (text, span))
            .collect();
        let span = segments
            .first()
            .map(|(_, span)| *span)
            .unwrap_or_else(|| tree.span(pattern));

        // `pattern` wrapper may carry payload children after the path.
        let payload_nodes: Vec<NodeId> = if tree.kind(pattern) == NodeKind::Pattern {
            syntax::child_nodes(tree, pattern)
                .into_iter()
                .filter(|child| *child != path_node)
                .collect()
        } else {
            Vec::new()
        };
        let wrapper_has_parens = tree.kind(pattern) == NodeKind::Pattern
            && payload_nodes
                .iter()
                .any(|child| tree.kind(*child) != NodeKind::FieldInit);
        let wrapper_has_braces = tree.kind(pattern) == NodeKind::Pattern
            && payload_nodes
                .iter()
                .any(|child| tree.kind(*child) == NodeKind::FieldInit);
        let _ = wrapper_has_parens;

        let saved_module = self.current_module;
        self.current_module = module;
        let resolved = self.resolve_path(module, &segments, true);
        self.current_module = saved_module;

        match resolved {
            Some(crate::resolve::Resolved::Variant { adt, index }) => {
                let expected_ty = self
                    .interner
                    .intern(Ty::Adt(adt, generic_args_or_error(self, ty, adt)));
                if !self.types_equal(expected_ty, ty) && !self.is_error_ty(ty) {
                    self.pattern_mismatch(span, ty, "variant pattern");
                }
                let variant = self.adts[adt.0 as usize].variants[index].clone();
                if wrapper_has_braces {
                    // Struct-style variant: fields are FieldInit nodes.
                    for field_node in &payload_nodes {
                        self.check_named_field_pattern(
                            module,
                            *field_node,
                            adt,
                            &variant.fields,
                            env,
                            by_ref,
                            by_ref_mutable,
                        );
                    }
                } else {
                    let field_tys = instantiate_payloads(self, &variant.fields, ty, adt);
                    if payload_nodes.len() != field_tys.len() && !payload_nodes.is_empty() {
                        self.diagnostics.push(
                            zyl_common::Diagnostic::error(
                                "E8004",
                                format!(
                                    "variant `{}` takes {} fields, pattern has {}",
                                    variant.name,
                                    field_tys.len(),
                                    payload_nodes.len()
                                ),
                                tree.span(pattern),
                            )
                            .with_primary_label("arity mismatch"),
                        );
                    }
                    for (child, field_ty) in payload_nodes.iter().zip(field_tys.iter()) {
                        self.check_pattern_inner(
                            module,
                            *child,
                            *field_ty,
                            env,
                            by_ref,
                            by_ref_mutable,
                        );
                    }
                }
            }
            Some(crate::resolve::Resolved::Adt(id)) => {
                // Struct pattern with bare path (`Rect { .. }` payloads are
                // FieldInit children of the wrapper).
                let expected_ty = self
                    .interner
                    .intern(Ty::Adt(id, generic_args_or_error(self, ty, id)));
                if !self.types_equal(expected_ty, ty) && !self.is_error_ty(ty) {
                    self.pattern_mismatch(span, ty, "struct pattern");
                }
                let fields = self.adts[id.0 as usize].fields.clone();
                for field_node in &payload_nodes {
                    self.check_named_field_pattern(
                        module,
                        *field_node,
                        id,
                        &fields,
                        env,
                        by_ref,
                        by_ref_mutable,
                    );
                }
                let _ = adt_unused(id);
            }
            Some(crate::resolve::Resolved::Const(id)) => {
                let const_ty = self.consts[id].ty.unwrap_or_else(|| self.error_ty());
                if !self.types_equal(const_ty, ty) && !self.is_error_ty(ty) {
                    self.pattern_mismatch(span, ty, "constant pattern");
                }
            }
            _ => {
                // Unknown already reported by resolution.
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_named_field_pattern(
        &mut self,
        module: ModuleId,
        field_node: NodeId,
        _adt: crate::ty::AdtId,
        fields: &[crate::check::FieldDef],
        env: &mut Env,
        by_ref: bool,
        by_ref_mutable: bool,
    ) {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let (name, name_span) = first_ident_token_pub(tree, source, field_node)
            .unwrap_or_else(|| (String::new(), tree.span(field_node)));
        let Some(field) = fields.iter().find(|field| field.name == name) else {
            self.diagnostics.push(
                zyl_common::Diagnostic::error(
                    "E2011",
                    format!("no field named `{name}`"),
                    name_span,
                )
                .with_primary_label("unknown field"),
            );
            return;
        };
        let field_ty = field.ty;
        let subpatterns = syntax::child_nodes(tree, field_node);
        if let Some(sub) = subpatterns.first() {
            self.check_pattern_inner(module, *sub, field_ty, env, by_ref, by_ref_mutable);
        } else if !name.is_empty() {
            // Shorthand `Rect { w }` binds `w` (by ref under `&`).
            let bind_ty = if by_ref && !matches!(self.interner.get(field_ty), Ty::Ref { .. }) {
                self.interner.intern(Ty::Ref {
                    mutable: by_ref_mutable,
                    inner: field_ty,
                })
            } else {
                field_ty
            };
            self.bind_pattern_name(env, name, name_span, bind_ty);
        }
    }

    pub fn pattern_mismatch(&mut self, span: Span, ty: TyId, what: &str) {
        let ty_name = self.ty_name(ty);
        self.diagnostics.push(
            zyl_common::Diagnostic::error(
                "E8004",
                format!("{what} does not match type `{ty_name}`"),
                span,
            )
            .with_primary_label("pattern mismatch"),
        );
    }
}

fn adt_unused(id: crate::ty::AdtId) -> crate::ty::AdtId {
    id
}

fn first_ident_token_pub(
    tree: &zyl_parser::Tree,
    source: &str,
    node: NodeId,
) -> Option<(String, Span)> {
    for element in syntax::sig_children(tree, node) {
        if let Element::Token(t) = element {
            let token = tree.token(t);
            if token.kind == TokenKind::Ident {
                return Some((token.text(source).to_string(), token.span));
            }
        }
    }
    None
}

/// Generic arguments to use when instantiating an adt pattern against a
/// scrutinee type: reuse the scrutinee's args when it is the same adt.
pub fn generic_args_or_error(checker: &Checker, ty: TyId, adt: crate::ty::AdtId) -> Vec<TyId> {
    match checker.interner.get(ty) {
        Ty::Adt(id, args) if *id == adt => args.clone(),
        _ => vec![checker.error_ty(); checker.adts[adt.0 as usize].generic_params],
    }
}

/// Payload types of a variant instantiated against scrutinee/callee type.
pub fn instantiate_payloads(
    checker: &mut Checker,
    fields: &[crate::check::FieldDef],
    whole_ty: TyId,
    adt: crate::ty::AdtId,
) -> Vec<TyId> {
    let args = generic_args_or_error(checker, whole_ty, adt);
    fields
        .iter()
        .map(|field| match &field.payload {
            Some(PayloadTy::Generic(index)) => {
                args.get(*index).copied().unwrap_or(checker.error_ty())
            }
            Some(PayloadTy::Concrete(ty)) => *ty,
            None => field.ty,
        })
        .collect()
}
