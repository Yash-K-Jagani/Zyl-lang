//! Expression checking: bidirectional (infer + check against expected),
//! with inference strictly local to one function body.

use zyl_common::{Diagnostic, Span};
use zyl_lexer::{Keyword, TokenKind};
use zyl_parser::{Element, NodeId, NodeKind};

use crate::check::{Checker, Env, LoopFrame, MethodLookup, ParamKind};
use crate::intern::TyId;
use crate::module::ModuleId;
use crate::pat::ArmInfo;
use crate::resolve::Resolved;
use crate::syntax;
use crate::ty::{AdtId, Ty};
use zyl_parser::prec;

/// Verdict for one `@level(prove)` obligation.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ContractVerdict {
    Proved,
    /// The solver proved the negation: a genuinely false obligation.
    Disproved,
    /// Outside the decidable fragment, or out of fuel: runtime-checked.
    Outside,
}

fn contract_verdict(hyps: &[zyl_verify::Prop], goal: Option<&zyl_verify::Prop>) -> ContractVerdict {
    match goal {
        None => ContractVerdict::Outside,
        Some(goal) => match zyl_verify::prove(hyps, goal) {
            zyl_verify::Outcome::Proved => ContractVerdict::Proved,
            zyl_verify::Outcome::Disproved => ContractVerdict::Disproved,
            zyl_verify::Outcome::Unknown => ContractVerdict::Outside,
        },
    }
}

/// Binding names introduced by patterns anywhere under `node`
/// (single-segment path names inside `Pattern` subtrees).
fn collect_pattern_names(
    tree: &zyl_parser::Tree,
    source: &str,
    node: NodeId,
    out: &mut std::collections::HashSet<String>,
) {
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        if tree.kind(current) == NodeKind::BindingPattern {
            for element in syntax::sig_children(tree, current) {
                if let Element::Token(t) = element {
                    let token = tree.token(t);
                    if token.kind == TokenKind::Ident {
                        out.insert(token.text(source).to_string());
                    }
                }
            }
            continue;
        }
        if tree.kind(current) == NodeKind::Pattern {
            let mut inner = vec![current];
            while let Some(p) = inner.pop() {
                if tree.kind(p) == NodeKind::PathExpr
                    && let Some((name, _, _)) = syntax::path_segments(tree, source, p).first()
                    && syntax::path_segments(tree, source, p).len() == 1
                {
                    out.insert(name.clone());
                }
                inner.extend(syntax::child_nodes(tree, p));
            }
            continue;
        }
        stack.extend(syntax::child_nodes(tree, current));
    }
}

/// Root name of a place expression (`*p`, `p[i]`, `p.field` → `p`).
fn pure_root_name(tree: &zyl_parser::Tree, source: &str, node: NodeId) -> Option<String> {
    let mut current = node;
    loop {
        match tree.kind(current) {
            NodeKind::Unary | NodeKind::Paren | NodeKind::Index | NodeKind::FieldExpr => {
                current = syntax::child_nodes(tree, current).first().copied()?;
            }
            NodeKind::PathExpr => {
                return syntax::path_segments(tree, source, current)
                    .first()
                    .map(|(text, _, _)| text.clone());
            }
            _ => return None,
        }
    }
}

/// Variable names a proposition mentions (atoms `@text` also
/// contribute their leading identifier, so assigning `s` invalidates
/// a hypothesis over the atom `s.len()`).
fn prop_vars(prop: &zyl_verify::Prop) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    fn lin_vars(lin: &zyl_verify::Lin, out: &mut std::collections::HashSet<String>) {
        for name in lin.terms.keys() {
            out.insert(name.clone());
            if let Some(rest) = name.strip_prefix('@') {
                let leading: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !leading.is_empty() {
                    out.insert(leading);
                }
            }
        }
    }
    match prop {
        zyl_verify::Prop::Const(_) => {}
        zyl_verify::Prop::And(a, b) | zyl_verify::Prop::Or(a, b) => {
            out.extend(prop_vars(a));
            out.extend(prop_vars(b));
        }
        zyl_verify::Prop::Not(inner) => out.extend(prop_vars(inner)),
        zyl_verify::Prop::Cmp(l, _, r) => {
            lin_vars(l, &mut out);
            lin_vars(r, &mut out);
        }
    }
    out
}

fn int_literal_value(tree: &zyl_parser::Tree, source: &str, node: NodeId) -> Option<i128> {
    if tree.kind(node) != NodeKind::Literal {
        return None;
    }
    let text = syntax::node_text_owned(tree, source, node);
    let value = zyl_lexer::literal::parse_int(text.trim())?;
    i128::try_from(value).ok()
}

fn is_nonzero_int_literal(tree: &zyl_parser::Tree, source: &str, node: NodeId) -> bool {
    int_literal_value(tree, source, node).is_some_and(|value| value != 0)
}

fn is_small_int_literal(tree: &zyl_parser::Tree, source: &str, node: NodeId, bound: i128) -> bool {
    int_literal_value(tree, source, node).is_some_and(|value| (0..bound).contains(&value))
}

impl<'g> Checker<'g> {
    pub fn check_bodies(&mut self) {
        // Constants.
        for index in 0..self.consts.len() {
            let (module, node, expected) = (
                self.consts[index].module,
                self.consts[index].node,
                self.consts[index].ty,
            );
            self.current_module = module;
            let Some(init) = self.expr_after_eq(module, node) else {
                continue;
            };
            let mut env = Env::new(self.error_ty(), None);
            let ty = self.infer_expr(module, init, &mut env, expected);
            if self.consts[index].ty.is_none() {
                self.consts[index].ty = Some(ty);
            }
        }
        // Functions and methods.
        for index in 0..self.fns.len() {
            let (module, node, ret, self_adt, params, impl_self_ty) = {
                let def = &self.fns[index];
                (
                    def.module,
                    def.node,
                    def.sig.ret,
                    def.self_adt,
                    def.sig.params.clone(),
                    def.impl_self_ty,
                )
            };
            self.current_module = module;
            let Some(block) =
                syntax::first_child_of_kind(self.tree_of(module), node, NodeKind::Block)
            else {
                continue;
            };
            if let Some(filter) = &self.body_filter
                && zyl_parser::fn_body_pair(self.tree_of(module), self.source_of(module), node)
                    .is_some_and(|pair| filter.contains(&pair))
            {
                continue;
            }
            self.current_fn = Some(index);
            self.current_self_ty = impl_self_ty;
            let mut env = Env::new(ret, self_adt);
            env.unsafe_depth = u32::from(self.fns[index].is_unsafe);
            for param in &params {
                if param.name.is_empty() || param.name == "_" {
                    continue;
                }
                let mutable = param.kind == ParamKind::SelfMutRef;
                self.bind_name(&mut env, &param.name, param.span, param.ty, mutable);
            }
            let scope_names = self.fn_scope_names(index);
            let saved_scope = std::mem::replace(&mut self.type_param_scope, scope_names);
            let saved_bounds =
                std::mem::replace(&mut self.current_bounds, self.fns[index].bounds.clone());
            let saved_trait = std::mem::replace(&mut self.current_trait, self.fns[index].trait_id);
            self.check_contracts(module, node, ret, &mut env);
            self.discharge_ensures(index, module, node);
            self.check_block(module, block, &mut env, Some(ret));
            self.check_pure(index, module, block);
            self.discharge_call_sites(index, module, block);
            self.type_param_scope = saved_scope;
            self.current_bounds = saved_bounds;
            self.current_trait = saved_trait;
        }
        self.current_fn = None;
        self.current_self_ty = None;
        self.current_module = self.graph.root;
    }

    /// Type-check a function's contract clauses. `requires` sees the
    /// parameters; `ensures` additionally binds `result` to the return
    /// type. Both must be `bool` (E6001). An unknown `@level` word is
    /// E6002. Runtime/static enforcement lives in MIR lowering.
    fn check_contracts(&mut self, module: ModuleId, node: NodeId, ret: TyId, env: &mut Env) {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        if let Some(word) = syntax::fn_level_raw(tree, source, node)
            && !matches!(word.as_str(), "check" | "strict" | "prove")
        {
            self.diagnostics.push(
                Diagnostic::error(
                    "E6002",
                    format!("unknown contract level `{word}`"),
                    tree.span(node),
                )
                .with_primary_label("use `check`, `strict` or `prove`")
                .with_help("write `@level(check)`, `@level(strict)` or `@level(prove)`"),
            );
        }
        for child in syntax::child_nodes(tree, node) {
            if tree.kind(child) != NodeKind::Contract {
                continue;
            }
            let mut kind_word: Option<String> = None;
            let mut expr: Option<NodeId> = None;
            for element in syntax::sig_children(tree, child) {
                match element {
                    Element::Token(t) if kind_word.is_none() => {
                        kind_word = Some(tree.token(t).text(source).to_string());
                    }
                    Element::Node(inner) if expr.is_none() => {
                        expr = Some(inner);
                    }
                    _ => {}
                }
            }
            let Some(expr) = expr else { continue };
            let is_ensures = kind_word.as_deref() == Some("ensures");
            if is_ensures {
                env.push_scope();
                let span = tree.span(expr);
                self.bind_name(env, "result", span, ret, false);
            }
            let ty = self.infer_expr(module, expr, env, None);
            if is_ensures {
                env.pop_scope();
            }
            let bool_ty = self.interner.prim(Ty::Bool);
            if !self.types_equal(ty, bool_ty)
                && !matches!(self.interner.get(ty), Ty::Error | Ty::Never)
            {
                let word = kind_word.as_deref().unwrap_or("contract");
                self.diagnostics.push(
                    Diagnostic::error(
                        "E6001",
                        format!(
                            "a `{word}` clause must be `bool`, found `{}`",
                            self.ty_name(ty)
                        ),
                        tree.span(expr),
                    )
                    .with_primary_label("contract clauses are propositions")
                    .with_help("compare values: `requires b != 0`"),
                );
            }
        }
    }

    /// `@level(prove)`: discharge this function's `ensures` clauses.
    /// `result` substitutes the tail expression when it translates
    /// linearly (atoms for `a / b` and friends); hypotheses are the
    /// function's own `requires`. A tail `if`/`else` is discharged
    /// branch-sensitively: each arm is proved under the branch
    /// condition (or its negation) added to the hypotheses.
    /// Failures are `E6004`.
    fn discharge_ensures(&mut self, fn_id: usize, module: ModuleId, node: NodeId) {
        if self.fns[fn_id].level < 2 {
            return;
        }
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let clauses = crate::prove::fn_clauses(self, fn_id);
        if !clauses.iter().any(|(_, word, _, _)| word == "ensures") {
            return;
        }
        let hyps = self.requires_hypotheses(fn_id);
        let name = self.fns[fn_id].name.clone();
        let body = syntax::first_child_of_kind(tree, node, NodeKind::Block).unwrap_or(node);
        let variants = self.ensures_variants(module, body, &hyps);
        for (index, word, expr, clause_module) in clauses {
            if word != "ensures" {
                continue;
            }
            // Every branch must prove; one disproved branch disproves
            // (its condition hypothesis is satisfiable by construction
            // of the branch), anything else stays runtime-checked.
            let mut combined = ContractVerdict::Proved;
            for (branch_hyps, subst) in &variants {
                let goal = crate::prove::translate_bool(self, clause_module, expr, subst);
                match contract_verdict(branch_hyps, goal.as_ref()) {
                    ContractVerdict::Proved => {}
                    ContractVerdict::Disproved => {
                        combined = ContractVerdict::Disproved;
                        break;
                    }
                    ContractVerdict::Outside => combined = ContractVerdict::Outside,
                }
            }
            match combined {
                ContractVerdict::Proved => {
                    self.proved_clauses.insert((fn_id, index));
                }
                verdict => {
                    let text = syntax::node_text_owned(tree, source, expr);
                    self.undischarged(
                        tree.span(expr),
                        &format!("`ensures {text}` of `{name}`"),
                        verdict,
                    );
                }
            }
        }
    }

    /// `(branch hypotheses, result substitution)` variants for a tail
    /// expression: plain expressions give one variant, `if`/`else`
    /// splits on the (translatable) condition, blocks recurse into
    /// their tail expression.
    fn ensures_variants(
        &self,
        module: ModuleId,
        expr: NodeId,
        hyps: &[zyl_verify::Prop],
    ) -> Vec<(Vec<zyl_verify::Prop>, crate::prove::Subst)> {
        let tree = self.tree_of(module);
        match tree.kind(expr) {
            NodeKind::Paren => match syntax::child_nodes(tree, expr).first().copied() {
                Some(inner) => self.ensures_variants(module, inner, hyps),
                None => vec![(hyps.to_vec(), crate::prove::Subst::new())],
            },
            NodeKind::Block => match self.tail_expr_of_block(module, expr) {
                Some(tail) => self.ensures_variants(module, tail, hyps),
                None => vec![(hyps.to_vec(), crate::prove::Subst::new())],
            },
            NodeKind::If => {
                let children = syntax::child_nodes(tree, expr);
                let branched = (|| {
                    let cond = *children.first()?;
                    let then_block = *children.get(1)?;
                    if tree.kind(then_block) != NodeKind::Block {
                        return None;
                    }
                    let cond_prop =
                        crate::prove::translate_bool(self, module, cond, &Default::default())?;
                    let then_tail = self.tail_expr_of_block(module, then_block)?;
                    let mut then_hyps = hyps.to_vec();
                    then_hyps.push(cond_prop.clone());
                    let mut out = self.ensures_variants(module, then_tail, &then_hyps);
                    match children.get(2).copied() {
                        Some(else_node) => {
                            let mut else_hyps = hyps.to_vec();
                            else_hyps.push(zyl_verify::Prop::Not(Box::new(cond_prop)));
                            out.extend(self.ensures_variants(module, else_node, &else_hyps));
                        }
                        None => return None,
                    }
                    Some(out)
                })();
                match branched {
                    Some(variants) => variants,
                    None => self.ensures_variants_plain(module, expr, hyps),
                }
            }
            NodeKind::Match => match self.match_ensures_variants(module, expr, hyps) {
                Some(variants) => variants,
                None => self.ensures_variants_plain(module, expr, hyps),
            },
            _ => self.ensures_variants_plain(module, expr, hyps),
        }
    }

    /// Branch-sensitive variants for a `match` tail over integer
    /// literal patterns (plus a catch-all): each arm is proved under
    /// `scrutinee == pattern` (and its guard), later arms additionally
    /// under the negation of every earlier arm's condition. Patterns
    /// outside that subset (ranges, variants, struct destructure)
    /// return `None` and the whole match stays a plain atom.
    fn match_ensures_variants(
        &self,
        module: ModuleId,
        expr: NodeId,
        hyps: &[zyl_verify::Prop],
    ) -> Option<Vec<(Vec<zyl_verify::Prop>, crate::prove::Subst)>> {
        let tree = self.tree_of(module);
        let children = syntax::child_nodes(tree, expr);
        let scrutinee = *children.first()?;
        let scrut = crate::prove::translate_lin(self, module, scrutinee, &Default::default())?;
        let mut excluded: Vec<zyl_verify::Prop> = Vec::new();
        let mut out = Vec::new();
        for arm in children.iter().skip(1) {
            let parts = syntax::child_nodes(tree, *arm);
            let pattern = *parts.first()?;
            let (guard, body) = match parts.len() {
                2 => (None, parts[1]),
                3 => (Some(parts[1]), parts[2]),
                _ => return None,
            };
            let pattern_eq = self.pattern_equality(module, pattern, &scrut);
            let mut arm_hyps = hyps.to_vec();
            match &pattern_eq {
                Some(eq) => arm_hyps.push(eq.clone()),
                None => {
                    if !excluded.is_empty() {
                        let mut negated = excluded[0].clone();
                        for earlier in &excluded[1..] {
                            negated =
                                zyl_verify::Prop::Or(Box::new(negated), Box::new(earlier.clone()));
                        }
                        arm_hyps.push(zyl_verify::Prop::Not(Box::new(negated)));
                    }
                }
            }
            if let Some(guard_node) = guard {
                let guard_prop =
                    crate::prove::translate_bool(self, module, guard_node, &Default::default())?;
                arm_hyps.push(guard_prop.clone());
                if let Some(eq) = &pattern_eq {
                    excluded.push(zyl_verify::Prop::And(
                        Box::new(eq.clone()),
                        Box::new(guard_prop),
                    ));
                }
            } else if let Some(eq) = &pattern_eq {
                excluded.push(eq.clone());
            }
            out.extend(self.ensures_variants(module, body, &arm_hyps));
        }
        if out.is_empty() { None } else { Some(out) }
    }

    /// `scrutinee == pattern` for literal integer patterns (including
    /// negative literals). `None` for every other pattern shape
    /// (catch-all, binding, variant, range, …): those arms get no
    /// equality hypothesis and do not exclude later arms, which only
    /// weakens later hypotheses — conservative, never unsound.
    fn pattern_equality(
        &self,
        module: ModuleId,
        pattern: NodeId,
        scrut: &zyl_verify::Lin,
    ) -> Option<zyl_verify::Prop> {
        let tree = self.tree_of(module);
        let lin = match tree.kind(pattern) {
            NodeKind::Literal => {
                crate::prove::translate_lin(self, module, pattern, &Default::default())?
            }
            NodeKind::Unary => {
                crate::prove::translate_lin(self, module, pattern, &Default::default())?
            }
            _ => return None,
        };
        Some(zyl_verify::Prop::Cmp(
            scrut.clone(),
            zyl_verify::CmpOp::Eq,
            lin,
        ))
    }

    fn ensures_variants_plain(
        &self,
        module: ModuleId,
        expr: NodeId,
        hyps: &[zyl_verify::Prop],
    ) -> Vec<(Vec<zyl_verify::Prop>, crate::prove::Subst)> {
        let mut subst = crate::prove::Subst::new();
        if let Some(lin) = crate::prove::translate_lin(self, module, expr, &Default::default()) {
            subst.insert("result".to_string(), lin);
        }
        vec![(hyps.to_vec(), subst)]
    }

    /// The tail expression node of a block (final expression statement
    /// without `;`), if any.
    fn tail_expr_of_block(&self, module: ModuleId, block: NodeId) -> Option<NodeId> {
        let tree = self.tree_of(module);
        let last = syntax::child_nodes(tree, block).last().copied()?;
        if tree.kind(last) == NodeKind::ExprStmt
            && !syntax::has_direct_token(tree, last, TokenKind::Semi)
        {
            syntax::child_nodes(tree, last).first().copied()
        } else {
            None
        }
    }

    /// This function's `requires` clauses as solver hypotheses.
    fn requires_hypotheses(&self, fn_id: usize) -> Vec<zyl_verify::Prop> {
        crate::prove::fn_clauses(self, fn_id)
            .into_iter()
            .filter(|(_, word, _, _)| word == "requires")
            .filter_map(|(_, _, expr, module)| {
                crate::prove::translate_bool(self, module, expr, &Default::default())
            })
            .collect()
    }

    fn undischarged(&mut self, span: Span, what: &str, verdict: ContractVerdict) {
        match verdict {
            ContractVerdict::Proved => {}
            ContractVerdict::Disproved => {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E6004",
                        format!("cannot discharge {what} at `@level(prove)`"),
                        span,
                    )
                    .with_primary_label("no proof in the decidable fragment")
                    .with_help(
                        "strengthen `requires`, add an `invariant`, or drop to `@level(strict)`",
                    ),
                );
            }
            // Outside the fragment (or the solver ran out of fuel): the
            // clause is not unproven, it stays a runtime check. The
            // warning severity makes the distinction visible in `--json`.
            ContractVerdict::Outside => {
                self.diagnostics.push(
                    Diagnostic::warning(
                        "E6005",
                        format!(
                            "{what} is outside the decidable fragment at `@level(prove)`; \
                             the clause stays runtime-checked"
                        ),
                        span,
                    )
                    .with_primary_label("runtime-checked, not proven")
                    .with_help(
                        "runtime-checked: simplify the clause into the decidable fragment \
                         (linear integer comparisons) to discharge it at `@level(prove)`",
                    ),
                );
            }
        }
    }

    /// `@pure`: a pure function is total and side-effect-free. Reject
    /// allocation, printing/IO, mutation through parameters, potential
    /// faults (indexing, division by a non-constant, overflowing
    /// arithmetic outside `unchecked`, `?`), unbounded loops, and calls
    /// to functions not themselves `@pure`. Findings are `E6006`.
    fn check_pure(&mut self, fn_id: usize, module: ModuleId, block: NodeId) {
        if !self.fns[fn_id].pure {
            return;
        }
        let name = self.fns[fn_id].name.clone();
        let params: Vec<String> = self.fns[fn_id]
            .sig
            .params
            .iter()
            .map(|param| param.name.clone())
            .collect();
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let mut stack: Vec<(NodeId, bool)> = vec![(block, false)];
        while let Some((node, unchecked)) = stack.pop() {
            let kind = tree.kind(node);
            let span = tree.span(node);
            let children = syntax::child_nodes(tree, node);
            match kind {
                NodeKind::UncheckedBlock => {
                    for child in children {
                        stack.push((child, true));
                    }
                    continue;
                }
                NodeKind::UnsafeBlock => {
                    self.pure_diag(
                        span,
                        &name,
                        "use `unsafe` (pure functions cannot perform unchecked operations)",
                    );
                }
                NodeKind::ArenaBlock => {
                    self.pure_diag(span, &name, "allocate in an `arena` block");
                }
                NodeKind::While | NodeKind::Loop => {
                    self.pure_diag(
                        span,
                        &name,
                        "use an unbounded loop (pure functions must terminate; `for` over a range or slice is fine)",
                    );
                }
                NodeKind::Index => {
                    self.pure_diag(span, &name, "index (bounds-checked indexing can fault)");
                }
                NodeKind::InterpolatedString => {
                    self.pure_diag(span, &name, "allocate an interpolated string");
                }
                NodeKind::Call => {
                    self.check_pure_call(fn_id, module, node, &name);
                }
                NodeKind::Binary => {
                    self.check_pure_binary(module, node, unchecked, &name, &params);
                }
                NodeKind::Unary => {
                    let negates = syntax::sig_children(tree, node).into_iter().any(|element| {
                        matches!(element, Element::Token(t) if tree.token(t).kind == TokenKind::Minus)
                    });
                    if negates && !unchecked {
                        self.pure_diag(
                            span,
                            &name,
                            "negate outside `unchecked` (negation can overflow)",
                        );
                    }
                }
                _ => {}
            }
            for child in children {
                stack.push((child, unchecked));
            }
        }
        let _ = source;
    }

    fn pure_diag(&mut self, span: Span, fn_name: &str, what: &str) {
        self.diagnostics.push(
            Diagnostic::error(
                "E6006",
                format!("`pure` function `{fn_name}` may not {what}"),
                span,
            )
            .with_primary_label("not pure")
            .with_help(
                "remove `@pure`, or rewrite without side effects, allocation, and possible faults",
            ),
        );
    }

    fn check_pure_call(&mut self, fn_id: usize, module: ModuleId, call: NodeId, fn_name: &str) {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let children = syntax::child_nodes(tree, call);
        let Some(callee) = children.first().copied() else {
            return;
        };
        let span = tree.span(call);
        // Method call: classify by method name.
        if tree.kind(callee) == NodeKind::FieldExpr {
            let field = syntax::sig_children(tree, callee)
                .into_iter()
                .rev()
                .find_map(|element| match element {
                    Element::Token(t) => Some(tree.token(t).text(source).to_string()),
                    Element::Node(_) => None,
                })
                .unwrap_or_default();
            let what = match field.as_str() {
                "print" | "println" | "eprint" | "eprintln" | "read_line" | "read_to_string"
                | "write" | "write_all" | "writeln" | "flush" | "open" | "create" => {
                    Some(format!("print or perform IO (call to `{field}`)"))
                }
                "new" | "push" | "insert" | "extend" | "append" | "push_str" | "reserve"
                | "grow" | "clear" | "collect" | "clone" | "to_owned" | "into_owned" => {
                    Some(format!("allocate (call to `{field}`)"))
                }
                "pop" | "remove" | "sort" | "dedup" | "retain" | "swap_remove" => {
                    Some(format!("mutate its receiver (call to `{field}`)"))
                }
                "spawn" | "join" | "send" | "recv" | "lock" | "unlock" => {
                    Some(format!("perform concurrent IO (call to `{field}`)"))
                }
                "unwrap" | "expect" | "panic" => Some(format!("fault (call to `{field}`)")),
                _ => None,
            };
            if let Some(what) = what {
                self.pure_diag(span, fn_name, &what);
            }
            return;
        }
        if tree.kind(callee) != NodeKind::PathExpr {
            return;
        }
        let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, callee)
            .into_iter()
            .map(|(text, span, _)| (text, span))
            .collect();
        if let Some(Resolved::Fn(id)) = self.resolve_path(module, &segments, false) {
            if id != fn_id && !self.fns[id].pure {
                let callee_name = self.fns[id].name.clone();
                self.pure_diag(
                    span,
                    fn_name,
                    &format!("call non-`pure` function `{callee_name}`"),
                );
            }
            return;
        }
        // Unresolved here (already diagnosed) or an alias/intrinsic:
        // fall back to the name classes.
        let last = segments.last().map(|(text, _)| text.as_str()).unwrap_or("");
        let what = match last {
            "print" | "println" | "eprint" | "eprintln" | "read_line" => {
                Some(format!("print or perform IO (call to `{last}`)"))
            }
            "panic" | "unwrap" | "expect" => Some(format!("fault (call to `{last}`)")),
            "spawn" => Some(format!("spawn threads (call to `{last}`)")),
            _ => None,
        };
        if let Some(what) = what {
            self.pure_diag(span, fn_name, &what);
        }
    }

    fn check_pure_binary(
        &mut self,
        module: ModuleId,
        node: NodeId,
        unchecked: bool,
        fn_name: &str,
        params: &[String],
    ) {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let children = syntax::child_nodes(tree, node);
        let span = tree.span(node);
        let ops: Vec<TokenKind> = syntax::sig_children(tree, node)
            .into_iter()
            .filter_map(|element| match element {
                Element::Token(t) => Some(tree.token(t).kind),
                Element::Node(_) => None,
            })
            .collect();
        if ops.contains(&TokenKind::Question) {
            self.pure_diag(span, fn_name, "use `?` (error propagation can fault)");
            return;
        }
        // Assignment through a parameter place mutates the caller.
        if ops.contains(&TokenKind::Eq)
            && let Some(lhs) = children.first().copied()
            && !matches!(tree.kind(lhs), NodeKind::PathExpr)
            && let Some(root) = pure_root_name(tree, source, lhs)
            && params.iter().any(|param| param == &root)
        {
            self.pure_diag(span, fn_name, &format!("mutate through parameter `{root}`"));
            return;
        }
        let is_arith = ops.iter().any(|op| {
            matches!(
                op,
                TokenKind::Plus
                    | TokenKind::Minus
                    | TokenKind::Star
                    | TokenKind::PlusEq
                    | TokenKind::MinusEq
                    | TokenKind::StarEq
            )
        });
        if is_arith && !unchecked {
            self.pure_diag(
                span,
                fn_name,
                "use overflowing arithmetic outside `unchecked` (checked arithmetic can fault)",
            );
            return;
        }
        if ops.iter().any(|op| {
            matches!(
                op,
                TokenKind::Slash | TokenKind::Percent | TokenKind::SlashEq | TokenKind::PercentEq
            )
        }) {
            let rhs_ok = children
                .get(1)
                .is_some_and(|rhs| is_nonzero_int_literal(tree, source, *rhs));
            if !rhs_ok {
                self.pure_diag(
                    span,
                    fn_name,
                    "divide or take a remainder by a non-constant (division can fault)",
                );
            }
            return;
        }
        if ops.iter().any(|op| {
            matches!(
                op,
                TokenKind::Shl | TokenKind::Shr | TokenKind::ShlEq | TokenKind::ShrEq
            )
        }) {
            let rhs_ok = children
                .get(1)
                .is_some_and(|rhs| is_small_int_literal(tree, source, *rhs, 128));
            if !rhs_ok {
                self.pure_diag(
                    span,
                    fn_name,
                    "shift by a non-constant (overshift can fault)",
                );
            }
        }
    }

    /// `@level(prove)`: walk the body and discharge every free-function
    /// call's `requires` obligations. Closure bodies are separate
    /// obligations. Hypotheses start as the function's `requires`
    /// and grow with `invariant` clauses as the walk passes them:
    /// an invariant only supports calls *after* its statement point
    /// (where its runtime check has run this iteration), and any
    /// assignment or `&mut` call argument mentioning a hypothesis
    /// variable invalidates that hypothesis (loop-carried facts).
    /// Block scoping restores the hypothesis set on exit.
    fn discharge_call_sites(&mut self, caller_id: usize, module: ModuleId, block: NodeId) {
        if self.fns[caller_id].level < 2 {
            return;
        }
        let mut hyps = self.requires_hypotheses(caller_id);
        self.discharge_walk(caller_id, module, block, &mut hyps);
    }

    fn discharge_walk(
        &mut self,
        caller_id: usize,
        module: ModuleId,
        node: NodeId,
        hyps: &mut Vec<zyl_verify::Prop>,
    ) {
        let tree = self.tree_of(module);
        let scoped = tree.kind(node) == NodeKind::Block;
        let saved = hyps.len();
        for child in syntax::child_nodes(tree, node) {
            match tree.kind(child) {
                NodeKind::Closure => {}
                NodeKind::Contract => {
                    if let Some(prop) = self.invariant_hypothesis(module, child) {
                        hyps.push(prop);
                    }
                }
                NodeKind::Call => {
                    self.discharge_one_call(caller_id, module, child, hyps);
                    self.discharge_walk(caller_id, module, child, hyps);
                    self.invalidate_after_call(module, child, hyps);
                }
                NodeKind::Block => {
                    self.discharge_walk(caller_id, module, child, hyps);
                }
                NodeKind::MatchArm => {
                    // Pattern bindings shadow outer variables of the
                    // same name (atoms are name-based): hypotheses
                    // over them do not apply inside the arm.
                    let mut names = std::collections::HashSet::new();
                    collect_pattern_names(tree, self.source_of(module), child, &mut names);
                    let saved_hyps = hyps.clone();
                    Self::invalidate_named(hyps, &names);
                    self.discharge_walk(caller_id, module, child, hyps);
                    *hyps = saved_hyps;
                }
                NodeKind::For => {
                    // The loop variable shadows any outer binding of
                    // the same name: hypotheses over it do not carry
                    // into the body (atoms are name-based).
                    let mut names = std::collections::HashSet::new();
                    collect_pattern_names(tree, self.source_of(module), child, &mut names);
                    let saved_hyps = hyps.clone();
                    Self::invalidate_named(hyps, &names);
                    // The iterable expression still sees outer facts.
                    self.discharge_walk(caller_id, module, child, hyps);
                    *hyps = saved_hyps;
                }
                _ => {
                    self.discharge_walk(caller_id, module, child, hyps);
                    self.invalidate_after_stmt(module, child, hyps);
                }
            }
        }
        if scoped {
            hyps.truncate(saved);
        }
    }

    /// The proposition of an `invariant` clause statement, or `None`
    /// for other clauses / clauses outside the fragment.
    fn invariant_hypothesis(&mut self, module: ModuleId, node: NodeId) -> Option<zyl_verify::Prop> {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let mut word: Option<String> = None;
        let mut expr: Option<NodeId> = None;
        for element in syntax::sig_children(tree, node) {
            match element {
                Element::Token(t) if word.is_none() => {
                    word = Some(tree.token(t).text(source).to_string());
                }
                Element::Node(inner) if expr.is_none() => expr = Some(inner),
                _ => {}
            }
        }
        if word.as_deref() != Some("invariant") {
            return None;
        }
        crate::prove::translate_bool(self, module, expr?, &Default::default())
    }

    /// Drop hypotheses mentioning any of `names` (they may no longer
    /// hold after an assignment or a mutating call).
    fn invalidate_named(
        hyps: &mut Vec<zyl_verify::Prop>,
        names: &std::collections::HashSet<String>,
    ) {
        if names.is_empty() {
            return;
        }
        hyps.retain(|prop| prop_vars(prop).is_disjoint(names));
    }

    /// After a statement subtree: assignments (`x = ...`, `x += ...`)
    /// and `let` bindings invalidate hypotheses over the names they
    /// (re)bind. Runs after the subtree's calls were discharged, so
    /// right-hand sides still saw the pre-assignment facts.
    fn invalidate_after_stmt(
        &mut self,
        module: ModuleId,
        node: NodeId,
        hyps: &mut Vec<zyl_verify::Prop>,
    ) {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let mut names = std::collections::HashSet::new();
        match tree.kind(node) {
            NodeKind::LetStmt => {
                collect_pattern_names(tree, source, node, &mut names);
            }
            NodeKind::Binary => {
                let is_assign = syntax::sig_children(tree, node).iter().any(|element| {
                    matches!(element, Element::Token(t) if zyl_parser::prec::is_assignment(tree.token(*t).kind))
                });
                if is_assign
                    && let Some(lhs) = syntax::child_nodes(tree, node).first().copied()
                    && let Some(root) = pure_root_name(tree, source, lhs)
                {
                    names.insert(root);
                }
            }
            _ => return,
        }
        Self::invalidate_named(hyps, &names);
    }

    /// After a call: arguments passed `&mut` (by resolved signature)
    /// may have been mutated; unresolvable calls conservatively
    /// invalidate every argument/receiver root name.
    fn invalidate_after_call(
        &mut self,
        module: ModuleId,
        call: NodeId,
        hyps: &mut Vec<zyl_verify::Prop>,
    ) {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let children = syntax::child_nodes(tree, call);
        let (Some(callee), args) = (children.first().copied(), &children[1..]) else {
            return;
        };
        let mut names = std::collections::HashSet::new();
        let mut resolved_params: Option<Vec<ParamKind>> = None;
        if tree.kind(callee) == NodeKind::PathExpr {
            let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, callee)
                .into_iter()
                .map(|(text, span, _)| (text, span))
                .collect();
            if segments.len() == 1
                && let Some(Resolved::Fn(id)) = self.resolve_path(module, &segments, false)
            {
                resolved_params = Some(
                    self.fns[id]
                        .sig
                        .params
                        .iter()
                        .map(|param| param.kind)
                        .collect(),
                );
            }
        }
        match &resolved_params {
            Some(kinds) => {
                for (arg, kind) in args.iter().zip(kinds.iter()) {
                    if *kind == ParamKind::SelfMutRef
                        && let Some(root) =
                            pure_root_name(self.tree_of(module), self.source_of(module), *arg)
                    {
                        names.insert(root);
                    }
                }
            }
            None => {
                let tree = self.tree_of(module);
                let source = self.source_of(module);
                if let Some(root) = pure_root_name(tree, source, callee) {
                    names.insert(root);
                }
                for arg in args {
                    if let Some(root) = pure_root_name(tree, source, *arg) {
                        names.insert(root);
                    }
                }
            }
        }
        Self::invalidate_named(hyps, &names);
    }

    fn discharge_one_call(
        &mut self,
        _caller_id: usize,
        module: ModuleId,
        call: NodeId,
        hyps: &[zyl_verify::Prop],
    ) {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let children = syntax::child_nodes(tree, call);
        let (Some(callee), args) = (children.first().copied(), &children[1..]) else {
            return;
        };
        if tree.kind(callee) != NodeKind::PathExpr {
            return;
        }
        let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, callee)
            .into_iter()
            .map(|(text, span, _)| (text, span))
            .collect();
        if segments.len() != 1 {
            return;
        }
        let resolved = self.resolve_path(module, &segments, false);
        if let Some(Resolved::Alias(id)) = resolved {
            // Refinement constructor: discharge the range obligation.
            let target = self.alias_value(id);
            if let Ty::Adt(adt, _) = self.interner.get(target).clone()
                && let Some((lo, hi)) = self.refinements.get(&adt).copied()
                && let Some(arg) = args.first().copied()
                && let Some(arg_lin) =
                    crate::prove::translate_lin(self, module, arg, &Default::default())
            {
                let goal = zyl_verify::Prop::And(
                    Box::new(zyl_verify::Prop::Cmp(
                        zyl_verify::Lin::constant(lo),
                        zyl_verify::CmpOp::Le,
                        arg_lin.clone(),
                    )),
                    Box::new(zyl_verify::Prop::Cmp(
                        arg_lin,
                        zyl_verify::CmpOp::Le,
                        zyl_verify::Lin::constant(hi),
                    )),
                );
                match contract_verdict(hyps, Some(&goal)) {
                    ContractVerdict::Proved => {
                        self.proved_sites
                            .insert(crate::prove::span_key(tree.span(call)));
                    }
                    verdict => {
                        let name = self.adt_name(adt).to_string();
                        self.undischarged(
                            tree.span(call),
                            &format!("`{name}` refinement `{lo}..={hi}`"),
                            verdict,
                        );
                    }
                }
            }
            return;
        }
        let Some(Resolved::Fn(callee_id)) = resolved else {
            return;
        };
        let clauses = crate::prove::fn_clauses(self, callee_id);
        let requires: Vec<_> = clauses
            .into_iter()
            .filter(|(_, word, _, _)| word == "requires")
            .collect();
        if requires.is_empty() {
            return;
        }
        let params = self.fns[callee_id].sig.params.clone();
        let mut subst = crate::prove::Subst::new();
        let mut translatable = true;
        for (param, arg) in params.iter().zip(args.iter()) {
            match crate::prove::translate_lin(self, module, *arg, &Default::default()) {
                Some(lin) => {
                    subst.insert(param.name.clone(), lin);
                }
                None => translatable = false,
            }
        }
        let callee_name = self.fns[callee_id].name.clone();
        let mut all_proved = translatable;
        for (_, _, expr, clause_module) in &requires {
            let goal = crate::prove::translate_bool(self, *clause_module, *expr, &subst);
            match contract_verdict(hyps, goal.as_ref()) {
                ContractVerdict::Proved => {}
                verdict => {
                    all_proved = false;
                    let text = syntax::node_text_owned(
                        self.tree_of(*clause_module),
                        self.source_of(*clause_module),
                        *expr,
                    );
                    self.undischarged(
                        tree.span(call),
                        &format!("`requires {text}` of `{callee_name}`"),
                        verdict,
                    );
                }
            }
        }
        if all_proved {
            self.proved_sites
                .insert(crate::prove::span_key(tree.span(call)));
        }
    }

    /// Whether a node is the integer literal `0` (any base, no sign).
    fn is_zero_literal(&self, module: ModuleId, node: NodeId) -> bool {
        let tree = self.tree_of(module);
        if tree.kind(node) != NodeKind::Literal {
            return false;
        }
        let text = self.node_trimmed(module, node);
        let digits = text.trim_start_matches("0x").trim_start_matches("0X");
        !digits.is_empty() && digits.chars().all(|c| c == '0' || c == '_')
    }

    fn expr_after_eq(&self, module: ModuleId, node: NodeId) -> Option<NodeId> {
        let tree = self.tree_of(module);
        let mut after_eq = false;
        let mut found = None;
        for element in syntax::sig_children(tree, node) {
            match element {
                Element::Token(t) if tree.token(t).kind == TokenKind::Eq => after_eq = true,
                Element::Node(child) if after_eq && found.is_none() => found = Some(child),
                _ => {}
            }
        }
        found
    }

    /// Check a block; returns its type (the tail expression's type, or
    /// `()` when it ends in `;` or is empty).
    pub fn check_block(
        &mut self,
        module: ModuleId,
        block: NodeId,
        env: &mut Env,
        expected: Option<TyId>,
    ) -> TyId {
        let tree = self.tree_of(module);
        env.push_scope();
        let statements = syntax::child_nodes(tree, block);
        let mut result: Option<TyId> = None;
        let last_index = statements.len().saturating_sub(1);
        for (index, stmt) in statements.iter().enumerate() {
            let kind = tree.kind(*stmt);
            let is_last = index == last_index;
            match kind {
                NodeKind::LetStmt => self.check_let(module, *stmt, env),
                NodeKind::ExprStmt => {
                    let inner = syntax::child_nodes(tree, *stmt);
                    let has_semi = syntax::has_direct_token(tree, *stmt, TokenKind::Semi);
                    if let Some(expr) = inner.first() {
                        if is_last && !has_semi {
                            let ty = self.infer_expr(module, *expr, env, expected);
                            if let Some(exp) = expected {
                                self.expect_ty(tree.span(*expr), ty, exp);
                            }
                            result = Some(ty);
                        } else {
                            self.infer_expr(module, *expr, env, None);
                        }
                    }
                }
                NodeKind::Contract => {
                    // Loop `invariant` (and any stray clause): the
                    // proposition must be `bool`; enforcement is the
                    // statement-point runtime check in MIR lowering.
                    let children = syntax::child_nodes(tree, *stmt);
                    if let Some(expr) = children.first().copied() {
                        let ty = self.infer_expr(module, expr, env, None);
                        let bool_ty = self.interner.prim(Ty::Bool);
                        if !self.types_equal(ty, bool_ty)
                            && !matches!(self.interner.get(ty), Ty::Error | Ty::Never)
                        {
                            self.diagnostics.push(
                                Diagnostic::error(
                                    "E6001",
                                    format!(
                                        "an `invariant` clause must be `bool`, found `{}`",
                                        self.ty_name(ty)
                                    ),
                                    tree.span(expr),
                                )
                                .with_primary_label("contract clauses are propositions")
                                .with_help("compare values: `invariant i <= n`"),
                            );
                        }
                        // At `prove`, an invariant must discharge from
                        // the function's `requires` (loop-local facts
                        // beyond that are a later slice).
                        if let Some(fn_id) = self.current_fn
                            && self.fns[fn_id].level >= 2
                        {
                            let hyps = self.requires_hypotheses(fn_id);
                            let goal = crate::prove::translate_bool(
                                self,
                                module,
                                expr,
                                &Default::default(),
                            );
                            match contract_verdict(&hyps, goal.as_ref()) {
                                ContractVerdict::Proved => {
                                    self.proved_sites
                                        .insert(crate::prove::span_key(tree.span(expr)));
                                }
                                verdict => {
                                    let text =
                                        syntax::node_text_owned(tree, self.source_of(module), expr);
                                    self.undischarged(
                                        tree.span(expr),
                                        &format!("`invariant {text}`"),
                                        verdict,
                                    );
                                }
                            }
                        }
                    }
                }
                _ => {
                    // Nested items and attributes: not checked in Phase 3.
                }
            }
        }
        env.pop_scope();

        match result {
            Some(ty) => ty,
            None => {
                let unit = self.unit_ty();
                if let Some(exp) = expected
                    && !self.types_equal(unit, exp)
                    && !self.is_error_ty(exp)
                {
                    self.block_unit_diagnostic(module, block, exp);
                }
                unit
            }
        }
    }

    fn block_unit_diagnostic(&mut self, module: ModuleId, block: NodeId, expected: TyId) {
        let tree = self.tree_of(module);
        // Find the trailing `;` of the last expression statement, if any.
        let mut semi_span: Option<Span> = None;
        for stmt in syntax::child_nodes(tree, block) {
            if tree.kind(stmt) == NodeKind::ExprStmt {
                for element in tree.children(stmt) {
                    if let Element::Token(t) = *element
                        && tree.token(t).kind == TokenKind::Semi
                    {
                        semi_span = Some(tree.token(t).span);
                    }
                }
            }
        }
        let expected_name = self.ty_name(expected);
        match semi_span {
            Some(span) => {
                let (line, col) = self.graph.source_map.line_col(span);
                self.diagnostics.push(
                    Diagnostic::error(
                        "E2003",
                        format!(
                            "this block returns `()` because it ends with `;`, expected `{expected_name}`"
                        ),
                        span,
                    )
                    .with_primary_label("the `;` makes the block yield `()`")
                    .with_help(format!("remove the `;` at {line}:{col}"))
                    .with_fix(crate::infer::make_fix(
                        format!("remove the `;` at {line}:{col}"),
                        span,
                        ";",
                        String::new(),
                    )),
                );
            }
            None => {
                self.expect_ty(tree.span(block), self.unit_ty(), expected);
            }
        }
    }

    fn check_let(&mut self, module: ModuleId, node: NodeId, env: &mut Env) {
        let tree = self.tree_of(module);
        let mutable = syntax::has_direct_kw(tree, node, Keyword::Mut);
        let elements = syntax::sig_children(tree, node);
        let mut pattern: Option<NodeId> = None;
        let mut annotation: Option<TyId> = None;
        let mut annotation_span: Option<Span> = None;
        let mut init: Option<NodeId> = None;
        let mut after_colon = false;
        let mut after_eq = false;
        for element in &elements {
            match *element {
                Element::Token(t) => match tree.token(t).kind {
                    TokenKind::Colon => after_colon = true,
                    TokenKind::Eq => after_eq = true,
                    _ => {}
                },
                Element::Node(child) => {
                    if after_colon
                        && annotation.is_none()
                        && crate::check::is_type_kind(tree.kind(child))
                    {
                        annotation_span = Some(tree.span(child));
                        annotation = Some(self.resolve_ty(module, child, false));
                    } else if after_eq && init.is_none() {
                        init = Some(child);
                    } else if pattern.is_none() {
                        pattern = Some(child);
                    }
                }
            }
        }
        let Some(init_node) = init else {
            return;
        };
        let init_ty = self.infer_expr(module, init_node, env, annotation);
        // The annotation is the local's type, so the initializer must
        // actually produce it: literals re-infer against the annotation
        // (range checks included), but any other expression is checked
        // here. Without this, `let n: int = some_bool;` silently types
        // the local as `int` and the mismatch only surfaces at runtime
        // (or as an engine disagreement).
        //
        // An open expected type means the enclosing declaration is
        // still generic (`let v: Vec<T> = Vec::new()` inside a generic
        // fn); comparing against the caller's parameter indices would
        // confuse them with the callee's, so leave those alone.
        if let Some(expected) = annotation
            && !self.contains_param(expected)
            && !self.types_equal(init_ty, expected)
            && !self.is_unsizing_of(init_ty, expected)
        {
            self.expect_ty(tree.span(init_node), init_ty, expected);
        }
        let value_ty = annotation.unwrap_or(init_ty);
        let Some(pattern_node) = pattern else {
            return;
        };
        if tree.kind(pattern_node) == NodeKind::BindingPattern
            && syntax::child_nodes(tree, pattern_node).is_empty()
            && !syntax::has_direct_token(tree, pattern_node, TokenKind::At)
            && let Some((name, span)) = first_ident(self, module, pattern_node)
        {
            self.bind_name(env, &name, span, value_ty, mutable);
            if let Some(annotation_span) = annotation_span {
                self.let_annotations
                    .insert((span.file.0, span.start), annotation_span);
                // MIR let locals carry the initializer's span.
                let init_span = tree.span(init_node);
                self.let_annotations
                    .insert((init_span.file.0, init_span.start), annotation_span);
            }
            return;
        }
        self.check_pattern(module, pattern_node, value_ty, env);
        if let Some(annotation_span) = annotation_span {
            let init_span = tree.span(init_node);
            self.let_annotations
                .insert((init_span.file.0, init_span.start), annotation_span);
            // Record the annotation for every binding in the pattern.
            let mut stack = vec![pattern_node];
            while let Some(node) = stack.pop() {
                let t = self.tree_of(module);
                if t.kind(node) == NodeKind::BindingPattern
                    && let Some((_, span)) = first_ident(self, module, node)
                {
                    self.let_annotations
                        .insert((span.file.0, span.start), annotation_span);
                }
                stack.extend(syntax::child_nodes(t, node));
            }
        }
    }

    // -- dispatch ------------------------------------------------------------

    pub fn infer_expr(
        &mut self,
        module: ModuleId,
        node: NodeId,
        env: &mut Env,
        expected: Option<TyId>,
    ) -> TyId {
        let tree = self.tree_of(module);
        match tree.kind(node) {
            NodeKind::Literal => self.infer_literal(module, node, expected),
            NodeKind::InterpolatedString => {
                self.infer_interpolated_string(module, node, env, expected)
            }
            NodeKind::PathExpr => self.infer_path_value(module, node, env, expected),
            NodeKind::Block => self.check_block(module, node, env, expected),
            NodeKind::Paren => {
                let inner = syntax::child_nodes(tree, node);
                match inner.first() {
                    Some(child) => self.infer_expr(module, *child, env, expected),
                    None => self.unit_ty(),
                }
            }
            NodeKind::Tuple => {
                let elems = syntax::child_nodes(tree, node);
                let expected_elems = match expected {
                    Some(exp) => match self.interner.get(exp).clone() {
                        Ty::Tuple(list) => Some(list),
                        _ => None,
                    },
                    None => None,
                };
                let mut tys = Vec::new();
                for (index, elem) in elems.iter().enumerate() {
                    let exp = expected_elems
                        .as_ref()
                        .and_then(|list| list.get(index).copied());
                    tys.push(self.infer_expr(module, *elem, env, exp));
                }
                self.interner.intern(Ty::Tuple(tys))
            }
            NodeKind::Array => self.infer_array(module, node, env, expected),
            NodeKind::StructLiteral => self.infer_struct_literal(module, node, env, expected),
            NodeKind::Call => self.infer_call(module, node, env, expected),
            NodeKind::FieldExpr => self.infer_field_value(module, node, env),
            NodeKind::Index => self.infer_index(module, node, env),
            NodeKind::Binary => self.infer_binary(module, node, env, expected),
            NodeKind::Unary => self.infer_unary(module, node, env, expected),
            NodeKind::Range => self.infer_range(module, node, env),
            NodeKind::If => self.infer_if(module, node, env, expected),
            NodeKind::Match => self.infer_match(module, node, env, expected),
            NodeKind::Loop => {
                let block = syntax::child_nodes(tree, node)
                    .into_iter()
                    .find(|child| tree.kind(*child) == NodeKind::Block);
                env.loops.push(LoopFrame {
                    allows_value: true,
                    break_tys: Vec::new(),
                });
                if let Some(block) = block {
                    self.check_block(module, block, env, None);
                }
                let frame = env.loops.pop().expect("pushed");
                match frame.break_tys.first() {
                    Some(ty) => *ty,
                    None => self.never_ty(),
                }
            }
            NodeKind::While => {
                let (pattern, cond_ty) = self.condition_head(module, node, env, "while");
                if let Some(block) = self.block_child(module, node) {
                    if let Some(pattern) = pattern {
                        env.push_scope();
                        self.check_pattern(module, pattern, cond_ty, env);
                    }
                    env.loops.push(LoopFrame {
                        allows_value: false,
                        break_tys: Vec::new(),
                    });
                    self.check_block(module, block, env, None);
                    env.loops.pop();
                    if syntax::has_direct_kw(tree, node, Keyword::Let) {
                        env.pop_scope();
                    }
                }
                self.unit_ty()
            }
            NodeKind::For => self.infer_for(module, node, env),
            NodeKind::Return => {
                let children = syntax::child_nodes(tree, node);
                let ret = env.fn_ret;
                if let Some(expr) = children.first() {
                    let ty = self.infer_expr(module, *expr, env, Some(ret));
                    self.expect_ty(tree.span(*expr), ty, ret);
                } else if !self.is_error_ty(ret) {
                    self.expect_ty(tree.span(node), self.unit_ty(), ret);
                }
                self.never_ty()
            }
            NodeKind::Break => {
                let children = syntax::child_nodes(tree, node);
                self.infer_break(module, node, children.first().copied(), env);
                self.never_ty()
            }
            NodeKind::Continue => {
                if env.loops.is_empty() {
                    self.diag(
                        "E2017",
                        "`continue` outside a loop".to_string(),
                        tree.span(node),
                    );
                }
                self.never_ty()
            }
            NodeKind::Closure => self.infer_closure(module, node, env, expected),
            NodeKind::UnsafeBlock => {
                env.unsafe_depth += 1;
                let ty = match self.block_child(module, node) {
                    Some(block) => self.check_block(module, block, env, expected),
                    None => self.error_ty(),
                };
                env.unsafe_depth -= 1;
                ty
            }
            NodeKind::UncheckedBlock => match self.block_child(module, node) {
                Some(block) => self.check_block(module, block, env, expected),
                None => self.error_ty(),
            },
            NodeKind::ArenaBlock => {
                let name = arena_name(self, module, node);
                if let Some(name) = &name {
                    env.arenas.push(name.clone());
                }
                let ty = match self.block_child(module, node) {
                    Some(block) => self.check_block(module, block, env, expected),
                    None => self.error_ty(),
                };
                if name.is_some() {
                    env.arenas.pop();
                }
                ty
            }
            NodeKind::Error => self.error_ty(),
            _ => self.error_ty(),
        }
    }

    fn block_child(&self, module: ModuleId, node: NodeId) -> Option<NodeId> {
        syntax::child_nodes(self.tree_of(module), node)
            .into_iter()
            .find(|child| self.tree_of(module).kind(*child) == NodeKind::Block)
    }

    fn infer_break(
        &mut self,
        module: ModuleId,
        node: NodeId,
        value: Option<NodeId>,
        env: &mut Env,
    ) {
        let span = self.tree_of(module).span(node);
        let Some(frame) = env.loops.last_mut() else {
            self.diag("E2017", "`break` outside a loop".to_string(), span);
            if let Some(expr) = value {
                self.infer_expr(module, expr, env, None);
            }
            return;
        };
        let allows_value = frame.allows_value;
        let first_break_ty = frame.break_tys.first().copied();
        if let Some(expr) = value {
            if !allows_value {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E2017",
                        "`break` with a value is only allowed in `loop`".to_string(),
                        span,
                    )
                    .with_primary_label("while/for loops break with `()`"),
                );
                self.infer_expr(module, expr, env, None);
                return;
            }
            let ty = self.infer_expr(module, expr, env, None);
            match first_break_ty {
                Some(first) => {
                    if !self.types_equal(first, ty) {
                        let expr_span = self.tree_of(module).span(expr);
                        self.expect_ty(expr_span, ty, first);
                    }
                }
                None => {
                    if let Some(frame) = env.loops.last_mut() {
                        frame.break_tys.push(ty);
                    }
                }
            }
        }
    }

    /// Evaluate a condition head (`if`/`while`, plain or `let` form).
    /// Returns the let-pattern (if any) and the condition type. The caller
    /// owns scoping and the body block.
    fn condition_head(
        &mut self,
        module: ModuleId,
        node: NodeId,
        env: &mut Env,
        what: &str,
    ) -> (Option<NodeId>, TyId) {
        let tree = self.tree_of(module);
        let children = syntax::child_nodes(tree, node);
        // Children are [pattern?, cond, block, ...]: the condition is NOT
        // "the last non-block" (an else block would win that), it is the
        // node right before the first block.
        let has_let = syntax::has_direct_kw(tree, node, Keyword::Let);
        let (pattern, cond) = if has_let {
            (children.first().copied(), children.get(1).copied())
        } else {
            (None, children.first().copied())
        };
        let Some(cond) = cond else {
            return (None, self.error_ty());
        };
        let ty = self.infer_expr(module, cond, env, None);
        self.require_bool(module, cond, ty, what);
        (pattern, ty)
    }

    pub fn require_bool(&mut self, _module: ModuleId, node: NodeId, ty: TyId, what: &str) {
        if self.is_error_ty(ty) || matches!(self.interner.get(ty), Ty::Bool) {
            return;
        }
        let ty_name = self.ty_name(ty);
        let tree = self.tree_of(_module);
        self.diagnostics.push(
            Diagnostic::error(
                "E2007",
                format!("expected `bool` in a `{what}` condition, found `{ty_name}`"),
                tree.span(node),
            )
            .with_primary_label("conditions are `bool` (no truthiness)")
            .with_help("compare explicitly, e.g. `x != 0`"),
        );
    }

    fn infer_if(
        &mut self,
        module: ModuleId,
        node: NodeId,
        env: &mut Env,
        expected: Option<TyId>,
    ) -> TyId {
        let tree = self.tree_of(module);
        let (pattern, cond_ty) = self.condition_head(module, node, env, "if");
        let blocks: Vec<NodeId> = syntax::child_nodes(tree, node)
            .into_iter()
            .filter(|child| tree.kind(*child) == NodeKind::Block)
            .collect();
        let nested_if = syntax::child_nodes(tree, node)
            .into_iter()
            .find(|child| tree.kind(*child) == NodeKind::If);
        let then_block = blocks.first().copied();
        let then_ty = match (pattern, then_block) {
            (Some(pattern), Some(block)) => {
                env.push_scope();
                self.check_pattern(module, pattern, cond_ty, env);
                let ty = self.check_block(module, block, env, expected);
                env.pop_scope();
                ty
            }
            (_, Some(block)) => self.check_block(module, block, env, expected),
            _ => self.error_ty(),
        };
        match (blocks.get(1), nested_if) {
            (Some(block), _) => {
                let else_ty = self.check_block(module, *block, env, expected.or(Some(then_ty)));
                if !self.types_equal(then_ty, else_ty) {
                    self.expect_ty(tree.span(*block), else_ty, then_ty);
                }
                then_ty
            }
            (None, Some(if_node)) => {
                let else_ty = self.infer_expr(module, if_node, env, expected.or(Some(then_ty)));
                if !self.types_equal(then_ty, else_ty) {
                    self.expect_ty(tree.span(if_node), else_ty, then_ty);
                }
                then_ty
            }
            (None, None) => {
                if self.is_never(then_ty) {
                    self.never_ty()
                } else {
                    self.unit_ty()
                }
            }
        }
    }
    fn infer_for(&mut self, module: ModuleId, node: NodeId, env: &mut Env) -> TyId {
        let tree = self.tree_of(module);
        let children = syntax::child_nodes(tree, node);
        let (Some(pattern), Some(iter_node)) = (children.first(), children.get(1)) else {
            return self.unit_ty();
        };
        let iter_ty = self.infer_expr(module, *iter_node, env, None);
        let elem_ty = self.iter_elem_ty(iter_ty, tree.span(*iter_node));
        env.push_scope();
        self.check_pattern(module, *pattern, elem_ty, env);
        if let Some(block) = self.block_child(module, node) {
            env.loops.push(LoopFrame {
                allows_value: false,
                break_tys: Vec::new(),
            });
            self.check_block(module, block, env, None);
            env.loops.pop();
        }
        env.pop_scope();
        self.unit_ty()
    }

    fn iter_elem_ty(&mut self, ty: TyId, span: Span) -> TyId {
        match self.interner.get(ty).clone() {
            Ty::Slice(elem) | Ty::Array(elem, _) => elem,
            Ty::Ref { inner, .. } => self.iter_elem_ty(inner, span),
            Ty::Adt(id, args) if self.adts[id.0 as usize].name == "Range" => {
                args.first().copied().unwrap_or_else(|| self.error_ty())
            }
            Ty::Error => self.error_ty(),
            _ => {
                let name = self.ty_name(ty);
                self.diagnostics.push(
                    Diagnostic::error(
                        "E2009",
                        format!("expected an iterable, found `{name}`"),
                        span,
                    )
                    .with_primary_label("not iterable"),
                );
                self.error_ty()
            }
        }
    }
}

fn mem_intrinsic_name(segments: &[(String, Span)]) -> Option<&'static str> {
    let names: Vec<&str> = segments.iter().map(|(name, _)| name.as_str()).collect();
    let tail: &[&str] = match names.as_slice() {
        ["std", "mem", name] => &[name],
        ["crate", "std", "mem", name] => &[name],
        _ => return None,
    };
    match tail.first().copied() {
        Some("size_of") => Some("size_of"),
        Some("align_of") => Some("align_of"),
        _ => None,
    }
}

fn is_builtin_name(name: &str) -> bool {
    matches!(
        name,
        "print"
            | "eprint"
            | "read_ints"
            | "read_bytes"
            | "read_text"
            | "read_line_raw"
            | "from_bytes"
            | "env_args"
            | "env_var"
            | "new_in"
    )
}

/// Span of a node's first significant token (node spans can include
/// leading trivia from their checkpoint; fixes want the token itself).
fn first_token_span(checker: &Checker, module: ModuleId, node: NodeId) -> Span {
    syntax::first_significant_token(checker.tree_of(module), node)
        .map(|(_, _, span)| span)
        .unwrap_or_else(|| checker.tree_of(module).span(node))
}

fn first_ident(checker: &Checker, module: ModuleId, node: NodeId) -> Option<(String, Span)> {
    let tree = checker.tree_of(module);
    let source = checker.source_of(module);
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

/// The name in `arena name { ... }` (the first identifier child).
fn arena_name(checker: &Checker, module: ModuleId, node: NodeId) -> Option<String> {
    first_ident(checker, module, node).map(|(name, _)| name)
}

/// Every identifier token in a subtree, in source order.
fn ident_tokens(checker: &Checker, module: ModuleId, node: NodeId) -> Vec<(String, Span)> {
    use zyl_parser::Element;
    let tree = checker.tree_of(module);
    let source = checker.source_of(module);
    let mut out = Vec::new();
    let mut stack = vec![node];
    while let Some(current) = stack.pop() {
        let mut children: Vec<NodeId> = Vec::new();
        for element in tree.children(current) {
            match element {
                Element::Token(t) => {
                    let token = tree.token(*t);
                    if token.kind == TokenKind::Ident {
                        out.push((token.text(source).to_string(), token.span));
                    }
                }
                Element::Node(child) => children.push(*child),
            }
        }
        // Push reversed so identifiers come out in source order.
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    out
}

impl<'g> Checker<'g> {
    /// `"...${expr}..."`: desugars to concatenation with `to_string()`
    /// (DESIGN §3). Each interpolated expression must be a primitive
    /// or a string/`str`; the result is a `string` (or the expected
    /// `&str`/`str` context type, like a plain literal).
    fn infer_interpolated_string(
        &mut self,
        module: ModuleId,
        node: NodeId,
        env: &mut Env,
        expected: Option<TyId>,
    ) -> TyId {
        let args: Vec<NodeId> = syntax::child_nodes(self.tree_of(module), node);
        for arg in args {
            let span = self.tree_of(module).span(arg);
            let ty = self.infer_expr(module, arg, env, None);
            let inner = match self.interner.get(ty).clone() {
                Ty::Ref { inner, .. } => inner,
                _ => ty,
            };
            let formattable = match self.interner.get(inner) {
                Ty::Bool | Ty::Char | Ty::String | Ty::Str | Ty::Error => true,
                other => other.is_integral_no_char() || other.is_float(),
            };
            if !formattable {
                self.diag(
                    "E2009",
                    format!(
                        "cannot interpolate a value of type `{}` (expected int, float, bool, char, string or str)",
                        self.ty_name(ty)
                    ),
                    span,
                );
            }
        }
        let string_ty = self.interner.prim(Ty::String);
        let str_ty = self.interner.prim(Ty::Str);
        match expected {
            Some(exp) if matches!(self.interner.get(exp), Ty::Ref { inner, .. } if *inner == str_ty) => {
                exp
            }
            Some(exp) if exp == str_ty || exp == string_ty => exp,
            Some(exp) if self.is_error_ty(exp) => self.error_ty(),
            Some(exp) => {
                let span = self.tree_of(module).span(node);
                self.expect_ty(span, string_ty, exp);
                self.error_ty()
            }
            None => string_ty,
        }
    }

    fn infer_literal(&mut self, module: ModuleId, node: NodeId, expected: Option<TyId>) -> TyId {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let token = syntax::sig_children(tree, node)
            .into_iter()
            .find_map(|element| {
                if let Element::Token(t) = element {
                    Some(tree.token(t))
                } else {
                    None
                }
            });
        let Some(token) = token else {
            return self.unit_ty();
        };
        match token.kind {
            TokenKind::Int => self.type_int_literal(token.text(source), token.span, expected),
            TokenKind::Float => self.type_float_literal(token.text(source), token.span, expected),
            TokenKind::Char => {
                let char_ty = self.interner.intern(Ty::Char);
                if let Some(exp) = expected {
                    self.expect_ty(token.span, char_ty, exp);
                }
                char_ty
            }
            TokenKind::Str | TokenKind::RawStr => {
                let string_ty = self.interner.prim(Ty::String);
                let str_ty = self.interner.prim(Ty::Str);
                match expected {
                    Some(exp) if matches!(self.interner.get(exp), Ty::Ref { inner, .. } if *inner == str_ty) => {
                        exp
                    }
                    Some(exp) if exp == str_ty => exp,
                    Some(exp) if exp == string_ty => exp,
                    Some(exp) if self.is_error_ty(exp) => self.error_ty(),
                    Some(exp) => {
                        self.expect_ty(token.span, string_ty, exp);
                        self.error_ty()
                    }
                    None => string_ty,
                }
            }
            TokenKind::ByteStr => {
                // Byte strings get a real type in Phase 9; treat as Error
                // here so nothing cascades.
                self.error_ty()
            }
            TokenKind::Keyword(Keyword::True | Keyword::False) => self.bool_ty_id(),
            TokenKind::LParen => self.unit_ty(),
            _ => self.error_ty(),
        }
    }

    fn infer_path_value(
        &mut self,
        module: ModuleId,
        node: NodeId,
        env: &mut Env,
        expected: Option<TyId>,
    ) -> TyId {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, node)
            .into_iter()
            .map(|(text, span, _)| (text, span))
            .collect();
        if segments.is_empty() {
            return self.error_ty();
        }
        if segments.len() == 1 {
            let (name, span) = &segments[0];
            if let Some(binding) = env.lookup(name) {
                let binding_ty = binding.ty;
                let binding_span = binding.span;
                // Retain annotation provenance at the use site too, so
                // queries landing on a use (or a receiver temp there)
                // resolve to the declaration's annotation.
                if let Some(annotation_span) = self
                    .let_annotations
                    .get(&(binding_span.file.0, binding_span.start))
                    .copied()
                {
                    self.let_annotations
                        .insert((span.file.0, span.start), annotation_span);
                }
                return binding_ty;
            }
            if let Some((adt, index)) = self.resolve_bare_variant(module, name) {
                return self.variant_value_ty(adt, index, expected);
            }
            if self.lookup_item(module, name).is_none()
                && !self.prelude.contains_key(name)
                && let Some(ty) = self.builtin_fn_ty(name)
            {
                return ty;
            }
            match self.lookup_item(module, name) {
                Some(crate::check::ItemDef::Fn(id)) => {
                    let sig = self.fns[id].sig.clone();
                    let params: Vec<TyId> = sig
                        .params
                        .iter()
                        .filter(|param| param.kind == ParamKind::Normal)
                        .map(|param| param.ty)
                        .collect();
                    return self.interner.intern(Ty::Fn(params, sig.ret));
                }
                Some(crate::check::ItemDef::Const(id)) => {
                    return self.consts[id].ty.unwrap_or_else(|| self.error_ty());
                }
                Some(crate::check::ItemDef::Adt(adt)) => {
                    let adt_name = self.adt_name(adt).to_string();
                    self.diag(
                        "E2009",
                        format!("`{adt_name}` is a type, not a value"),
                        *span,
                    );
                    return self.error_ty();
                }
                Some(crate::check::ItemDef::Module(_)) => {
                    self.diag("E2009", format!("`{name}` is a module, not a value"), *span);
                    return self.error_ty();
                }
                Some(_) => {
                    self.diag("E2009", format!("`{name}` is not a value"), *span);
                    return self.error_ty();
                }
                None => {
                    if let Some(adt) = self.prelude.get(name).copied() {
                        let adt_name = self.adt_name(adt).to_string();
                        self.diag(
                            "E2009",
                            format!("`{adt_name}` is a type, not a value"),
                            *span,
                        );
                        return self.error_ty();
                    }
                    let mut candidates = self.candidate_names(module);
                    candidates.extend(
                        env.scopes
                            .iter()
                            .flat_map(|scope| scope.keys().cloned().collect::<Vec<_>>()),
                    );
                    self.report_unknown(module, name, *span, &candidates);
                    return self.error_ty();
                }
            }
        }
        // Multi-segment.
        if segments[0].0 == "Self" {
            if let Some(adt) = env.self_adt
                && segments.len() == 2
            {
                if let Some(index) = self.adts[adt.0 as usize]
                    .variants
                    .iter()
                    .position(|variant| variant.name == segments[1].0)
                {
                    return self.variant_value_ty(adt, index, expected);
                }
                self.report_variant(module, adt, &segments[1].0, segments[1].1);
                return self.error_ty();
            }
            self.report_unknown(module, "Self", segments[0].1, &self.candidate_names(module));
            return self.error_ty();
        }
        if segments[0].0 == "self" {
            self.report_unknown(module, "self", segments[0].1, &self.candidate_names(module));
            return self.error_ty();
        }
        match self.resolve_path(module, &segments, true) {
            Some(Resolved::Fn(id)) => {
                let sig = self.fns[id].sig.clone();
                let params: Vec<TyId> = sig
                    .params
                    .iter()
                    .filter(|param| param.kind == ParamKind::Normal)
                    .map(|param| param.ty)
                    .collect();
                self.interner.intern(Ty::Fn(params, sig.ret))
            }
            Some(Resolved::Const(id)) => self.consts[id].ty.unwrap_or_else(|| self.error_ty()),
            Some(Resolved::Variant { adt, index }) => self.variant_value_ty(adt, index, expected),
            Some(Resolved::Adt(adt)) => {
                let adt_name = self.adt_name(adt).to_string();
                self.diag(
                    "E2009",
                    format!("`{adt_name}` is a type, not a value"),
                    segments[0].1,
                );
                self.error_ty()
            }
            Some(Resolved::Module(_)) => {
                self.diag(
                    "E2009",
                    "a module is not a value".to_string(),
                    segments[0].1,
                );
                self.error_ty()
            }
            _ => self.error_ty(),
        }
    }

    /// Type of a variant used as a value: the adt itself when it carries no
    /// payload, otherwise a constructor function type.
    pub fn variant_value_ty(&mut self, adt: AdtId, index: usize, expected: Option<TyId>) -> TyId {
        let variant = self.adts[adt.0 as usize].variants[index].clone();
        let whole = match expected {
            Some(exp) if matches!(self.interner.get(exp), Ty::Adt(id, _) if *id == adt) => exp,
            _ => {
                let generic_count = self.adts[adt.0 as usize].generic_params;
                self.interner
                    .intern(Ty::Adt(adt, vec![self.error_ty(); generic_count]))
            }
        };
        if variant.fields.is_empty() {
            return whole;
        }
        let payloads = crate::pat::instantiate_payloads(self, &variant.fields, whole, adt);
        self.interner.intern(Ty::Fn(payloads, whole))
    }

    /// Runtime builtins available to the first slice. They are not prelude
    /// names and are shadowed by any user item or local binding.
    fn builtin_fn_ty(&mut self, name: &str) -> Option<TyId> {
        let unit = self.unit_ty();
        let error = self.error_ty();
        Some(match name {
            "print" | "eprint" => self.interner.intern(Ty::Fn(vec![error], unit)),
            "from_bytes" => self.interner.intern(Ty::Fn(vec![error], error)),
            "env_var" => self.interner.intern(Ty::Fn(vec![error], error)),
            "env_args" => {
                let string_ty = self.interner.prim(Ty::String);
                let id = self.prelude.get("Vec").copied()?;
                let vec_ty = self.interner.intern(Ty::Adt(id, vec![string_ty]));
                self.interner.intern(Ty::Fn(vec![], vec_ty))
            }
            "read_line_raw" => self.interner.intern(Ty::Fn(vec![], error)),
            // `new_in(&arena, value) -> &mut T`; types are checked in
            // `call_builtin`, like `print`.
            "new_in" => self.interner.intern(Ty::Fn(vec![error, error], error)),
            "read_ints" => {
                let int = self.interner.int_ty();
                let slice = self.interner.intern(Ty::Slice(int));
                self.interner.intern(Ty::Fn(vec![], slice))
            }
            "read_bytes" => {
                let u8_ty = self.interner.prim(Ty::U8);
                let slice = self.interner.intern(Ty::Slice(u8_ty));
                self.interner.intern(Ty::Fn(vec![], slice))
            }
            "read_text" => {
                let string = self.interner.prim(Ty::String);
                self.interner.intern(Ty::Fn(vec![], string))
            }
            _ => return None,
        })
    }

    fn call_builtin(
        &mut self,
        module: ModuleId,
        _node: NodeId,
        name: &str,
        args: &[NodeId],
        env: &mut Env,
        span: Span,
    ) -> TyId {
        let tree = self.tree_of(module);
        let unit = self.unit_ty();
        match name {
            "new_in" => {
                if args.len() != 2 {
                    self.diag(
                        "E2006",
                        format!("expected 2 arguments, found {}", args.len()),
                        span,
                    );
                    self.infer_args_discarded(module, args, env);
                    return self.error_ty();
                }
                // First argument: `&<arena>` naming an enclosing arena.
                let first_tokens = ident_tokens(self, module, args[0]);
                let arena_ref_ok = syntax::first_significant_token(tree, args[0])
                    .is_some_and(|(_, kind, _)| kind == TokenKind::Amp);
                match first_tokens.first() {
                    Some((arena, name_span)) if arena_ref_ok => {
                        if !env.arenas.iter().any(|a| a == arena) {
                            self.diagnostics.push(
                                Diagnostic::error(
                                    "E4010",
                                    format!("no enclosing arena named `{arena}`"),
                                    *name_span,
                                )
                                .with_primary_label("arena names are bound by `arena name { ... }`")
                                .with_help(
                                    "write `new_in(&<arena>, value)` inside that arena's block",
                                ),
                            );
                        }
                    }
                    _ => {
                        self.diag(
                            "E4010",
                            "expected `&<arena>` as the first argument to `new_in`".to_string(),
                            tree.span(args[0]),
                        );
                    }
                }
                let value_ty = self.infer_expr(module, args[1], env, None);
                if self.is_drop_type(value_ty) {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E4009",
                            format!(
                                "a type with `Drop` cannot be arena-allocated: `{}`",
                                self.ty_name(value_ty)
                            ),
                            tree.span(args[1]),
                        )
                        .with_primary_label("this type owns heap data and needs a destructor")
                        .with_help(
                            "copy the value out with `to_owned()`, or allocate it in the owned tier",
                        ),
                    );
                }
                self.interner.intern(Ty::Ref {
                    inner: value_ty,
                    mutable: true,
                })
            }
            "print" | "eprint" => {
                if args.len() != 1 {
                    self.diag(
                        "E2006",
                        format!("expected 1 argument, found {}", args.len()),
                        span,
                    );
                    self.infer_args_discarded(module, args, env);
                    return unit;
                }
                self.infer_expr(module, args[0], env, None);
                let _ = tree;
                unit
            }
            "from_bytes" => {
                if args.len() != 1 {
                    self.diag(
                        "E2006",
                        format!("expected 1 argument, found {}", args.len()),
                        span,
                    );
                    self.infer_args_discarded(module, args, env);
                    return self.error_ty();
                }
                let u8_ty = self.interner.prim(Ty::U8);
                let slice = self.interner.intern(Ty::Slice(u8_ty));
                let expected_ty = self.interner.intern(Ty::Ref {
                    mutable: false,
                    inner: slice,
                });
                let ty = self.infer_expr(module, args[0], env, Some(expected_ty));
                self.expect_ty(tree.span(args[0]), ty, expected_ty);
                match self.prelude.get("Option").copied() {
                    Some(id) => {
                        let string_ty = self.interner.prim(Ty::String);
                        self.interner.intern(Ty::Adt(id, vec![string_ty]))
                    }
                    None => self.error_ty(),
                }
            }
            "env_args" => {
                if !args.is_empty() {
                    self.diag(
                        "E2006",
                        format!("expected 0 arguments, found {}", args.len()),
                        span,
                    );
                    self.infer_args_discarded(module, args, env);
                    return self.error_ty();
                }
                let string_ty = self.interner.prim(Ty::String);
                match self.prelude.get("Vec").copied() {
                    Some(id) => self.interner.intern(Ty::Adt(id, vec![string_ty])),
                    None => self.error_ty(),
                }
            }
            "env_var" => {
                if args.len() != 1 {
                    self.diag(
                        "E2006",
                        format!("expected 1 argument, found {}", args.len()),
                        span,
                    );
                    self.infer_args_discarded(module, args, env);
                    return self.error_ty();
                }
                let str_ty = self.interner.prim(Ty::Str);
                let expected_ty = self.interner.intern(Ty::Ref {
                    mutable: false,
                    inner: str_ty,
                });
                let ty = self.infer_expr(module, args[0], env, Some(expected_ty));
                self.expect_ty(tree.span(args[0]), ty, expected_ty);
                match self.prelude.get("Option").copied() {
                    Some(id) => {
                        let string_ty = self.interner.prim(Ty::String);
                        self.interner.intern(Ty::Adt(id, vec![string_ty]))
                    }
                    None => self.error_ty(),
                }
            }
            "read_line_raw" => {
                if !args.is_empty() {
                    self.diag(
                        "E2006",
                        format!("expected 0 arguments, found {}", args.len()),
                        span,
                    );
                    self.infer_args_discarded(module, args, env);
                }
                match self.prelude.get("Option").copied() {
                    Some(id) => {
                        let string_ty = self.interner.prim(Ty::String);
                        self.interner.intern(Ty::Adt(id, vec![string_ty]))
                    }
                    None => self.error_ty(),
                }
            }
            "read_ints" | "read_bytes" | "read_text" => {
                if !args.is_empty() {
                    self.diag(
                        "E2006",
                        format!("expected 0 arguments, found {}", args.len()),
                        span,
                    );
                    self.infer_args_discarded(module, args, env);
                }
                match name {
                    "read_ints" => {
                        let int = self.interner.int_ty();
                        self.interner.intern(Ty::Slice(int))
                    }
                    "read_bytes" => {
                        let u8_ty = self.interner.prim(Ty::U8);
                        self.interner.intern(Ty::Slice(u8_ty))
                    }
                    _ => self.interner.prim(Ty::String),
                }
            }
            _ => self.error_ty(),
        }
    }

    fn infer_call(
        &mut self,
        module: ModuleId,
        node: NodeId,
        env: &mut Env,
        expected: Option<TyId>,
    ) -> TyId {
        let tree = self.tree_of(module);
        let children = syntax::child_nodes(tree, node);
        let Some((callee, args)) = children.split_first() else {
            return self.error_ty();
        };
        if tree.kind(*callee) == NodeKind::FieldExpr {
            return self.infer_method_call(module, node, *callee, args, env, expected);
        }
        if tree.kind(*callee) == NodeKind::PathExpr {
            let source = self.source_of(module);
            let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, *callee)
                .into_iter()
                .map(|(text, span, _)| (text, span))
                .collect();
            // `std::mem::size_of::<T>()` / `align_of::<T>()` intrinsics.
            if let Some(mem_name) = mem_intrinsic_name(&segments) {
                let args_node = syntax::first_child_of_kind(tree, *callee, NodeKind::GenericArgs);
                let type_nodes: Vec<NodeId> = match args_node {
                    Some(ga) => syntax::child_nodes(tree, ga),
                    None => Vec::new(),
                };
                if type_nodes.len() != 1 {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E2006",
                            format!("`std::mem::{mem_name}` takes exactly one type argument"),
                            tree.span(*callee),
                        )
                        .with_primary_label("write `std::mem::size_of::<T>()`")
                        .with_help("the type is explicit (no inference from nothing)"),
                    );
                    self.infer_args_discarded(module, args, env);
                    return self.error_ty();
                }
                if !args.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E2006",
                            format!("`std::mem::{mem_name}` takes no arguments"),
                            tree.span(*callee),
                        )
                        .with_primary_label("the type argument is the whole input"),
                    );
                    self.infer_args_discarded(module, args, env);
                    return self.error_ty();
                }
                let ty_node = type_nodes[0];
                let ty = self.resolve_ty(module, ty_node, false);
                if matches!(
                    self.interner.get(ty),
                    Ty::Str | Ty::Slice(_) | Ty::Dyn(_, _)
                ) {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E2009",
                            format!("`{}` is unsized and has no layout", self.ty_name(ty)),
                            tree.span(ty_node),
                        )
                        .with_primary_label("unsized type"),
                    );
                    return self.error_ty();
                }
                return self.interner.int_ty();
            }
            // `ArenaVec::new_in(&arena)`: the arena argument is a name,
            // not a typed value (like free `new_in`), so it is validated
            // here and never inferred as an expression. The element
            // type comes from the expected type (or is pinned by the
            // first push in MIR, like `Vec::new()`).
            if segments.len() == 2 && segments[0].0 == "ArenaVec" && segments[1].0 == "new_in" {
                if args.len() != 1 {
                    self.diag(
                        "E2006",
                        format!("expected 1 argument, found {}", args.len()),
                        tree.span(*callee),
                    );
                    self.infer_args_discarded(module, args, env);
                    return self.error_ty();
                }
                let first_tokens = ident_tokens(self, module, args[0]);
                let arena_ref_ok = syntax::first_significant_token(tree, args[0])
                    .is_some_and(|(_, kind, _)| kind == TokenKind::Amp);
                match first_tokens.first() {
                    Some((arena, name_span)) if arena_ref_ok => {
                        if !env.arenas.iter().any(|a| a == arena) {
                            self.diagnostics.push(
                                Diagnostic::error(
                                    "E4010",
                                    format!("no enclosing arena named `{arena}`"),
                                    *name_span,
                                )
                                .with_primary_label("arena names are bound by `arena name { ... }`")
                                .with_help(
                                    "write `ArenaVec::new_in(&<arena>)` inside that arena's block",
                                ),
                            );
                        }
                    }
                    _ => {
                        self.diag(
                            "E4010",
                            "expected `&<arena>` as the argument to `ArenaVec::new_in`".to_string(),
                            tree.span(args[0]),
                        );
                    }
                }
                let Some(vec_id) = self.prelude.get("ArenaVec").copied() else {
                    return self.error_ty();
                };
                let elem_ty = match expected {
                    Some(exp) => match self.interner.get(exp).clone() {
                        Ty::Adt(id, args) if id == vec_id && args.len() == 1 => args[0],
                        _ => self.error_ty(),
                    },
                    None => self.error_ty(),
                };
                return self.interner.intern(Ty::Adt(vec_id, vec![elem_ty]));
            }
            // Local closure / function value.
            if segments.len() == 1 {
                if let Some(binding) = env.lookup(&segments[0].0).cloned() {
                    return self.call_typed_value(
                        module,
                        node,
                        binding.ty,
                        args,
                        env,
                        segments[0].1,
                    );
                }
                if let Some((adt, index)) = self.resolve_bare_variant(module, &segments[0].0) {
                    return self.call_variant(module, node, adt, index, args, env, expected);
                }
                if self.lookup_item(module, &segments[0].0).is_none()
                    && !self.prelude.contains_key(&segments[0].0)
                    && is_builtin_name(&segments[0].0)
                {
                    return self.call_builtin(
                        module,
                        node,
                        &segments[0].0,
                        args,
                        env,
                        segments[0].1,
                    );
                }
            }
            if segments.len() == 2
                && segments[0].0 == "Self"
                && let Some(adt) = env.self_adt
            {
                if let Some(index) = self.adts[adt.0 as usize]
                    .variants
                    .iter()
                    .position(|variant| variant.name == segments[1].0)
                {
                    return self.call_variant(module, node, adt, index, args, env, expected);
                }
                self.report_variant(module, adt, &segments[1].0, segments[1].1);
                self.infer_args_discarded(module, args, env);
                return self.error_ty();
            }
            match self.resolve_path(module, &segments, true) {
                Some(Resolved::Fn(id)) => {
                    return self.call_fn(module, node, id, args, env, false, None, None, expected);
                }
                Some(Resolved::Variant { adt, index }) => {
                    return self.call_variant(module, node, adt, index, args, env, expected);
                }
                Some(Resolved::Const(id)) => {
                    let ty = self.consts[id].ty.unwrap_or_else(|| self.error_ty());
                    return self.call_typed_value(module, node, ty, args, env, tree.span(*callee));
                }
                Some(Resolved::Alias(id)) => {
                    let target = self.alias_value(id);
                    if args.len() != 1 {
                        self.diag(
                            "E2006",
                            format!("expected 1 argument, found {}", args.len()),
                            tree.span(*callee),
                        );
                        self.infer_args_discarded(module, args, env);
                        return target;
                    }
                    // Refinement newtype: the argument is the inner value,
                    // checked against the range (literals statically).
                    if let Ty::Adt(adt, _) = self.interner.get(target).clone()
                        && let Some((lo, hi)) = self.refinements.get(&adt).copied()
                    {
                        let field_ty = self.adts[adt.0 as usize].fields[0].ty;
                        let ty = self.infer_expr(module, args[0], env, Some(field_ty));
                        self.expect_ty(tree.span(args[0]), ty, field_ty);
                        if let Some(value) = self.literal_int(module, args[0])
                            && (value < lo || value > hi)
                        {
                            let name = self.adt_name(adt).to_string();
                            self.diagnostics.push(
                                Diagnostic::error(
                                    "E6003",
                                    format!("{value} is outside the refinement `{lo}..={hi}`"),
                                    tree.span(args[0]),
                                )
                                .with_primary_label(format!("`{name}` only holds {lo}..={hi}"))
                                .with_help("fix the literal, or construct from a checked value"),
                            );
                        }
                        return target;
                    }
                    let ty = self.infer_expr(module, args[0], env, Some(target));
                    self.expect_ty(tree.span(args[0]), ty, target);
                    return target;
                }
                Some(Resolved::Adt(adt)) => {
                    // A struct name called like a function: tuple-struct
                    // style is not in the grammar; report not callable.
                    let adt_name = self.adt_name(adt).to_string();
                    self.diag(
                        "E2010",
                        format!("`{adt_name}` is not callable"),
                        tree.span(*callee),
                    );
                    self.infer_args_discarded(module, args, env);
                    return self.error_ty();
                }
                _ => {
                    self.infer_args_discarded(module, args, env);
                    return self.error_ty();
                }
            }
        }
        let callee_ty = self.infer_expr(module, *callee, env, None);
        self.call_typed_value(module, node, callee_ty, args, env, tree.span(*callee))
    }

    fn alias_value(&mut self, id: usize) -> TyId {
        self.alias_resolved(id)
    }

    #[allow(clippy::too_many_arguments)]
    fn call_variant(
        &mut self,
        module: ModuleId,
        node: NodeId,
        adt: AdtId,
        index: usize,
        args: &[NodeId],
        env: &mut Env,
        expected: Option<TyId>,
    ) -> TyId {
        let tree = self.tree_of(module);
        let variant = self.adts[adt.0 as usize].variants[index].clone();
        let mut subs: std::collections::HashMap<u32, TyId> = std::collections::HashMap::new();
        // An expected `Adt<..>` at the use site supplies the arguments.
        if let Some(exp) = expected
            && let Ty::Adt(expected_id, args) = self.interner.get(exp).clone()
            && expected_id == adt
        {
            for (index, ty) in args.iter().enumerate() {
                subs.insert(index as u32, *ty);
            }
        }
        if args.len() != variant.fields.len() {
            self.diagnostics.push(
                Diagnostic::error(
                    "E2006",
                    format!(
                        "expected {} arguments, found {}",
                        variant.fields.len(),
                        args.len()
                    ),
                    tree.span(node),
                )
                .with_primary_label("wrong number of arguments"),
            );
        }
        let mut arg_tys: Vec<TyId> = Vec::new();
        for (arg, field) in args.iter().zip(variant.fields.iter()) {
            // Prelude payloads are recorded by index; user payloads are
            // already `Param`-typed fields.
            let formal = match &field.payload {
                Some(crate::check::PayloadTy::Generic(index)) => {
                    self.interner.intern(Ty::Param(*index as u32))
                }
                _ => field.ty,
            };
            let expected_arg = if self.contains_param(formal) {
                None
            } else {
                Some(formal)
            };
            let ty = self.infer_expr(module, *arg, env, expected_arg);
            self.unify(formal, ty, &mut subs);
            arg_tys.push(ty);
        }
        // Re-check against the now-instantiated payload types so literal
        // ranges and cross-argument agreement still apply.
        for ((arg, field), arg_ty) in args.iter().zip(variant.fields.iter()).zip(arg_tys.iter()) {
            let formal = match &field.payload {
                Some(crate::check::PayloadTy::Generic(index)) => {
                    self.interner.intern(Ty::Param(*index as u32))
                }
                _ => field.ty,
            };
            let expected_ty = self.substitute(formal, &subs);
            if self.contains_param(expected_ty) {
                continue;
            }
            if tree.kind(*arg) == NodeKind::Literal {
                let ty = self.infer_expr(module, *arg, env, Some(expected_ty));
                self.expect_ty(tree.span(*arg), ty, expected_ty);
            } else if self.is_unsizing_of(*arg_ty, expected_ty) {
                // `&array` against a `&[T]` formal: accepted (MIR
                // lowers the unsizing conversion).
            } else {
                self.expect_ty(tree.span(*arg), *arg_ty, expected_ty);
            }
        }
        let generic_count = self.adts[adt.0 as usize].generic_params;
        let whole_args: Vec<TyId> = (0..generic_count)
            .map(|index| {
                subs.get(&(index as u32))
                    .copied()
                    .unwrap_or_else(|| self.error_ty())
            })
            .collect();
        self.interner.intern(Ty::Adt(adt, whole_args))
    }

    #[allow(clippy::too_many_arguments)]
    fn call_fn(
        &mut self,
        module: ModuleId,
        node: NodeId,
        fn_id: usize,
        args: &[NodeId],
        env: &mut Env,
        skip_self: bool,
        recv_ty: Option<TyId>,
        recv_name: Option<&str>,
        expected: Option<TyId>,
    ) -> TyId {
        let tree = self.tree_of(module);
        let (is_unsafe, is_extern) = {
            let def = &self.fns[fn_id];
            (def.is_unsafe, def.is_extern)
        };
        if (is_unsafe || is_extern) && env.unsafe_depth == 0 {
            let (code, message) = if is_extern {
                (
                    "E5005",
                    "calling an `extern` function is only allowed in `unsafe`",
                )
            } else {
                (
                    "E5003",
                    "calling an `unsafe fn` is only allowed in `unsafe`",
                )
            };
            self.diagnostics.push(
                Diagnostic::error(code, message.to_string(), tree.span(node))
                    .with_primary_label("call outside `unsafe`")
                    .with_help("wrap this call in `unsafe { ... }`"),
            );
        }
        let sig = self.fns[fn_id].sig.clone();
        // Async calls return a join handle for the declared return
        // type; `.await` joins it. Trait dispatch has no async story
        // yet — diagnose instead of silently calling directly.
        let is_async = self.is_async_fn(fn_id);
        let wrap_handle = is_async && self.fns[fn_id].trait_id.is_none();
        if wrap_handle && self.join_handle_id().is_none() {
            // `JoinHandle` arrives with the demand-loaded std::thread
            // module; an async-only program may not have referenced it.
            self.diagnostics.push(
                Diagnostic::error(
                    "E2009",
                    "async calls need `std::thread` in scope for the future handle type",
                    tree.span(node),
                )
                .with_primary_label("async call without `std::thread`")
                .with_help("reference `std::thread` (e.g. a `Nursery` or `spawn`) in this program"),
            );
        }
        if is_async && self.fns[fn_id].trait_id.is_some() {
            self.diagnostics.push(
                Diagnostic::error(
                    "E2009",
                    "async trait methods are not supported yet",
                    tree.span(node),
                )
                .with_primary_label("async trait method call")
                .with_help("call the concrete inherent method, or drop `async`"),
            );
        }
        let params: Vec<TyId> = sig
            .params
            .iter()
            .filter(|param| !skip_self || param.kind == ParamKind::Normal)
            .map(|param| param.ty)
            .collect();
        if args.len() != params.len() {
            self.diagnostics.push(
                Diagnostic::error(
                    "E2006",
                    format!("expected {} arguments, found {}", params.len(), args.len()),
                    tree.span(node),
                )
                .with_primary_label("wrong number of arguments")
                .with_help("every call site is the whole call (R5)"),
            );
        }
        // Generic inference: unify argument types against the formal
        // parameters (literals re-infer against the substituted type so
        // range checks still apply), then substitute into the result.
        let mut subs: std::collections::HashMap<u32, TyId> = std::collections::HashMap::new();
        // Owner (ADT) parameters come from the receiver for methods.
        if let Some(recv) = recv_ty
            && let Some(self_param) = sig.params.first()
        {
            // Peel receiver refs (`&self` vs a by-value receiver, etc.).
            let peel = |checker: &Self, ty: TyId| -> TyId {
                match checker.interner.get(ty).clone() {
                    Ty::Ref { inner, .. } => inner,
                    _ => ty,
                }
            };
            let formal = peel(self, self_param.ty);
            let actual = peel(self, recv);
            self.unify(formal, actual, &mut subs);
        }
        // Turbofish type arguments (`f::<T>()`) seed the function's
        // own parameters (owner parameters come first in scope).
        {
            let callee = syntax::child_nodes(tree, node).first().copied();
            let generic_args = callee.and_then(|callee| {
                syntax::first_child_of_kind(tree, callee, NodeKind::GenericArgs)
            });
            if let Some(ga) = generic_args {
                let owner_offset = self.fns[fn_id].owner_generic_params.len() as u32;
                for (index, type_node) in syntax::child_nodes(tree, ga).into_iter().enumerate() {
                    let ty = self.resolve_ty(module, type_node, false);
                    subs.entry(owner_offset + index as u32).or_insert(ty);
                }
            }
        }
        let mut arg_tys: Vec<TyId> = Vec::new();
        for (arg, param_ty) in args.iter().zip(params.iter()) {
            // Against a still-generic formal, infer neutrally (literals
            // take their default type); unification decides afterwards.
            let expected = if self.contains_param(*param_ty) {
                None
            } else {
                Some(*param_ty)
            };
            let ty = self.infer_expr(module, *arg, env, expected);
            self.unify(*param_ty, ty, &mut subs);
            arg_tys.push(ty);
        }
        for ((arg, param_ty), arg_ty) in args.iter().zip(params.iter()).zip(arg_tys.iter()) {
            let expected_ty = self.substitute(*param_ty, &subs);
            if self.contains_param(expected_ty) {
                continue;
            }
            if tree.kind(*arg) == NodeKind::Literal {
                let ty = self.infer_expr(module, *arg, env, Some(expected_ty));
                self.expect_ty(tree.span(*arg), ty, expected_ty);
            } else if self.is_unsizing_of(*arg_ty, expected_ty) {
                // `&array` against a `&[T]` formal: accepted (MIR
                // lowers the unsizing conversion).
            } else {
                self.expect_ty(tree.span(*arg), *arg_ty, expected_ty);
            }
        }
        // The use site's expected type resolves return-position
        // parameters the arguments did not (associated constructors:
        // `let v: Vec<int> = Vec::new()`, `HashMap::new()`). Receiver
        // and argument unification run first, so `expected` only fills
        // parameters that are still open; a conflicting expectation
        // fails the ordinary `expect_ty` at the use site (or the
        // enclosing return check) instead of silently retyping the
        // call.
        // For async calls the use-site expectation is a handle type:
        // peel `JoinHandle<R>` to `R` for return unification.
        let expected_inner = if wrap_handle {
            expected.and_then(|exp| match self.interner.get(exp).clone() {
                Ty::Adt(id, args) if Some(id) == self.join_handle_id() && args.len() == 1 => {
                    Some(args[0])
                }
                _ => None,
            })
        } else {
            expected
        };
        if let Some(exp) = expected_inner {
            let ret = self.substitute(sig.ret, &subs);
            if self.contains_param(ret) {
                self.unify(ret, exp, &mut subs);
            }
        }
        // Propagate resolved inference variables back into the
        // receiver local's binding (`let mut v = Vec::new()` then
        // `v.push(41)` retypes `v` as `Vec<int>`), so later reads
        // don't keep the unresolved placeholder. Only variables at
        // or beyond the enclosing function's own parameter scope
        // are inference variables; the function's declared type
        // parameters are never substituted here.
        if let Some(name) = recv_name
            && let Some(current) = self.current_fn
        {
            let scope_params = self.fn_scope_names(current).len() as u32;
            let filtered: std::collections::HashMap<u32, TyId> = subs
                .iter()
                .filter(|(index, _)| **index >= scope_params)
                .map(|(index, ty)| (*index, *ty))
                .collect();
            if !filtered.is_empty() {
                for scope in env.scopes.iter_mut().rev() {
                    let Some(old_ty) = scope.get(name).map(|binding| binding.ty) else {
                        continue;
                    };
                    let new_ty = self.substitute(old_ty, &filtered);
                    if let Some(binding) = scope.get_mut(name) {
                        binding.ty = new_ty;
                    }
                    break;
                }
            }
        }
        self.check_call_bounds(fn_id, &subs, tree.span(node));
        let ret = self.substitute(sig.ret, &subs);
        if wrap_handle && let Some(handle) = self.join_handle_id() {
            self.interner.intern(Ty::Adt(handle, vec![ret]))
        } else {
            ret
        }
    }

    fn call_typed_value(
        &mut self,
        module: ModuleId,
        _node: NodeId,
        callee_ty: TyId,
        args: &[NodeId],
        env: &mut Env,
        span: Span,
    ) -> TyId {
        match self.interner.get(callee_ty).clone() {
            Ty::Fn(params, ret) => {
                let tree = self.tree_of(module);
                if args.len() != params.len() {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E2006",
                            format!("expected {} arguments, found {}", params.len(), args.len()),
                            tree.span(_node),
                        )
                        .with_primary_label("wrong number of arguments"),
                    );
                }
                for (arg, param_ty) in args.iter().zip(params.iter()) {
                    let ty = self.infer_expr(module, *arg, env, Some(*param_ty));
                    self.expect_ty(tree.span(*arg), ty, *param_ty);
                }
                ret
            }
            Ty::Error => {
                self.infer_args_discarded(module, args, env);
                self.error_ty()
            }
            other => {
                let name = self.ty_name(callee_ty);
                let _ = other;
                self.diag("E2010", format!("`{name}` is not callable"), span);
                self.infer_args_discarded(module, args, env);
                self.error_ty()
            }
        }
    }

    fn infer_args_discarded(&mut self, module: ModuleId, args: &[NodeId], env: &mut Env) {
        for arg in args {
            self.infer_expr(module, *arg, env, None);
        }
    }

    /// Argument/return types for intrinsic `string` methods:
    /// `(params after self, return type)`.
    fn string_method_sig(&mut self, name: &str) -> Option<(Vec<TyId>, TyId)> {
        let char_ty = self.interner.prim(Ty::Char);
        let u8_ty = self.interner.prim(Ty::U8);
        let int_ty = self.interner.int_ty();
        let string_ty = self.interner.prim(Ty::String);
        let str_inner = self.interner.prim(Ty::Str);
        let ref_str = self.interner.intern(Ty::Ref {
            mutable: false,
            inner: str_inner,
        });
        let bool_ty = self.interner.prim(Ty::Bool);
        let vec_of = |checker: &mut Self, elem: TyId| {
            let vec_id = checker.prelude.get("Vec").copied()?;
            Some(checker.interner.intern(Ty::Adt(vec_id, vec![elem])))
        };
        let option_of = |checker: &mut Self, elem: TyId| {
            let id = checker.prelude.get("Option").copied()?;
            Some(checker.interner.intern(Ty::Adt(id, vec![elem])))
        };
        Some(match name {
            "is_empty" => (vec![], bool_ty),
            "as_str" => (vec![], ref_str),
            "push" => (vec![char_ty], self.unit_ty()),
            "push_str" => (vec![ref_str], self.unit_ty()),
            "chars" => (vec![], vec_of(self, char_ty)?),
            "bytes" => {
                let slice = self.interner.intern(Ty::Slice(u8_ty));
                let ret = self.interner.intern(Ty::Ref {
                    mutable: false,
                    inner: slice,
                });
                (vec![], ret)
            }
            "split" => (vec![ref_str], vec_of(self, string_ty)?),
            "trim" => {
                let ret = self.interner.intern(Ty::Ref {
                    mutable: false,
                    inner: str_inner,
                });
                (vec![], ret)
            }
            "find" => (vec![ref_str], option_of(self, int_ty)?),
            "replace" => (vec![ref_str, ref_str], string_ty),
            "to_string" => (vec![], string_ty),
            _ => return None,
        })
    }

    fn infer_method_call(
        &mut self,
        module: ModuleId,
        node: NodeId,
        callee: NodeId,
        args: &[NodeId],
        env: &mut Env,
        expected: Option<TyId>,
    ) -> TyId {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let recv_children = syntax::child_nodes(tree, callee);
        let Some(recv) = recv_children.first().copied() else {
            return self.error_ty();
        };
        let (field_name, field_span) = field_token_of(self, module, callee)
            .unwrap_or_else(|| (String::new(), tree.span(callee)));
        let recv_ty = self.infer_expr(module, recv, env, None);
        // A plain variable receiver: its binding can absorb the
        // call's resolved inference variables (see `call_fn`).
        let recv_name: Option<String> = if tree.kind(recv) == NodeKind::PathExpr {
            let segments = syntax::path_segments(tree, source, recv);
            if segments.len() == 1 {
                Some(segments[0].0.clone())
            } else {
                None
            }
        } else {
            None
        };
        // Intrinsic `.len()` on arrays, slices and strings.
        if field_name == "len" {
            let derefed = match self.interner.get(recv_ty).clone() {
                Ty::Ref { inner, .. } => inner,
                _ => recv_ty,
            };
            if matches!(
                self.interner.get(derefed),
                Ty::Array(..) | Ty::Slice(_) | Ty::Str | Ty::String
            ) {
                if !args.is_empty() {
                    self.diag(
                        "E2006",
                        format!("expected 0 arguments, found {}", args.len()),
                        field_span,
                    );
                }
                self.infer_args_discarded(module, args, env);
                return self.interner.int_ty();
            }
        }
        // `to_string()` on primitive receivers (std::fmt): deterministic
        // formatting via the ToString rvalue.
        if field_name == "to_string" {
            let derefed = match self.interner.get(recv_ty).clone() {
                Ty::Ref { inner, .. } => inner,
                _ => recv_ty,
            };
            let prim = self.interner.get(derefed).clone();
            if prim.is_numeric() || matches!(prim, Ty::Bool | Ty::Char) {
                if !args.is_empty() {
                    self.diag(
                        "E2006",
                        format!("expected 0 arguments, found {}", args.len()),
                        field_span,
                    );
                }
                self.infer_args_discarded(module, args, env);
                return self.interner.prim(Ty::String);
            }
        }
        // Intrinsic wrapping/saturating arithmetic on integral
        // receivers: `x.wrapping_add(y)`, `x.saturating_neg()`, ...
        // Lowered to unchecked/saturating binary ops in MIR.
        if matches!(
            field_name.as_str(),
            "wrapping_add"
                | "wrapping_sub"
                | "wrapping_mul"
                | "wrapping_neg"
                | "saturating_add"
                | "saturating_sub"
                | "saturating_mul"
                | "saturating_neg"
        ) {
            let derefed = match self.interner.get(recv_ty).clone() {
                Ty::Ref { inner, .. } => inner,
                _ => recv_ty,
            };
            if self.interner.get(derefed).is_integral_no_char() {
                let binary = !field_name.ends_with("neg");
                let expected_args = if binary { 1 } else { 0 };
                if args.len() != expected_args {
                    self.diag(
                        "E2006",
                        format!("expected {} arguments, found {}", expected_args, args.len()),
                        field_span,
                    );
                    self.infer_args_discarded(module, args, env);
                } else if binary {
                    let ty = self.infer_expr(module, args[0], env, Some(derefed));
                    self.expect_ty(tree.span(args[0]), ty, derefed);
                }
                return derefed;
            }
        }
        // Intrinsic `string` methods (std::string surface): typed here,
        // lowered to string rvalues in MIR.
        {
            let derefed_str = match self.interner.get(recv_ty).clone() {
                Ty::Ref { inner, .. } => inner,
                _ => recv_ty,
            };
            let is_string = matches!(self.interner.get(derefed_str), Ty::String);
            let is_str = matches!(self.interner.get(derefed_str), Ty::Str);
            // Mutating ops need an owned `string`; readers accept `&str`.
            let string_ok =
                is_string || (is_str && !matches!(field_name.as_str(), "push" | "push_str"));
            // `parse::<T>()`: the turbofish type decides the result;
            // only int/float/bool are parseable (std::string surface).
            if string_ok && field_name == "parse" {
                if !args.is_empty() {
                    self.diag(
                        "E2006",
                        format!("expected 0 arguments, found {}", args.len()),
                        field_span,
                    );
                    self.infer_args_discarded(module, args, env);
                }
                let turbo = syntax::first_child_of_kind(tree, callee, NodeKind::GenericArgs)
                    .and_then(|ga| syntax::child_nodes(tree, ga).first().copied());
                let Some(type_node) = turbo else {
                    self.diag(
                        "E2009",
                        "parse requires a type argument, e.g. `parse::<int>()`".to_string(),
                        field_span,
                    );
                    return self.error_ty();
                };
                self.current_module = module;
                let elem_ty = self.resolve_ty(module, type_node, false);
                self.current_module = self.graph.root;
                let supported =
                    matches!(self.interner.get(elem_ty), Ty::Int | Ty::Float | Ty::Bool);
                if !supported {
                    self.diag(
                        "E2009",
                        format!(
                            "cannot parse `{}`: only int, float, and bool are supported",
                            self.ty_name(elem_ty)
                        ),
                        field_span,
                    );
                    return self.error_ty();
                }
                return match self.prelude.get("Option").copied() {
                    Some(id) => self.interner.intern(Ty::Adt(id, vec![elem_ty])),
                    None => self.error_ty(),
                };
            }
            if string_ok && let Some((params, ret)) = self.string_method_sig(&field_name) {
                if args.len() != params.len() {
                    self.diag(
                        "E2006",
                        format!("expected {} arguments, found {}", params.len(), args.len()),
                        field_span,
                    );
                    self.infer_args_discarded(module, args, env);
                } else {
                    for (arg, param_ty) in args.iter().zip(params.iter()) {
                        let ty = self.infer_expr(module, *arg, env, Some(*param_ty));
                        self.expect_ty(tree.span(*arg), ty, *param_ty);
                    }
                }
                return ret;
            }
        }
        // Intrinsic copy-out: `x.to_owned()` / `x.into_owned()` on a
        // reference copies the pointee into the owned tier. This is the
        // only way an arena value leaves its block (E4007 otherwise).
        if matches!(field_name.as_str(), "to_owned" | "into_owned") {
            if let Ty::Ref { inner, .. } = self.interner.get(recv_ty).clone() {
                if !args.is_empty() {
                    self.diag(
                        "E2006",
                        format!("expected 0 arguments, found {}", args.len()),
                        field_span,
                    );
                }
                self.infer_args_discarded(module, args, env);
                return inner;
            }
            self.diagnostics.push(
                Diagnostic::error(
                    "E2009",
                    format!(
                        "`{}` needs a borrowed receiver, found `{}`",
                        field_name,
                        self.ty_name(recv_ty)
                    ),
                    field_span,
                )
                .with_primary_label("copy out through a reference: `(&value).to_owned()`"),
            );
            self.infer_args_discarded(module, args, env);
            return self.error_ty();
        }
        // `Self` receiver inside a trait default method: dispatch through
        // the trait's own (or an inherited) declaration. The receiver may
        // be `&Self`, hence the peel.
        let bare_recv = match self.interner.get(recv_ty).clone() {
            Ty::Ref { inner, .. } => inner,
            // `Box<dyn Trait>` receiver: dispatch like `&dyn Trait`.
            Ty::Adt(id, args)
                if Some(id) == self.prelude.get("Box").copied() && args.len() == 1 =>
            {
                args[0]
            }
            _ => recv_ty,
        };
        if matches!(self.interner.get(bare_recv), Ty::Param(0))
            && let Some(current) = self.current_fn
            && let Some(trait_id) = self.fns[current].trait_id
            && let Some(fn_id) = self.trait_method_in_chain(trait_id, &field_name)
        {
            return self.call_fn(
                module,
                node,
                fn_id,
                args,
                env,
                true,
                Some(recv_ty),
                recv_name.as_deref(),
                expected,
            );
        }
        // A type-parameter receiver whose bound provides the method
        // (`fn total<T: Area>(x: T) { x.area() }`): dispatch through the
        // bounding trait's declaration; MIR resolves the concrete impl.
        if let Ty::Param(index) = self.interner.get(bare_recv).clone()
            && let Some(current) = self.current_fn
        {
            let mut candidates = self.fns[current].bounds.clone();
            if let Some(owner_trait) = self.fns[current].trait_id {
                candidates.extend(self.traits[owner_trait.0 as usize].bounds.iter().cloned());
            }
            for bound in &candidates {
                if bound.param == index
                    && let Some(fn_id) = self.trait_method_in_chain(bound.trait_id, &field_name)
                {
                    return self.call_fn(
                        module,
                        node,
                        fn_id,
                        args,
                        env,
                        true,
                        Some(recv_ty),
                        recv_name.as_deref(),
                        expected,
                    );
                }
            }
        }
        // `dyn Trait` receiver: dispatch through the trait declaration;
        // MIR emits the vtable call. Trait arguments seed the result.
        if let Ty::Dyn(trait_id, trait_args) = self.interner.get(bare_recv).clone()
            && let Some(fn_id) = self.trait_method_in_chain(trait_id, &field_name)
        {
            let result = self.call_fn(
                module,
                node,
                fn_id,
                args,
                env,
                true,
                Some(recv_ty),
                recv_name.as_deref(),
                expected,
            );
            let mut seed: std::collections::HashMap<u32, TyId> = std::collections::HashMap::new();
            seed.insert(0, bare_recv);
            for (index, arg) in trait_args.iter().enumerate() {
                seed.insert(index as u32 + 1, *arg);
            }
            return self.substitute(result, &seed);
        }
        // `Nursery::spawn_async` takes a direct async call (MIR turns
        // it into a nursery-owned spawned closure); anything else is
        // rejected here rather than silently detached. Scoped to the
        // real `std::thread::Nursery` receiver so a user type's own
        // `spawn_async` method is unaffected.
        let is_nursery_recv = matches!(
            self.interner.get(bare_recv),
            Ty::Adt(id, _) if self.adts[id.0 as usize].name == "Nursery"
                && self.adts[id.0 as usize].module.is_some_and(|m| {
                    self.graph.modules[m.0 as usize].path
                        == ["std".to_string(), "thread".to_string()]
                })
        );
        if field_name == "spawn_async" && is_nursery_recv && args.len() == 1 {
            let direct_async_call = args.first().is_some_and(|arg| {
                tree.kind(*arg) == NodeKind::Call
                    && syntax::child_nodes(tree, *arg)
                        .first()
                        .is_some_and(|callee| tree.kind(*callee) == NodeKind::PathExpr)
                    && syntax::child_nodes(tree, *arg)
                        .first()
                        .and_then(|callee| {
                            let segments: Vec<(String, Span)> =
                                syntax::path_segments(tree, source, *callee)
                                    .into_iter()
                                    .map(|(text, span, _)| (text, span))
                                    .collect();
                            match self.resolve_path(module, &segments, false) {
                                Some(Resolved::Fn(id)) => Some(self.is_async_fn(id)),
                                _ => None,
                            }
                        })
                        .unwrap_or(false)
            });
            if !direct_async_call {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E2009",
                        "`spawn_async` expects a direct async call, e.g. `n.spawn_async(fetch(url))`",
                        args.first().map(|a| tree.span(*a)).unwrap_or(field_span),
                    )
                    .with_primary_label("not an async call"),
                );
                // One root cause, one diagnostic: do not also unify the
                // argument against `JoinHandle<R>` (a plain call's `int`
                // result would add a cascading E2009). Still infer the
                // argument so errors inside it surface.
                self.infer_args_discarded(module, args, env);
                return self.unit_ty();
            }
        }
        match self.lookup_method(recv_ty, &field_name) {
            MethodLookup::Found { fn_id, .. } => {
                return self.call_fn(
                    module,
                    node,
                    fn_id,
                    args,
                    env,
                    true,
                    Some(recv_ty),
                    recv_name.as_deref(),
                    expected,
                );
            }
            MethodLookup::Ambiguous(traits) => {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E3006",
                        format!(
                            "method `{field_name}` is provided by multiple traits ({})",
                            traits.join(", ")
                        ),
                        field_span,
                    )
                    .with_primary_label("ambiguous method")
                    .with_help(
                        "add an inherent method on the receiver type, or call through a trait-qualified path",
                    ),
                );
                self.infer_args_discarded(module, args, env);
                return self.error_ty();
            }
            MethodLookup::Missing => {}
        }
        if self.is_error_ty(recv_ty) {
            self.infer_args_discarded(module, args, env);
            return self.error_ty();
        }
        let ty_name = self.ty_name(recv_ty);
        self.diagnostics.push(
            Diagnostic::error(
                "E2019",
                format!("no method `{field_name}` on `{ty_name}`"),
                field_span,
            )
            .with_primary_label("unknown method"),
        );
        let _ = source;
        self.infer_args_discarded(module, args, env);
        self.error_ty()
    }

    fn infer_field_value(&mut self, module: ModuleId, node: NodeId, env: &mut Env) -> TyId {
        let tree = self.tree_of(module);
        let recv = syntax::child_nodes(tree, node).first().copied();
        let Some(recv) = recv else {
            return self.error_ty();
        };
        let (field_name, field_span) =
            field_token_of(self, module, node).unwrap_or_else(|| (String::new(), tree.span(node)));
        let recv_ty = self.infer_expr(module, recv, env, None);
        // `.await` on a join handle (from an async call or a spawn)
        // joins it and yields the task's return type.
        if field_name == "await" {
            let bare = match self.interner.get(recv_ty).clone() {
                Ty::Ref { inner, .. } => inner,
                _ => recv_ty,
            };
            if let Ty::Adt(id, args) = self.interner.get(bare).clone()
                && Some(id) == self.join_handle_id()
                && args.len() == 1
            {
                return args[0];
            }
        }
        match self.interner.get(recv_ty).clone() {
            Ty::Tuple(elems) => {
                if let Ok(index) = field_name.parse::<usize>()
                    && let Some(elem) = elems.get(index)
                {
                    return *elem;
                }
                self.diag(
                    "E2011",
                    format!("no field `{field_name}` on a tuple"),
                    field_span,
                );
                self.error_ty()
            }
            Ty::Ref { inner, .. } => {
                // Re-dispatch on the inner type via a fresh recv type.
                match self.interner.get(inner).clone() {
                    Ty::Adt(id, args)
                        if Some(id) == self.prelude.get("Box").copied()
                            && args.len() == 1
                            && let Ty::Adt(inner_id, _) = self.interner.get(args[0]).clone() =>
                    {
                        self.adt_field_ty(module, inner_id, &field_name, field_span, args[0])
                    }
                    Ty::Adt(id, _) => {
                        self.adt_field_ty(module, id, &field_name, field_span, recv_ty)
                    }
                    _ => self.unknown_field(field_span, &field_name, recv_ty),
                }
            }
            Ty::Adt(id, args) => {
                // `Box<Concrete>` field access autoderefs to the pointee.
                if Some(id) == self.prelude.get("Box").copied()
                    && args.len() == 1
                    && let Ty::Adt(inner_id, _) = self.interner.get(args[0]).clone()
                {
                    return self.adt_field_ty(module, inner_id, &field_name, field_span, args[0]);
                }
                self.adt_field_ty(module, id, &field_name, field_span, recv_ty)
            }
            Ty::Error => self.error_ty(),
            other => {
                let _ = other;
                self.unknown_field(field_span, &field_name, recv_ty)
            }
        }
    }

    fn adt_field_ty(
        &mut self,
        _module: ModuleId,
        adt: AdtId,
        field_name: &str,
        field_span: Span,
        recv_ty: TyId,
    ) -> TyId {
        let def = &self.adts[adt.0 as usize];
        if let Some(field) = def.fields.iter().find(|field| field.name == field_name) {
            // Instantiate generic payloads from the receiver's arguments.
            let recv_args: Vec<TyId> = match self.interner.get(recv_ty).clone() {
                Ty::Adt(_, args) => args,
                Ty::Ref { inner, .. } => match self.interner.get(inner).clone() {
                    Ty::Adt(_, args) => args,
                    _ => Vec::new(),
                },
                _ => Vec::new(),
            };
            let subs: std::collections::HashMap<u32, TyId> = recv_args
                .into_iter()
                .enumerate()
                .map(|(index, ty)| (index as u32, ty))
                .collect();
            return self.substitute(field.ty, &subs);
        }
        self.unknown_field(field_span, field_name, recv_ty)
    }

    fn unknown_field(&mut self, span: Span, field_name: &str, recv_ty: TyId) -> TyId {
        let ty_name = self.ty_name(recv_ty);
        self.diagnostics.push(
            Diagnostic::error(
                "E2011",
                format!("no field `{field_name}` on `{ty_name}`"),
                span,
            )
            .with_primary_label("unknown field"),
        );
        self.error_ty()
    }

    fn infer_index(&mut self, module: ModuleId, node: NodeId, env: &mut Env) -> TyId {
        let tree = self.tree_of(module);
        let children = syntax::child_nodes(tree, node);
        let (Some(base), Some(index)) = (children.first(), children.get(1)) else {
            return self.error_ty();
        };
        let base_ty = self.infer_expr(module, *base, env, None);
        let int_ty = self.interner.int_ty();
        let index_ty = self.infer_expr(module, *index, env, Some(int_ty));
        if !self.is_error_ty(index_ty) && index_ty != int_ty {
            self.expect_ty(tree.span(*index), index_ty, int_ty);
        }
        let unwrapped = match self.interner.get(base_ty).clone() {
            Ty::Ref { inner, .. } => inner,
            other => {
                let _ = other;
                base_ty
            }
        };
        match self.interner.get(unwrapped).clone() {
            Ty::Slice(elem) | Ty::Array(elem, _) => elem,
            Ty::Str => {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E2021",
                        "cannot index `str` with a number".to_string(),
                        tree.span(*base),
                    )
                    .with_primary_label("`str` is UTF-8, not bytes (R10)")
                    .with_help("use `.chars()` or `.bytes()`"),
                );
                self.error_ty()
            }
            Ty::Adt(id, args) if Some(id) == self.prelude.get("Vec").copied() => {
                args.first().copied().unwrap_or_else(|| self.error_ty())
            }
            Ty::RawPtr { inner, .. } => {
                if env.unsafe_depth == 0 {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E5001",
                            "raw pointer indexing is only allowed in `unsafe`".to_string(),
                            tree.span(*base),
                        )
                        .with_primary_label("indexing outside `unsafe`")
                        .with_help("wrap this expression in `unsafe { ... }`"),
                    );
                }
                inner
            }
            Ty::Error => self.error_ty(),
            Ty::Adt(..) => {
                // Trait indexing: `Index` for reads, `IndexMut` for writes.
                let trait_name = if self.index_write_context {
                    "IndexMut"
                } else {
                    "Index"
                };
                match self.trait_impl_args(trait_name, unwrapped) {
                    Some(args) => match args.first().copied() {
                        Some(elem) => elem,
                        None => self.error_ty(),
                    },
                    None => {
                        if self.index_write_context
                            && self.trait_impl_args("Index", unwrapped).is_some()
                        {
                            self.diagnostics.push(
                                Diagnostic::error(
                                    "E2008",
                                    format!(
                                        "cannot assign through `{}`: it implements `Index` but not `IndexMut`",
                                        self.ty_name(unwrapped)
                                    ),
                                    tree.span(node),
                                )
                                .with_primary_label("immutable index")
                                .with_help("implement `IndexMut` to assign through indexing"),
                            );
                            self.error_ty()
                        } else {
                            let name = self.ty_name(base_ty);
                            self.diag("E2021", format!("cannot index `{name}`"), tree.span(*base));
                            self.error_ty()
                        }
                    }
                }
            }
            _ => {
                let name = self.ty_name(base_ty);
                self.diag("E2021", format!("cannot index `{name}`"), tree.span(*base));
                self.error_ty()
            }
        }
    }

    fn infer_array(
        &mut self,
        module: ModuleId,
        node: NodeId,
        env: &mut Env,
        expected: Option<TyId>,
    ) -> TyId {
        let tree = self.tree_of(module);
        let children = syntax::child_nodes(tree, node);
        if syntax::has_direct_token(tree, node, TokenKind::Semi) {
            let (Some(value_node), Some(count_node)) = (children.first(), children.get(1)) else {
                return self.error_ty();
            };
            let expected_elem = match expected {
                Some(exp) => match self.interner.get(exp).clone() {
                    Ty::Array(elem, _) => Some(elem),
                    _ => None,
                },
                None => None,
            };
            let elem_ty = self.infer_expr(module, *value_node, env, expected_elem);
            // Count must be an integer literal in Phase 3.
            let count_text = literal_token_text(self, module, *count_node);
            let count = count_text
                .and_then(|text| zyl_lexer::literal::parse_int(&text))
                .filter(|value| *value <= u64::MAX as u128)
                .map(|value| value as u64);
            return match count {
                Some(count) => self.interner.intern(Ty::Array(elem_ty, count)),
                None => {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E2014",
                            "array length must be a constant".to_string(),
                            tree.span(*count_node),
                        )
                        .with_primary_label("not a constant")
                        .with_help("write an integer literal, e.g. `[0; 4]`"),
                    );
                    self.interner.intern(Ty::Array(elem_ty, 0))
                }
            };
        }
        let expected_elem = match expected {
            Some(exp) => match self.interner.get(exp).clone() {
                Ty::Array(elem, count) => {
                    if count != children.len() as u64 {
                        self.diag(
                            "E2009",
                            format!(
                                "expected `{exp_name}`, found an array of {} elements",
                                children.len(),
                                exp_name = self.ty_name(exp)
                            ),
                            tree.span(node),
                        );
                    }
                    Some(elem)
                }
                _ => None,
            },
            None => None,
        };
        let mut elem_ty: Option<TyId> = expected_elem;
        for child in &children {
            let ty = self.infer_expr(module, *child, env, elem_ty);
            match elem_ty {
                Some(expected_ty) => {
                    self.expect_ty(tree.span(*child), ty, expected_ty);
                }
                None => elem_ty = Some(ty),
            }
        }
        let elem_ty = elem_ty.unwrap_or_else(|| self.error_ty());
        self.interner
            .intern(Ty::Array(elem_ty, children.len() as u64))
    }

    fn infer_struct_literal(
        &mut self,
        module: ModuleId,
        node: NodeId,
        env: &mut Env,
        expected: Option<TyId>,
    ) -> TyId {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let children = syntax::child_nodes(tree, node);
        let Some(path_node) = children.first().copied() else {
            return self.error_ty();
        };
        let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, path_node)
            .into_iter()
            .map(|(text, span, _)| (text, span))
            .collect();
        let saved = self.current_module;
        self.current_module = module;
        let resolved = self.resolve_path(module, &segments, true);
        self.current_module = saved;
        if let Some(Resolved::Variant { adt, index }) = resolved {
            return self.infer_variant_struct_literal(
                module,
                node,
                adt,
                index,
                env,
                expected,
                path_node,
                tree.span(path_node),
            );
        }
        let adt = match resolved {
            Some(Resolved::Adt(id)) => id,
            Some(Resolved::Alias(id)) => {
                let target = self.alias_value(id);
                match self.interner.get(target).clone() {
                    Ty::Adt(inner, _) => inner,
                    _ => {
                        self.infer_args_discarded(module, &children[1..], env);
                        return self.error_ty();
                    }
                }
            }
            _ => {
                for child in &children[1..] {
                    self.infer_expr(module, *child, env, None);
                }
                return self.error_ty();
            }
        };
        let fields = self.adts[adt.0 as usize].fields.clone();
        if self.refinements.contains_key(&adt) {
            let name = self.adt_name(adt).to_string();
            self.diagnostics.push(
                Diagnostic::error(
                    "E2009",
                    format!(
                        "`{name}` is a refinement type and cannot be built with a struct literal"
                    ),
                    tree.span(path_node),
                )
                .with_primary_label("the constructor is the only way in")
                .with_help(format!("write `{name}(value)` so the range check runs")),
            );
        }
        let mut provided: Vec<String> = Vec::new();
        let mut has_spread = false;
        let mut after_spread = false;
        let mut subs: std::collections::HashMap<u32, TyId> = std::collections::HashMap::new();
        let mut spread_check: Option<(NodeId, TyId)> = None;
        let mut field_checks: Vec<(crate::check::FieldDef, TyId, Span)> = Vec::new();
        // Expected whole type supplies generic arguments when present.
        let expected_args: Vec<TyId> = match expected {
            Some(exp) => match self.interner.get(exp).clone() {
                Ty::Adt(expected_id, args) if expected_id == adt => args,
                _ => Vec::new(),
            },
            None => Vec::new(),
        };
        for (index, ty) in expected_args.iter().enumerate() {
            subs.insert(index as u32, *ty);
        }
        for element in syntax::sig_children(tree, node) {
            match element {
                Element::Token(t) if tree.token(t).kind == TokenKind::DotDot => {
                    has_spread = true;
                    after_spread = true;
                }
                Element::Node(child) => {
                    if child == path_node {
                        continue;
                    }
                    if after_spread {
                        let ty = self.infer_expr(module, child, env, None);
                        spread_check = Some((child, ty));
                        after_spread = false;
                        continue;
                    }
                    if tree.kind(child) == NodeKind::FieldInit {
                        let init_ty = self.check_field_init(
                            module,
                            child,
                            adt,
                            &fields,
                            env,
                            &mut provided,
                            &subs,
                        );
                        if let Some(init_ty) = init_ty
                            && let Some((name, _)) = first_ident(self, module, child)
                            && let Some(field) = fields.iter().find(|field| field.name == name)
                        {
                            field_checks.push((field.clone(), init_ty, tree.span(child)));
                            // Unify against the declared field type.
                            let field_ty = field.ty;
                            self.unify(field_ty, init_ty, &mut subs);
                        }
                    } else {
                        self.infer_expr(module, child, env, None);
                    }
                }
                _ => {}
            }
        }
        if !has_spread
            && let Some(missing) = fields.iter().find(|field| !provided.contains(&field.name))
        {
            self.diagnostics.push(
                Diagnostic::error(
                    "E2012",
                    format!("missing field `{}` in struct literal", missing.name),
                    tree.span(node),
                )
                .with_primary_label("field not initialized")
                .with_help("set every field, or end with `..base` to fill the rest"),
            );
        }
        // Second pass: verify each initializer against the now-substituted
        // field type (catches conflicting generic arguments).
        for (field, init_ty, span) in &field_checks {
            let expected_ty = self.substitute(field.ty, &subs);
            if !self.contains_param(expected_ty) {
                self.expect_ty(*span, *init_ty, expected_ty);
            }
        }
        let generic_count = self.adts[adt.0 as usize].generic_params;
        let whole_args: Vec<TyId> = (0..generic_count)
            .map(|index| {
                subs.get(&(index as u32))
                    .copied()
                    .unwrap_or_else(|| self.error_ty())
            })
            .collect();
        let adt_bounds = self.adts[adt.0 as usize].bounds.clone();
        if !adt_bounds.is_empty() {
            self.enforce_bounds(&adt_bounds, &subs, tree.span(node));
        }
        let whole = self.interner.intern(Ty::Adt(adt, whole_args));
        if let Some((spread_node, spread_ty)) = spread_check {
            self.expect_ty(tree.span(spread_node), spread_ty, whole);
        }
        whole
    }

    #[allow(clippy::too_many_arguments)]
    fn infer_variant_struct_literal(
        &mut self,
        module: ModuleId,
        node: NodeId,
        adt: AdtId,
        index: usize,
        env: &mut Env,
        expected: Option<TyId>,
        path_node: NodeId,
        path_span: Span,
    ) -> TyId {
        let tree = self.tree_of(module);
        let variant = self.adts[adt.0 as usize].variants[index].clone();
        let fields = variant.fields;
        let mut provided: Vec<String> = Vec::new();
        let mut subs: std::collections::HashMap<u32, TyId> = std::collections::HashMap::new();
        if let Some(exp) = expected
            && let Ty::Adt(expected_id, args) = self.interner.get(exp).clone()
            && expected_id == adt
        {
            for (index, ty) in args.iter().enumerate() {
                subs.insert(index as u32, *ty);
            }
        }
        let mut field_checks: Vec<(crate::check::FieldDef, TyId, Span)> = Vec::new();
        for element in syntax::sig_children(tree, node) {
            match element {
                Element::Token(t) if tree.token(t).kind == TokenKind::DotDot => {
                    self.diag(
                        "E2011",
                        "`..` spread is not allowed in a variant literal".to_string(),
                        tree.token(t).span,
                    );
                }
                Element::Node(child) => {
                    if child == path_node {
                        continue;
                    }
                    if tree.kind(child) == NodeKind::FieldInit {
                        let init_ty = self.check_field_init(
                            module,
                            child,
                            adt,
                            &fields,
                            env,
                            &mut provided,
                            &subs,
                        );
                        if let Some(init_ty) = init_ty
                            && let Some((name, _)) = first_ident(self, module, child)
                            && let Some(field) = fields.iter().find(|field| field.name == name)
                        {
                            field_checks.push((field.clone(), init_ty, tree.span(child)));
                            let formal = match &field.payload {
                                Some(crate::check::PayloadTy::Generic(index)) => {
                                    self.interner.intern(Ty::Param(*index as u32))
                                }
                                _ => field.ty,
                            };
                            self.unify(formal, init_ty, &mut subs);
                        }
                    } else {
                        self.infer_expr(module, child, env, None);
                    }
                }
                _ => {}
            }
        }
        if let Some(missing) = fields.iter().find(|field| !provided.contains(&field.name)) {
            let name = self.adt_name(adt).to_string();
            self.diagnostics.push(
                Diagnostic::error(
                    "E2012",
                    format!(
                        "missing field `{}` in `{name}::{}` literal",
                        missing.name, variant.name
                    ),
                    path_span,
                )
                .with_primary_label("field not initialized"),
            );
        }
        for (field, init_ty, span) in &field_checks {
            let formal = match &field.payload {
                Some(crate::check::PayloadTy::Generic(index)) => {
                    self.interner.intern(Ty::Param(*index as u32))
                }
                _ => field.ty,
            };
            let expected_ty = self.substitute(formal, &subs);
            if !self.contains_param(expected_ty) {
                self.expect_ty(*span, *init_ty, expected_ty);
            }
        }
        let generic_count = self.adts[adt.0 as usize].generic_params;
        let whole_args: Vec<TyId> = (0..generic_count)
            .map(|index| {
                subs.get(&(index as u32))
                    .copied()
                    .unwrap_or_else(|| self.error_ty())
            })
            .collect();
        self.interner.intern(Ty::Adt(adt, whole_args))
    }

    #[allow(clippy::too_many_arguments)]
    fn check_field_init(
        &mut self,
        module: ModuleId,
        field_init: NodeId,
        _adt: AdtId,
        fields: &[crate::check::FieldDef],
        env: &mut Env,
        provided: &mut Vec<String>,
        subs: &std::collections::HashMap<u32, TyId>,
    ) -> Option<TyId> {
        let tree = self.tree_of(module);
        let (name, name_span) = first_ident(self, module, field_init)?;
        if provided.contains(&name) {
            self.diag("E2011", format!("field `{name}` is set twice"), name_span);
            return None;
        }
        provided.push(name.clone());
        let Some(field) = fields.iter().find(|field| field.name == name) else {
            self.diagnostics.push(
                Diagnostic::error("E2011", format!("no field named `{name}`"), name_span)
                    .with_primary_label("unknown field"),
            );
            if let Some(expr) = syntax::child_nodes(tree, field_init).first() {
                self.infer_expr(module, *expr, env, None);
            }
            return None;
        };
        let field_ty = self.substitute(field.ty, subs);
        let generic = self.contains_param(field_ty);
        if let Some(expr) = syntax::child_nodes(tree, field_init).first() {
            let expected = if generic { None } else { Some(field_ty) };
            let ty = self.infer_expr(module, *expr, env, expected);
            if !generic {
                self.expect_ty(tree.span(*expr), ty, field_ty);
            }
            Some(ty)
        } else {
            // Shorthand: a variable of the same name.
            match env.lookup(&name).cloned() {
                Some(binding) => {
                    if !generic {
                        self.expect_ty(name_span, binding.ty, field_ty);
                    }
                    Some(binding.ty)
                }
                None => {
                    let candidates = self.candidate_names(module);
                    self.report_unknown(module, &name, name_span, &candidates);
                    None
                }
            }
        }
    }
}

fn field_token_of(checker: &Checker, module: ModuleId, node: NodeId) -> Option<(String, Span)> {
    let tree = checker.tree_of(module);
    let source = checker.source_of(module);
    let mut found = None;
    for element in syntax::sig_children(tree, node) {
        if let Element::Token(t) = element {
            let token = tree.token(t);
            if token.kind == TokenKind::Ident || token.kind == TokenKind::Int {
                found = Some((token.text(source).to_string(), token.span));
            }
        }
    }
    found
}

fn literal_token_text(checker: &Checker, module: ModuleId, node: NodeId) -> Option<String> {
    let tree = checker.tree_of(module);
    let source = checker.source_of(module);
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

impl<'g> Checker<'g> {
    fn infer_binary(
        &mut self,
        module: ModuleId,
        node: NodeId,
        env: &mut Env,
        expected: Option<TyId>,
    ) -> TyId {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let children = syntax::child_nodes(tree, node);
        let (Some(lhs), Some(rhs)) = (children.first().copied(), children.get(1).copied()) else {
            return self.error_ty();
        };
        // Operator token: the direct token with binding power (or `as`).
        let op = syntax::sig_children(tree, node)
            .into_iter()
            .find_map(|element| {
                if let Element::Token(t) = element {
                    let token = tree.token(t);
                    if prec::infix_binding(token.kind).is_some() {
                        return Some((token.kind, token.span, token.text(source).to_string()));
                    }
                }
                None
            });
        let Some((op_kind, op_span, op_text)) = op else {
            return self.error_ty();
        };

        if op_kind == TokenKind::Keyword(Keyword::As) {
            let from = self.infer_expr(module, lhs, env, None);
            let to = self.resolve_ty(module, rhs, false);
            let from_kind = self.interner.get(from).clone();
            let to_kind = self.interner.get(to).clone();
            // Raw pointers live behind the `unsafe` door: creating one from
            // a reference and forging a reference from one are both
            // `unsafe`-only (Tier 3, never available to the safe subset).
            let ref_to_raw = matches!((&from_kind, &to_kind), (Ty::Ref { .. }, Ty::RawPtr { .. }));
            let raw_to_ref = matches!((&from_kind, &to_kind), (Ty::RawPtr { .. }, Ty::Ref { .. }));
            if env.unsafe_depth == 0 && ref_to_raw {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E5002",
                        "raw pointer cannot be created in safe code".to_string(),
                        op_span,
                    )
                    .with_primary_label("this cast needs `unsafe`")
                    .with_help(
                        "wrap the cast in `unsafe { ... }` and document the pointer's validity",
                    ),
                );
            } else if env.unsafe_depth == 0 && raw_to_ref {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E5002",
                        "a reference cannot be forged from a raw pointer in safe code".to_string(),
                        op_span,
                    )
                    .with_primary_label("this cast needs `unsafe`")
                    .with_help("wrap the cast in `unsafe { ... }`; the caller must know the pointer is valid"),
                );
            }
            let raw_to_int = matches!(&from_kind, Ty::RawPtr { .. })
                && matches!(
                    &to_kind,
                    Ty::Int
                        | Ty::I8
                        | Ty::I16
                        | Ty::I32
                        | Ty::I128
                        | Ty::U8
                        | Ty::U16
                        | Ty::U32
                        | Ty::U64
                        | Ty::U128
                );
            let int_to_raw = matches!(
                &from_kind,
                Ty::Int
                    | Ty::I8
                    | Ty::I16
                    | Ty::I32
                    | Ty::I128
                    | Ty::U8
                    | Ty::U16
                    | Ty::U32
                    | Ty::U64
                    | Ty::U128
            ) && matches!(&to_kind, Ty::RawPtr { .. });
            if env.unsafe_depth == 0 && raw_to_int {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E5002",
                        "a raw pointer address cannot be observed in safe code".to_string(),
                        op_span,
                    )
                    .with_primary_label("this cast needs `unsafe`")
                    .with_help("wrap the cast in `unsafe { ... }`"),
                );
            } else if env.unsafe_depth == 0 && int_to_raw {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E5002",
                        "a raw pointer cannot be forged from an integer in safe code".to_string(),
                        op_span,
                    )
                    .with_primary_label("this cast needs `unsafe`")
                    .with_help("wrap the cast in `unsafe { ... }`; the caller must know the address is valid"),
                );
            }
            if !self.cast_is_valid(from, to) {
                let from_name = self.ty_name(from);
                let to_name = self.ty_name(to);
                self.diagnostics.push(
                    Diagnostic::error(
                        "E2009",
                        format!("cannot cast `{from_name}` to `{to_name}` with `as`"),
                        op_span,
                    )
                    .with_primary_label("explicit conversion is not defined between these types"),
                );
            }
            return to;
        }

        if prec::is_assignment(op_kind) {
            return self.infer_assignment(module, node, lhs, rhs, op_kind, op_span, env);
        }

        // Literals are context-typed: a literal operand takes the other
        // side's type (so `b == 32` checks 32 as u8, R3), and a literal
        // left operand takes the right side's type.
        let is_logic = matches!(op_kind, TokenKind::AmpAmp | TokenKind::PipePipe);
        let (lhs_ty, rhs_ty) = if is_logic {
            let lhs_ty = self.infer_expr(module, lhs, env, None);
            let rhs_ty = self.infer_expr(module, rhs, env, None);
            (lhs_ty, rhs_ty)
        } else if self.tree_of(module).kind(lhs) == NodeKind::Literal {
            let rhs_ty = self.infer_expr(module, rhs, env, None);
            let lhs_ty = if matches!(op_kind, TokenKind::EqEq | TokenKind::BangEq)
                && matches!(self.interner.get(rhs_ty), Ty::RawPtr { .. })
            {
                // `0 == p`: the zero literal compares against the pointer.
                self.infer_expr(module, lhs, env, None)
            } else {
                self.infer_expr(module, lhs, env, expected.or(Some(rhs_ty)))
            };
            (lhs_ty, rhs_ty)
        } else {
            let lhs_ty = self.infer_expr(module, lhs, env, expected);
            let rhs_ty = if matches!(
                op_kind,
                TokenKind::EqEq | TokenKind::BangEq | TokenKind::Plus | TokenKind::Minus
            ) && matches!(self.interner.get(lhs_ty), Ty::RawPtr { .. })
                && self.tree_of(module).kind(rhs) == NodeKind::Literal
            {
                // `p != 0` / `p + 1`: the literal stays an integer here;
                // pointer arithmetic/addition is handled below.
                self.infer_expr(module, rhs, env, None)
            } else {
                self.infer_expr(module, rhs, env, Some(lhs_ty))
            };
            (lhs_ty, rhs_ty)
        };
        // Operator traits (closed set): `a + b` is `Add::add(a, b)` when
        // the left type implements the prelude trait. `<` etc. go through
        // `Ord::cmp`; `!=` is the negation of `Eq::eq`.
        let operator: Option<(&str, &str, bool)> = match op_kind {
            TokenKind::Plus => Some(("Add", "add", false)),
            TokenKind::Minus => Some(("Sub", "sub", false)),
            TokenKind::Star => Some(("Mul", "mul", false)),
            TokenKind::Slash => Some(("Div", "div", false)),
            TokenKind::Percent => Some(("Rem", "rem", false)),
            TokenKind::EqEq | TokenKind::BangEq => Some(("Eq", "eq", true)),
            TokenKind::Lt | TokenKind::LtEq | TokenKind::Gt | TokenKind::GtEq => {
                Some(("Ord", "cmp", true))
            }
            _ => None,
        };
        if let Some((trait_name, method, returns_bool)) = operator
            && self.operator_impl_fn(lhs_ty, trait_name, method).is_some()
        {
            if !self.types_equal(lhs_ty, rhs_ty) && !self.is_error_ty(rhs_ty) {
                let lhs_span = first_token_span(self, module, lhs);
                let line_col = self.graph.source_map.line_col(lhs_span);
                self.binary_mismatch(
                    &op_text,
                    lhs_ty,
                    rhs_ty,
                    op_span,
                    lhs_span,
                    &self.node_trimmed(module, lhs),
                    line_col,
                );
            }
            return if returns_bool {
                self.bool_ty_id()
            } else {
                lhs_ty
            };
        }
        let bool_ty = self.bool_ty_id();
        match op_kind {
            TokenKind::AmpAmp | TokenKind::PipePipe => {
                if !self.is_error_ty(lhs_ty) && !matches!(self.interner.get(lhs_ty), Ty::Bool) {
                    self.require_bool(module, lhs, lhs_ty, &op_text);
                }
                if !self.is_error_ty(rhs_ty) && !matches!(self.interner.get(rhs_ty), Ty::Bool) {
                    self.require_bool(module, rhs, rhs_ty, &op_text);
                }
                bool_ty
            }
            TokenKind::EqEq | TokenKind::BangEq => {
                // Raw pointer vs the zero literal is the null check
                // (`p != 0`, `0 == p`) — the one cross-type comparison.
                let ptr_zero = (matches!(self.interner.get(lhs_ty), Ty::RawPtr { .. })
                    && self.is_zero_literal(module, rhs))
                    || (matches!(self.interner.get(rhs_ty), Ty::RawPtr { .. })
                        && self.is_zero_literal(module, lhs));
                if !self.types_equal(lhs_ty, rhs_ty) && !ptr_zero {
                    let lhs_span = first_token_span(self, module, lhs);
                    let line_col = self.graph.source_map.line_col(lhs_span);
                    self.binary_mismatch(
                        &op_text,
                        lhs_ty,
                        rhs_ty,
                        op_span,
                        lhs_span,
                        &self.node_trimmed(module, lhs),
                        line_col,
                    );
                }
                bool_ty
            }
            TokenKind::Lt | TokenKind::LtEq | TokenKind::Gt | TokenKind::GtEq => {
                self.check_binary_operands(
                    module,
                    node,
                    lhs,
                    rhs,
                    &op_text,
                    op_span,
                    lhs_ty,
                    rhs_ty,
                    &[Category::Numeric, Category::Char],
                );
                bool_ty
            }
            TokenKind::Plus
            | TokenKind::Minus
            | TokenKind::Star
            | TokenKind::Slash
            | TokenKind::Percent => {
                let _ = expected;
                // Raw-pointer arithmetic (unsafe only): `p + i`,
                // `p - i`, and `p - q` element distance.
                if matches!(op_kind, TokenKind::Plus | TokenKind::Minus)
                    && matches!(self.interner.get(lhs_ty), Ty::RawPtr { .. })
                {
                    if env.unsafe_depth == 0 {
                        self.diagnostics.push(
                            Diagnostic::error(
                                "E5001",
                                "raw pointer arithmetic is only allowed in `unsafe`".to_string(),
                                op_span,
                            )
                            .with_primary_label("pointer arithmetic outside `unsafe`")
                            .with_help("wrap this expression in `unsafe { ... }`"),
                        );
                    }
                    let rhs_kind = self.interner.get(rhs_ty).clone();
                    if matches!(rhs_kind, Ty::RawPtr { .. }) {
                        if op_kind == TokenKind::Minus && rhs_ty == lhs_ty {
                            return self.interner.int_ty();
                        }
                        self.diag(
                            "E2009",
                            format!(
                                "cannot apply `{}` to a raw pointer and `{}`",
                                op_text,
                                self.ty_name(rhs_ty)
                            ),
                            op_span,
                        );
                        return self.error_ty();
                    }
                    if rhs_kind.is_integral_no_char() {
                        return lhs_ty;
                    }
                    self.diag(
                        "E2009",
                        format!(
                            "cannot apply `{}` to a raw pointer and `{}`",
                            op_text,
                            self.ty_name(rhs_ty)
                        ),
                        op_span,
                    );
                    return self.error_ty();
                }
                if self.check_binary_operands(
                    module,
                    node,
                    lhs,
                    rhs,
                    &op_text,
                    op_span,
                    lhs_ty,
                    rhs_ty,
                    &[Category::Numeric],
                ) {
                    lhs_ty
                } else {
                    self.error_ty()
                }
            }
            TokenKind::Shl
            | TokenKind::Shr
            | TokenKind::Amp
            | TokenKind::Pipe
            | TokenKind::Caret => {
                if self.check_binary_operands(
                    module,
                    node,
                    lhs,
                    rhs,
                    &op_text,
                    op_span,
                    lhs_ty,
                    rhs_ty,
                    &[Category::Integral],
                ) {
                    lhs_ty
                } else {
                    self.error_ty()
                }
            }
            _ => lhs_ty,
        }
    }

    fn node_trimmed(&self, module: ModuleId, node: NodeId) -> String {
        syntax::node_text_owned(self.tree_of(module), self.source_of(module), node)
    }

    #[allow(clippy::too_many_arguments)]
    fn check_binary_operands(
        &mut self,
        module: ModuleId,
        _node: NodeId,
        lhs: NodeId,
        _rhs: NodeId,
        op_text: &str,
        op_span: Span,
        lhs_ty: TyId,
        rhs_ty: TyId,
        allowed: &[Category],
    ) -> bool {
        if self.is_error_ty(lhs_ty) || self.is_error_ty(rhs_ty) {
            return true;
        }
        if !self.types_equal(lhs_ty, rhs_ty) {
            let lhs_span = first_token_span(self, module, lhs);
            let line_col = self.graph.source_map.line_col(lhs_span);
            self.binary_mismatch(
                op_text,
                lhs_ty,
                rhs_ty,
                op_span,
                lhs_span,
                &self.node_trimmed(module, lhs),
                line_col,
            );
            return false;
        }
        let ty = self.interner.get(lhs_ty).clone();
        let ok = allowed.iter().any(|category| match category {
            Category::Numeric => ty.is_numeric(),
            Category::Integral => ty.is_integral_no_char(),
            Category::Char => matches!(ty, Ty::Char),
        });
        if !ok {
            let lhs_name = self.ty_name(lhs_ty);
            self.diagnostics.push(
                Diagnostic::error(
                    "E2002",
                    format!("cannot apply `{op_text}` to `{lhs_name}` and `{lhs_name}`"),
                    op_span,
                )
                .with_primary_label("unsupported operand types"),
            );
            return false;
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn infer_assignment(
        &mut self,
        module: ModuleId,
        _node: NodeId,
        lhs: NodeId,
        rhs: NodeId,
        op_kind: TokenKind,
        op_span: Span,
        env: &mut Env,
    ) -> TyId {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let saved_index_write = self.index_write_context;
        self.index_write_context = tree.kind(lhs) == NodeKind::Index;
        let lhs_ty = self.infer_expr(module, lhs, env, None);
        self.index_write_context = saved_index_write;
        // RHS literals take the target's type (R3 range-checking applies).
        let rhs_ty = self.infer_expr(module, rhs, env, Some(lhs_ty));
        // Mutability for plain path targets (R6/R7 companions): fields and
        // indices are Phase 5's borrow problem; names are checked here.
        if tree.kind(lhs) == NodeKind::PathExpr {
            let segments = syntax::path_segments(tree, source, lhs);
            if segments.len() == 1 {
                let (name, span, _) = &segments[0];
                if let Some(binding) = env.lookup(name)
                    && !binding.mutable
                {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E2008",
                            format!("cannot assign to `{name}`: it is not declared `mut`"),
                            *span,
                        )
                        .with_primary_label("immutable binding")
                        .with_help("declare it with `let mut` to assign to it"),
                    );
                }
            }
        }
        if op_kind == TokenKind::Eq {
            // Chained assignment (`a = b = 1`) has a `()` RHS by design.
            let rhs_is_assignment = tree.kind(rhs) == NodeKind::Binary
                && syntax::sig_children(tree, rhs).iter().any(|element| {
                    matches!(element, Element::Token(t) if prec::is_assignment(tree.token(*t).kind))
                });
            if !rhs_is_assignment && !self.types_equal(lhs_ty, rhs_ty) {
                self.expect_ty(tree.span(rhs), rhs_ty, lhs_ty);
            }
        } else {
            let base_op = op_kind.symbol().unwrap_or("=").trim_end_matches('=');
            // Compound assignment through an operator trait (`v += w`).
            let compound_trait = match base_op {
                "+" => Some(("Add", "add")),
                "-" => Some(("Sub", "sub")),
                "*" => Some(("Mul", "mul")),
                "/" => Some(("Div", "div")),
                "%" => Some(("Rem", "rem")),
                _ => None,
            };
            if let Some((trait_name, method)) = compound_trait
                && !self.is_error_ty(lhs_ty)
                && self.operator_impl_fn(lhs_ty, trait_name, method).is_some()
            {
                if !self.types_equal(lhs_ty, rhs_ty) && !self.is_error_ty(rhs_ty) {
                    self.expect_ty(tree.span(rhs), rhs_ty, lhs_ty);
                }
            } else if !self.is_error_ty(lhs_ty) && !self.is_error_ty(rhs_ty) {
                self.check_binary_operands(
                    module,
                    _node,
                    lhs,
                    rhs,
                    base_op,
                    op_span,
                    lhs_ty,
                    rhs_ty,
                    &[Category::Numeric, Category::Integral, Category::Char],
                );
            }
        }
        self.unit_ty()
    }

    fn infer_unary(
        &mut self,
        module: ModuleId,
        node: NodeId,
        env: &mut Env,
        expected: Option<TyId>,
    ) -> TyId {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let elements = syntax::sig_children(tree, node);
        let has_question = elements.iter().any(|element| {
            matches!(element, Element::Token(t) if tree.token(*t).kind == TokenKind::Question)
        });
        let operand = syntax::child_nodes(tree, node).first().copied();
        let Some(operand) = operand else {
            return self.error_ty();
        };
        if has_question {
            return self.infer_try(module, node, operand, env);
        }
        let op_token = elements.iter().find_map(|element| {
            if let Element::Token(t) = element {
                let token = tree.token(*t);
                if matches!(
                    token.kind,
                    TokenKind::Minus
                        | TokenKind::Bang
                        | TokenKind::Star
                        | TokenKind::Tilde
                        | TokenKind::Amp
                ) {
                    return Some(token);
                }
            }
            None
        });
        let Some(op_token) = op_token else {
            return self.infer_expr(module, operand, env, expected);
        };
        match op_token.kind {
            TokenKind::Amp => {
                let mutable = syntax::has_direct_kw(tree, node, Keyword::Mut);
                // Unsizing: `&array` where `&[T]` is expected.
                let expected_inner = match expected {
                    Some(exp) => match self.interner.get(exp).clone() {
                        Ty::Ref {
                            inner,
                            mutable: exp_mut,
                        } if exp_mut == mutable => Some(inner),
                        _ => None,
                    },
                    None => None,
                };
                let inner = self.infer_expr(module, operand, env, expected_inner);
                let inner = match (self.interner.get(inner).clone(), expected_inner) {
                    (Ty::Array(elem, _), Some(exp_inner))
                        if matches!(self.interner.get(exp_inner), Ty::Slice(e) if *e == elem
                            || matches!(self.interner.get(*e), Ty::Param(_))
                            || matches!(self.interner.get(elem), Ty::Param(_))) =>
                    {
                        exp_inner
                    }
                    _ => inner,
                };
                self.interner.intern(Ty::Ref { mutable, inner })
            }
            TokenKind::Minus => {
                // Numeric literal negation is range-checked as a signed
                // value against the expected type (`let x: u8 = -1`).
                if tree.kind(operand) == NodeKind::Literal
                    && let Some(int_ty) =
                        expected.filter(|exp| self.interner.get(*exp).int_range().is_some())
                {
                    let token =
                        syntax::sig_children(tree, operand)
                            .into_iter()
                            .find_map(|element| {
                                if let Element::Token(t) = element {
                                    Some(tree.token(t))
                                } else {
                                    None
                                }
                            });
                    if let Some(token) = token
                        && token.kind == TokenKind::Int
                        && let Some(value) = zyl_lexer::literal::parse_int(token.text(source))
                    {
                        let signed = if value <= i128::MAX as u128 {
                            Some(-(value as i128))
                        } else {
                            None
                        };
                        self.check_int_range(value, signed, token.span, int_ty);
                        return int_ty;
                    }
                }
                let ty = self.infer_expr(module, operand, env, expected);
                if self.is_error_ty(ty) {
                    return ty;
                }
                if self.interner.get(ty).is_numeric()
                    || self.operator_impl_fn(ty, "Neg", "neg").is_some()
                {
                    ty
                } else {
                    self.unary_error(op_token, ty, "-");
                    self.error_ty()
                }
            }
            TokenKind::Bang => {
                let ty = self.infer_expr(module, operand, env, expected);
                if self.is_error_ty(ty) {
                    return ty;
                }
                let inner = self.interner.get(ty).clone();
                if matches!(inner, Ty::Bool) || inner.is_integral_no_char() {
                    ty
                } else {
                    self.unary_error(op_token, ty, "!");
                    self.error_ty()
                }
            }
            TokenKind::Tilde => {
                let ty = self.infer_expr(module, operand, env, expected);
                if self.is_error_ty(ty) {
                    return ty;
                }
                if self.interner.get(ty).is_integral_no_char() {
                    ty
                } else {
                    self.unary_error(op_token, ty, "~");
                    self.error_ty()
                }
            }
            TokenKind::Star => {
                let ty = self.infer_expr(module, operand, env, None);
                match self.interner.get(ty).clone() {
                    // `*Box<Concrete>` derefs to the pointee type.
                    Ty::Adt(id, args)
                        if Some(id) == self.prelude.get("Box").copied() && args.len() == 1 =>
                    {
                        args[0]
                    }
                    Ty::Ref { inner, .. } => inner,
                    Ty::RawPtr { inner, .. } => {
                        if env.unsafe_depth == 0 {
                            self.diagnostics.push(
                                Diagnostic::error(
                                    "E5001",
                                    "raw pointer dereference is only allowed in `unsafe`"
                                        .to_string(),
                                    op_token.span,
                                )
                                .with_primary_label("dereference outside `unsafe`")
                                .with_help("wrap this expression in `unsafe { ... }`"),
                            );
                        }
                        inner
                    }
                    Ty::Error => self.error_ty(),
                    _ => {
                        let name = self.ty_name(ty);
                        self.diagnostics.push(
                            Diagnostic::error(
                                "E2002",
                                format!("cannot dereference `{name}`"),
                                op_token.span,
                            )
                            .with_primary_label("not a reference"),
                        );
                        self.error_ty()
                    }
                }
            }
            _ => self.infer_expr(module, operand, env, expected),
        }
    }

    fn unary_error(&mut self, token: zyl_lexer::Token, ty: TyId, op: &str) {
        let name = self.ty_name(ty);
        self.diagnostics.push(
            Diagnostic::error(
                "E2002",
                format!("cannot apply unary `{op}` to `{name}`"),
                token.span,
            )
            .with_primary_label("unsupported operand type"),
        );
    }

    fn infer_try(
        &mut self,
        module: ModuleId,
        node: NodeId,
        operand: NodeId,
        env: &mut Env,
    ) -> TyId {
        let tree = self.tree_of(module);
        let ty = self.infer_expr(module, operand, env, None);
        let question_span = syntax::sig_children(tree, node)
            .iter()
            .find_map(|element| {
                if let Element::Token(t) = element
                    && tree.token(*t).kind == TokenKind::Question
                {
                    Some(tree.token(*t).span)
                } else {
                    None
                }
            })
            .unwrap_or_else(|| tree.span(node));
        let Ty::Adt(id, args) = self.interner.get(ty).clone() else {
            if !self.is_error_ty(ty) {
                let name = self.ty_name(ty);
                self.diagnostics.push(
                    Diagnostic::error(
                        "E2005",
                        format!("`?` requires a `Result` or `Option`, found `{name}`"),
                        question_span,
                    )
                    .with_primary_label("not a Result or Option"),
                );
            }
            return self.error_ty();
        };
        let adt_name = self.adt_name(id).to_string();
        if adt_name == "Option" {
            return args.first().copied().unwrap_or_else(|| self.error_ty());
        }
        if adt_name == "Result" {
            let (Some(ok_ty), Some(err_ty)) = (args.first().copied(), args.get(1).copied()) else {
                return self.error_ty();
            };
            // The enclosing function's error type must match (no `From`).
            let ret = env.fn_ret;
            if let Ty::Adt(ret_id, ret_args) = self.interner.get(ret).clone()
                && self.adt_name(ret_id) == "Result"
                && let Some(fn_err) = ret_args.get(1).copied()
                && !self.types_equal(err_ty, fn_err)
            {
                let err_name = self.ty_name(err_ty);
                let fn_err_name = self.ty_name(fn_err);
                self.diagnostics.push(
                    Diagnostic::error(
                        "E2005",
                        format!(
                            "`?` error type `{err_name}` does not match the enclosing function's error type `{fn_err_name}`"
                        ),
                        question_span,
                    )
                    .with_primary_label("mismatched error types")
                    .with_help("map the error explicitly, e.g. with `.map_err(...)` (there is no `From`)"),
                );
            }
            return ok_ty;
        }
        let name = self.ty_name(ty);
        self.diagnostics.push(
            Diagnostic::error(
                "E2005",
                format!("`?` requires a `Result` or `Option`, found `{name}`"),
                question_span,
            )
            .with_primary_label("not a Result or Option"),
        );
        self.error_ty()
    }

    fn infer_range(&mut self, module: ModuleId, node: NodeId, env: &mut Env) -> TyId {
        let tree = self.tree_of(module);
        let children = syntax::child_nodes(tree, node);
        let mut elem_ty: Option<TyId> = None;
        for child in &children {
            let ty = self.infer_expr(module, *child, env, elem_ty);
            match elem_ty {
                Some(expected_ty) => {
                    self.expect_ty(tree.span(*child), ty, expected_ty);
                }
                None => elem_ty = Some(ty),
            }
        }
        let elem = elem_ty.unwrap_or_else(|| self.error_ty());
        match self.interner.get(elem).clone() {
            Ty::Error => self.error_ty(),
            _ if self.interner.get(elem).is_numeric()
                || matches!(self.interner.get(elem), Ty::Char) =>
            {
                match self.prelude_id("Range") {
                    Some(range_id) => self.interner.intern(Ty::Adt(range_id, vec![elem])),
                    None => self.error_ty(),
                }
            }
            _ => {
                let name = self.ty_name(elem);
                self.diag(
                    "E2009",
                    format!("a range needs an integer or `char` endpoint, found `{name}`"),
                    tree.span(node),
                );
                self.error_ty()
            }
        }
    }

    fn infer_match(
        &mut self,
        module: ModuleId,
        node: NodeId,
        env: &mut Env,
        expected: Option<TyId>,
    ) -> TyId {
        let tree = self.tree_of(module);
        let children = syntax::child_nodes(tree, node);
        let Some(scrutinee) = children.first().copied() else {
            return self.error_ty();
        };
        let scrut_ty = self.infer_expr(module, scrutinee, env, None);
        let mut result: Option<TyId> = None;
        let mut arms: Vec<ArmInfo> = Vec::new();
        for arm in syntax::child_nodes_of_kind(tree, node, NodeKind::MatchArm) {
            let arm_children = syntax::child_nodes(tree, arm);
            let Some(pattern) = arm_children.first().copied() else {
                continue;
            };
            let has_guard = syntax::has_direct_kw(tree, arm, Keyword::If);
            let body = arm_children.last().copied();
            env.push_scope();
            self.check_pattern(module, pattern, scrut_ty, env);
            if has_guard && let Some(guard) = arm_children.get(1).copied() {
                let ty = self.infer_expr(module, guard, env, None);
                if !self.is_error_ty(ty) && !matches!(self.interner.get(ty), Ty::Bool) {
                    self.require_bool(module, guard, ty, "match guard");
                }
            }
            let arm_ty = match body {
                Some(body_node) => self.infer_expr(module, body_node, env, expected.or(result)),
                None => self.error_ty(),
            };
            env.pop_scope();
            match result {
                None => result = Some(arm_ty),
                Some(prev) => {
                    if !self.types_equal(prev, arm_ty)
                        && let Some(body_node) = body
                    {
                        self.expect_ty(tree.span(body_node), arm_ty, prev);
                    }
                }
            }
            arms.push(ArmInfo { pattern, has_guard });
        }
        self.check_match_arms(module, node, scrut_ty, &arms);
        result.unwrap_or_else(|| self.error_ty())
    }

    fn infer_closure(
        &mut self,
        module: ModuleId,
        node: NodeId,
        env: &mut Env,
        expected: Option<TyId>,
    ) -> TyId {
        let tree = self.tree_of(module);
        let expected_fn = match expected {
            Some(exp) => match self.interner.get(exp).clone() {
                Ty::Fn(params, ret) => Some((params, ret)),
                _ => None,
            },
            None => None,
        };
        let mut param_tys: Vec<TyId> = Vec::new();
        env.push_scope();
        if let Some(list) = syntax::first_child_of_kind(tree, node, NodeKind::ParamList) {
            for (index, param) in syntax::child_nodes_of_kind(tree, list, NodeKind::Param)
                .into_iter()
                .enumerate()
            {
                let mut annotation: Option<TyId> = None;
                let mut pattern: Option<NodeId> = None;
                let mut after_colon = false;
                for element in syntax::sig_children(tree, param) {
                    match element {
                        Element::Token(t) if tree.token(t).kind == TokenKind::Colon => {
                            after_colon = true;
                        }
                        Element::Node(child) => {
                            if after_colon && crate::check::is_type_kind(tree.kind(child)) {
                                annotation = Some(self.resolve_ty(module, child, false));
                            } else if pattern.is_none() {
                                pattern = Some(child);
                            }
                        }
                        _ => {}
                    }
                }
                let expected_param = expected_fn
                    .as_ref()
                    .and_then(|(params, _)| params.get(index).copied());
                let param_ty = annotation
                    .or(expected_param)
                    .unwrap_or_else(|| self.error_ty());
                param_tys.push(param_ty);
                if let Some(pattern) = pattern {
                    if tree.kind(pattern) == NodeKind::BindingPattern
                        && syntax::child_nodes(tree, pattern).is_empty()
                    {
                        if let Some((name, span)) = first_ident(self, module, pattern) {
                            self.bind_name(env, &name, span, param_ty, false);
                        }
                    } else {
                        self.check_pattern(module, pattern, param_ty, env);
                    }
                }
            }
        }
        let body = syntax::child_nodes(tree, node)
            .into_iter()
            .rev()
            .find(|child| tree.kind(*child) != NodeKind::ParamList);
        let ret_ty = match body {
            Some(body_node) if tree.kind(body_node) == NodeKind::Block => self.check_block(
                module,
                body_node,
                env,
                expected_fn.as_ref().map(|(_, ret)| *ret),
            ),
            Some(body_node) => self.infer_expr(
                module,
                body_node,
                env,
                expected_fn.as_ref().map(|(_, ret)| *ret),
            ),
            None => self.error_ty(),
        };
        env.pop_scope();
        let fn_ty = self.interner.intern(Ty::Fn(param_tys, ret_ty));
        self.closure_tys.insert(node, fn_ty);
        fn_ty
    }
}

#[derive(Clone, Copy)]
enum Category {
    Numeric,
    Integral,
    Char,
}
