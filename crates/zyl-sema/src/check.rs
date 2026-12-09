//! Checker orchestration: declaration collection, signature resolution,
//! and body checking. Expression and pattern checking live in `expr.rs`
//! and `pat.rs`; name resolution in `resolve.rs`; imports in `import.rs`.

use std::collections::{HashMap, HashSet};

use zyl_common::{Diagnostic, FileId, Span};
use zyl_lexer::TokenKind;
use zyl_parser::{Element, NodeId, NodeKind};

use crate::intern::{Interner, TyId};
use crate::module::{ModuleGraph, ModuleId};
use crate::syntax;
use crate::ty::{AdtId, Ty};

/// Development-only code for features that arrive in a later phase
/// (traits, user generics, `dyn`). Not part of the released code space.
pub const E_FEATURE: &str = "E0000";

pub const PRELUDE: [&str; 5] = ["Option", "Result", "Vec", "Map", "Range"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ItemDef {
    Fn(usize),
    Adt(AdtId),
    Variant {
        adt: AdtId,
        index: usize,
    },
    Const(usize),
    Alias(usize),
    Module(ModuleId),
    /// A trait declaration (registered so paths report the feature, not
    /// "unknown name").
    Trait,
}

#[derive(Clone, PartialEq, Debug)]
pub enum PayloadTy {
    Concrete(TyId),
    /// The `i`-th generic parameter of the enclosing adt (prelude only).
    Generic(usize),
}

#[derive(Clone, Debug)]
pub struct FieldDef {
    pub name: String,
    pub ty: TyId,
    pub is_pub: bool,
    pub span: Span,
    pub payload: Option<PayloadTy>,
}

#[derive(Clone, Debug)]
pub struct VariantDef {
    pub name: String,
    pub span: Span,
    pub fields: Vec<FieldDef>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum AdtKind {
    Struct,
    Enum,
    Opaque,
}

#[derive(Clone, Debug)]
pub struct AdtDef {
    pub name: String,
    pub module: Option<ModuleId>,
    pub kind: AdtKind,
    pub span: Span,
    pub generic_params: usize,
    pub generic_param_names: Vec<String>,
    pub prelude: bool,
    pub fields: Vec<FieldDef>,
    pub variants: Vec<VariantDef>,
    /// The declaration node, for signature resolution.
    pub node: Option<NodeId>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParamKind {
    Normal,
    SelfValue,
    SelfRef,
    SelfMutRef,
}

#[derive(Clone, Debug)]
pub struct ParamDef {
    pub name: String,
    pub ty: TyId,
    pub kind: ParamKind,
    pub span: Span,
}

#[derive(Clone, Debug)]
pub struct FnSig {
    pub params: Vec<ParamDef>,
    pub ret: TyId,
}

#[derive(Clone, Debug)]
pub struct FnDef {
    pub name: String,
    pub module: ModuleId,
    pub node: NodeId,
    pub sig: FnSig,
    pub name_span: Span,
    pub is_method: bool,
    pub self_adt: Option<AdtId>,
    pub has_arrow: bool,
    pub sig_resolved: bool,
    /// Generic parameter names declared by this function (may be empty).
    pub generic_params: Vec<String>,
    /// Generic parameter names of the enclosing impl/adts this method
    /// belongs to (for methods, the ADT's parameters).
    pub owner_generic_params: Vec<String>,
    /// The `Self` type of the enclosing impl, resolved in the impl's
    /// parameter scope (e.g. `Box<$0>` for `impl<T> Box<T>`).
    pub impl_self_ty: Option<TyId>,
}

#[derive(Clone, Debug)]
pub struct ConstDef {
    pub name: String,
    pub module: ModuleId,
    pub node: NodeId,
    pub ty: Option<TyId>,
    pub name_span: Span,
}

#[derive(Clone, Debug)]
pub struct AliasDef {
    pub name: String,
    pub module: ModuleId,
    pub node: NodeId,
    pub target: Option<TyId>,
    pub resolving: bool,
    pub name_span: Span,
    pub generic_params: Vec<String>,
}

#[derive(Clone)]
pub struct PendingImpl {
    pub module: ModuleId,
    pub node: NodeId,
    pub methods: Vec<usize>,
}

/// The checker state shared by every pass.
pub struct Checker<'g> {
    pub graph: &'g ModuleGraph,
    pub interner: Interner,
    pub adts: Vec<AdtDef>,
    /// Per-module items in declaration order, plus a lookup map.
    pub module_items: Vec<Vec<(String, ItemDef, Span)>>,
    pub module_item_map: Vec<HashMap<String, ItemDef>>,
    /// Per-module imported names (from `import` items).
    pub imports: Vec<HashMap<String, ItemDef>>,
    pub fns: Vec<FnDef>,
    pub consts: Vec<ConstDef>,
    pub aliases: Vec<AliasDef>,
    pub inherent_methods: HashMap<AdtId, Vec<usize>>,
    pub pending_impls: Vec<PendingImpl>,
    pub prelude: HashMap<String, AdtId>,
    pub diagnostics: Vec<Diagnostic>,
    /// Unknown (module, name) pairs already reported, for one-error-per-cause.
    pub reported_unknown: HashSet<(ModuleId, String)>,
    /// Generic parameter names in scope while resolving one item's types.
    pub type_param_scope: Vec<String>,
    /// Spans already given the development-only feature diagnostic.
    pub feature_spans: HashSet<(u32, u32)>,
    /// File of the module currently being checked (for token text lookups
    /// the passes always re-derive it from the graph instead).
    pub current_module: ModuleId,
}

impl<'g> Checker<'g> {
    pub fn new(graph: &'g ModuleGraph) -> Self {
        let modules = graph.modules.len();
        Self {
            graph,
            interner: Interner::default(),
            adts: Vec::new(),
            module_items: vec![Vec::new(); modules],
            module_item_map: vec![HashMap::new(); modules],
            imports: vec![HashMap::new(); modules],
            fns: Vec::new(),
            consts: Vec::new(),
            aliases: Vec::new(),
            inherent_methods: HashMap::new(),
            pending_impls: Vec::new(),
            prelude: HashMap::new(),
            diagnostics: Vec::new(),
            reported_unknown: HashSet::new(),
            type_param_scope: Vec::new(),
            feature_spans: HashSet::new(),
            current_module: graph.root,
        }
    }

    pub fn source_of(&self, module: ModuleId) -> &'g str {
        self.graph.source_of(module)
    }

    pub fn tree_of(&self, module: ModuleId) -> &'g zyl_parser::Tree {
        self.graph.tree_of(module)
    }

    pub fn error_ty(&self) -> TyId {
        self.interner.error()
    }

    pub fn unit_ty(&self) -> TyId {
        self.interner.unit()
    }

    /// Record a diagnostic. Severity is error unless `warning`.
    pub fn diag(&mut self, code: &'static str, message: impl Into<String>, span: Span) {
        self.diagnostics
            .push(Diagnostic::error(code, message, span).with_primary_label("here"));
    }

    pub fn diag_labeled(
        &mut self,
        code: &'static str,
        message: impl Into<String>,
        span: Span,
        label: &str,
    ) {
        self.diagnostics
            .push(Diagnostic::error(code, message, span).with_primary_label(label.to_string()));
    }

    pub fn warn(&mut self, code: &'static str, message: impl Into<String>, span: Span) {
        self.diagnostics
            .push(Diagnostic::warning(code, message, span).with_primary_label("here"));
    }

    pub fn current_file(&self) -> FileId {
        self.graph.file_of(self.current_module).file_id
    }

    /// The development-only diagnostic for a not-yet-implemented feature.
    /// Reported at most once per span.
    pub fn feature(&mut self, what: &str, span: Span) {
        if !self.feature_spans.insert((span.file.0, span.start)) {
            return;
        }
        self.diagnostics.push(
            Diagnostic::error(
                E_FEATURE,
                format!("`{what}` is not enabled in this build"),
                span,
            )
            .with_primary_label("arrives in a later phase")
            .with_help("this feature arrives in a later phase"),
        );
    }
}

/// One lexical binding in a function body.
#[derive(Clone, Debug)]
pub struct Binding {
    pub ty: TyId,
    pub span: Span,
    pub mutable: bool,
}

/// One loop being checked: break values and whether they may carry one.
#[derive(Clone, Debug)]
pub struct LoopFrame {
    pub allows_value: bool,
    pub break_tys: Vec<TyId>,
}

/// The per-function checking environment. Inference state lives here and
/// nowhere else: a fresh `Env` per function body (R15).
pub struct Env {
    pub scopes: Vec<std::collections::HashMap<String, Binding>>,
    pub loops: Vec<LoopFrame>,
    pub fn_ret: TyId,
    pub self_adt: Option<AdtId>,
}

impl Env {
    pub fn new(fn_ret: TyId, self_adt: Option<AdtId>) -> Self {
        Self {
            scopes: vec![HashMap::new()],
            loops: Vec::new(),
            fn_ret,
            self_adt,
        }
    }

    pub fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    pub fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    pub fn lookup(&self, name: &str) -> Option<&Binding> {
        self.scopes.iter().rev().find_map(|scope| scope.get(name))
    }

    pub fn in_current_scope(&self, name: &str) -> Option<&Binding> {
        self.scopes.last().and_then(|scope| scope.get(name))
    }

    pub fn bind(&mut self, name: &str, binding: Binding) {
        if name == "_" {
            return;
        }
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), binding);
        }
    }
}

/// Run every semantic pass over `graph` and return all diagnostics,
/// load diagnostics first, then semantic ones sorted by span for
/// determinism within each group.
/// A checked graph plus the checker state that produced it. MIR lowering
/// consumes this: signatures, ADT definitions and the type interner stay
/// available instead of being recomputed (or worse, approximated).
pub struct Checked<'g> {
    pub checker: Checker<'g>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Like [`check_graph`], but retains the checker for later passes.
pub fn check_retain<'g>(graph: &'g ModuleGraph) -> Checked<'g> {
    let indexed = run_checks(graph);
    Checked {
        checker: indexed.0,
        diagnostics: indexed.1,
    }
}

fn run_checks(graph: &ModuleGraph) -> (Checker<'_>, Vec<Diagnostic>) {
    let mut checker = Checker::new(graph);
    checker.register_prelude();
    checker.collect_declarations();
    checker.process_imports();
    checker.resolve_impl_self_types();
    checker.resolve_signatures();
    checker.check_bodies();

    let mut diagnostics = graph.load_diagnostics.clone();
    let mut semantic = std::mem::take(&mut checker.diagnostics);
    semantic.sort_by(|a, b| {
        (
            a.primary.span.file,
            a.primary.span.start,
            a.code.0,
            &a.message,
        )
            .cmp(&(
                b.primary.span.file,
                b.primary.span.start,
                b.code.0,
                &b.message,
            ))
    });
    diagnostics.extend(semantic);
    (checker, diagnostics)
}

pub fn check_graph(graph: &ModuleGraph) -> Vec<Diagnostic> {
    run_checks(graph).1
}

impl<'g> Checker<'g> {
    pub fn register_prelude(&mut self) {
        let specs: [(&str, usize); 5] = [
            ("Option", 1),
            ("Result", 2),
            ("Vec", 1),
            ("Map", 2),
            ("Range", 1),
        ];
        for (name, generics) in specs {
            let id = AdtId(self.adts.len() as u32);
            let mut variants = Vec::new();
            let dummy_span = Span::empty(FileId(0), 0);
            match name {
                "Option" => {
                    variants.push(VariantDef {
                        name: "Some".to_string(),
                        span: dummy_span,
                        fields: vec![FieldDef {
                            name: String::new(),
                            ty: self.error_ty(),
                            is_pub: true,
                            span: dummy_span,
                            payload: Some(PayloadTy::Generic(0)),
                        }],
                    });
                    variants.push(VariantDef {
                        name: "None".to_string(),
                        span: dummy_span,
                        fields: Vec::new(),
                    });
                }
                "Result" => {
                    variants.push(VariantDef {
                        name: "Ok".to_string(),
                        span: dummy_span,
                        fields: vec![FieldDef {
                            name: String::new(),
                            ty: self.error_ty(),
                            is_pub: true,
                            span: dummy_span,
                            payload: Some(PayloadTy::Generic(0)),
                        }],
                    });
                    variants.push(VariantDef {
                        name: "Err".to_string(),
                        span: dummy_span,
                        fields: vec![FieldDef {
                            name: String::new(),
                            ty: self.error_ty(),
                            is_pub: true,
                            span: dummy_span,
                            payload: Some(PayloadTy::Generic(1)),
                        }],
                    });
                }
                _ => {}
            }
            let kind = if name == "Option" || name == "Result" {
                AdtKind::Enum
            } else {
                AdtKind::Opaque
            };
            self.adts.push(AdtDef {
                name: name.to_string(),
                module: None,
                kind,
                span: dummy_span,
                generic_params: generics,
                generic_param_names: (0..generics)
                    .map(|i| ((b'T' + i as u8) as char).to_string())
                    .collect(),
                prelude: true,
                fields: Vec::new(),
                variants,
                node: None,
            });
            self.prelude.insert(name.to_string(), id);
        }
    }

    pub fn adt_name(&self, id: AdtId) -> &str {
        &self.adts[id.0 as usize].name
    }

    /// Human name of a type, for messages.
    pub fn ty_name(&self, id: TyId) -> String {
        self.ty_name_depth(id, 0)
    }

    fn ty_name_depth(&self, id: TyId, depth: usize) -> String {
        if depth > 8 {
            return "_".to_string();
        }
        match self.interner.get(id) {
            Ty::Adt(adt, args) => {
                let name = self.adt_name(*adt).to_string();
                if args.is_empty() {
                    name
                } else {
                    let parts: Vec<String> = args
                        .iter()
                        .map(|arg| self.ty_name_depth(*arg, depth + 1))
                        .collect();
                    format!("{name}<{}>", parts.join(", "))
                }
            }
            Ty::Tuple(elems) => {
                let parts: Vec<String> = elems
                    .iter()
                    .map(|elem| self.ty_name_depth(*elem, depth + 1))
                    .collect();
                format!("({})", parts.join(", "))
            }
            Ty::Array(elem, count) => {
                format!("[{}; {count}]", self.ty_name_depth(*elem, depth + 1))
            }
            Ty::Slice(elem) => format!("[{}]", self.ty_name_depth(*elem, depth + 1)),
            Ty::Ref { mutable, inner } => {
                if *mutable {
                    format!("&mut {}", self.ty_name_depth(*inner, depth + 1))
                } else {
                    format!("&{}", self.ty_name_depth(*inner, depth + 1))
                }
            }
            Ty::RawPtr { mutable, inner } => {
                let kw = if *mutable { "*mut " } else { "*const " };
                format!("{kw}{}", self.ty_name_depth(*inner, depth + 1))
            }
            Ty::Fn(params, ret) => {
                let parts: Vec<String> = params
                    .iter()
                    .map(|p| self.ty_name_depth(*p, depth + 1))
                    .collect();
                format!(
                    "fn({}) -> {}",
                    parts.join(", "),
                    self.ty_name_depth(*ret, depth + 1)
                )
            }
            Ty::Param(index) => {
                if let Some(name) = self.type_param_scope.get(*index as usize) {
                    name.clone()
                } else if *index < 26 {
                    ((b'T' + *index as u8) as char).to_string()
                } else {
                    format!("T{index}")
                }
            }
            other => other.primitive_name().unwrap_or("_").to_string(),
        }
    }

    /// Whether two types are the same for checking (Error matches all).
    pub fn types_equal(&self, a: TyId, b: TyId) -> bool {
        if a == b {
            return true;
        }
        let (ta, tb) = (self.interner.get(a), self.interner.get(b));
        ta.is_error() || tb.is_error() || matches!(ta, Ty::Never) || matches!(tb, Ty::Never)
    }

    pub fn is_never(&self, id: TyId) -> bool {
        matches!(self.interner.get(id), Ty::Never)
    }

    pub fn is_error_ty(&self, id: TyId) -> bool {
        self.interner.get(id).is_error()
    }

    pub fn instantiate_prelude(&mut self, name: &str, args: Vec<TyId>) -> Option<TyId> {
        let id = *self.prelude.get(name)?;
        Some(self.interner.intern(Ty::Adt(id, args)))
    }

    pub fn prelude_id(&self, name: &str) -> Option<AdtId> {
        self.prelude.get(name).copied()
    }

    /// Generic parameter names declared by a GenericParams node under `item`.
    pub fn generic_param_names(&self, module: ModuleId, item: NodeId) -> Vec<String> {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let mut names = Vec::new();
        for child in syntax::child_nodes_of_kind(tree, item, NodeKind::GenericParams) {
            for param in syntax::child_nodes_of_kind(tree, child, NodeKind::GenericParam) {
                for element in syntax::sig_children(tree, param) {
                    if let Element::Token(t) = element
                        && tree.token(t).kind == TokenKind::Ident
                    {
                        names.push(tree.token(t).text(source).to_string());
                        break;
                    }
                }
            }
        }
        names
    }

    /// Direct type-node children of an item node (signature positions are
    /// filtered by the caller).
    pub fn type_children(&self, module: ModuleId, item: NodeId) -> Vec<NodeId> {
        syntax::child_nodes(self.tree_of(module), item)
            .into_iter()
            .filter(|child| is_type_kind(self.tree_of(module).kind(*child)))
            .collect()
    }
}

impl<'g> Checker<'g> {
    /// Resolve inherent-impl self types and register their methods.
    pub fn resolve_impl_self_types(&mut self) {
        let pending: Vec<PendingImpl> = std::mem::take(&mut self.pending_impls);
        for pending_impl in &pending {
            self.current_module = pending_impl.module;
            let ty = self.self_type_of_impl(pending_impl.module, pending_impl.node);
            if let Ty::Adt(adt, _) = self.interner.get(ty).clone() {
                for fn_id in &pending_impl.methods {
                    self.fns[*fn_id].self_adt = Some(adt);
                    self.inherent_methods.entry(adt).or_default().push(*fn_id);
                }
            }
            for fn_id in &pending_impl.methods {
                self.fns[*fn_id].impl_self_ty = Some(ty);
            }
            // Methods on non-ADT self types keep the resolved type in the
            // signature pass via `self_type_of_impl` again; no registration
            // is needed for checking their bodies.
            self.pending_impls.push(pending_impl.clone());
        }
        self.current_module = self.graph.root;
    }

    fn self_type_of_impl(&mut self, module: ModuleId, node: NodeId) -> TyId {
        let tree = self.tree_of(module);
        let impl_params = self.generic_param_names(module, node);
        let saved = std::mem::replace(&mut self.type_param_scope, impl_params);
        let result = 'outer: {
            for child in syntax::child_nodes(tree, node) {
                if is_type_kind(tree.kind(child)) {
                    break 'outer self.resolve_ty(module, child, false);
                }
                if tree.kind(child) == NodeKind::Block {
                    break;
                }
            }
            self.error_ty()
        };
        self.type_param_scope = saved;
        result
    }

    /// Type-parameter names in scope for a function's signature/body:
    /// enclosing impl/ADT parameters first, then the function's own.
    pub fn fn_scope_names(&self, index: usize) -> Vec<String> {
        let def = &self.fns[index];
        let mut names = def.owner_generic_params.clone();
        names.extend(def.generic_params.iter().cloned());
        names
    }

    /// Whether a function needs monomorphization (it or its impl declares
    /// type parameters).
    pub fn fn_is_generic(&self, index: usize) -> bool {
        !self.fn_scope_names(index).is_empty()
    }

    pub fn resolve_signatures(&mut self) {
        // ADT fields first (they may reference each other's signatures'
        // types, but not vice versa beyond names, which already exist).
        let adt_ids: Vec<AdtId> = self
            .adts
            .iter()
            .enumerate()
            .filter(|(_, def)| !def.prelude && def.node.is_some())
            .map(|(index, _)| AdtId(index as u32))
            .collect();
        for adt in adt_ids {
            self.resolve_adt_fields(adt);
        }

        // Aliases.
        for index in 0..self.aliases.len() {
            let (module, node) = (self.aliases[index].module, self.aliases[index].node);
            self.current_module = module;
            // The target may mention the alias's own type parameters.
            let saved = std::mem::replace(
                &mut self.type_param_scope,
                self.aliases[index].generic_params.clone(),
            );
            let target = self.alias_target(module, node);
            self.type_param_scope = saved;
            self.aliases[index].target = Some(target);
        }

        // Const annotations.
        for index in 0..self.consts.len() {
            let (module, node) = (self.consts[index].module, self.consts[index].node);
            self.current_module = module;
            let ty = self.annotation_type(module, node, TokenKind::Colon);
            self.consts[index].ty = ty;
        }

        // Function signatures.
        for index in 0..self.fns.len() {
            if self.fns[index].sig_resolved {
                continue;
            }
            let (module, node) = (self.fns[index].module, self.fns[index].node);
            self.current_module = module;
            self.resolve_fn_signature(index, module, node);
        }
        self.current_module = self.graph.root;

        // `main` constraints (R15 companion): `()` or `Result<(), E>`.
        for index in 0..self.fns.len() {
            let is_main = {
                let def = &self.fns[index];
                def.name == "main" && def.module == self.graph.root && !def.is_method
            };
            if is_main {
                let def = self.fns[index].clone();
                self.check_main(&def);
            }
        }

        self.check_generic_param_usage();
    }

    /// A declared type parameter must appear in a field, parameter, return
    /// type or alias target (`E3011`); otherwise its meaning is undefined.
    fn check_generic_param_usage(&mut self) {
        let mut pending: Vec<Diagnostic> = Vec::new();
        for index in 0..self.adts.len() {
            let def = &self.adts[index];
            if def.prelude || def.generic_params == 0 {
                continue;
            }
            let mut used = vec![false; def.generic_params];
            for field in &def.fields {
                self.mark_params(field.ty, &mut used);
            }
            for variant in &def.variants {
                for field in &variant.fields {
                    self.mark_params(field.ty, &mut used);
                }
            }
            for (position, name) in def.generic_param_names.iter().enumerate() {
                if position < used.len() && !used[position] {
                    pending.push(
                        Diagnostic::error(
                            "E3011",
                            format!("type parameter `{name}` is used by no field or signature"),
                            def.span,
                        )
                        .with_primary_label("unused type parameter")
                        .with_help("remove it, or use it in a field or signature"),
                    );
                }
            }
        }
        for index in 0..self.fns.len() {
            let def = &self.fns[index];
            if def.generic_params.is_empty() {
                continue;
            }
            let mut used = vec![false; def.generic_params.len()];
            for param in &def.sig.params {
                self.mark_params(param.ty, &mut used);
            }
            self.mark_params(def.sig.ret, &mut used);
            for (position, name) in def.generic_params.iter().enumerate() {
                if position < used.len() && !used[position] {
                    pending.push(
                        Diagnostic::error(
                            "E3011",
                            format!("type parameter `{name}` is used by no field or signature"),
                            def.name_span,
                        )
                        .with_primary_label("unused type parameter")
                        .with_help("remove it, or use it in a field or signature"),
                    );
                }
            }
        }
        for index in 0..self.aliases.len() {
            let def = &self.aliases[index];
            if def.generic_params.is_empty() {
                continue;
            }
            let Some(target) = def.target else {
                continue;
            };
            let mut used = vec![false; def.generic_params.len()];
            self.mark_params(target, &mut used);
            for (position, name) in def.generic_params.iter().enumerate() {
                if position < used.len() && !used[position] {
                    pending.push(
                        Diagnostic::error(
                            "E3011",
                            format!("type parameter `{name}` is used by no field or signature"),
                            def.name_span,
                        )
                        .with_primary_label("unused type parameter")
                        .with_help("remove it, or use it in a field or signature"),
                    );
                }
            }
        }
        self.diagnostics.extend(pending);
    }

    fn mark_params(&self, ty: TyId, used: &mut [bool]) {
        match self.interner.get(ty) {
            Ty::Param(position) => {
                if let Some(slot) = used.get_mut(*position as usize) {
                    *slot = true;
                }
            }
            Ty::Tuple(elems) => {
                for elem in elems {
                    self.mark_params(*elem, used);
                }
            }
            Ty::Array(elem, _) | Ty::Slice(elem) => self.mark_params(*elem, used),
            Ty::Ref { inner, .. } | Ty::RawPtr { inner, .. } => self.mark_params(*inner, used),
            Ty::Adt(_, args) => {
                for arg in args {
                    self.mark_params(*arg, used);
                }
            }
            Ty::Fn(params, ret) => {
                for param in params {
                    self.mark_params(*param, used);
                }
                self.mark_params(*ret, used);
            }
            _ => {}
        }
    }

    fn check_main(&mut self, def: &FnDef) {
        let ret = def.sig.ret;
        if self.is_error_ty(ret) {
            return;
        }
        let ok = ret == self.unit_ty()
            || matches!(
                self.interner.get(ret),
                Ty::Adt(id, args) if self.adts[id.0 as usize].prelude
                    && self.adts[id.0 as usize].name == "Result"
                    && args.first() == Some(&self.unit_ty())
            );
        if !ok {
            let found = self.ty_name(ret);
            self.diagnostics.push(
                Diagnostic::error(
                    "E2016",
                    format!("`main` must return `()` or `Result<(), E>`, found `{found}`"),
                    def.name_span,
                )
                .with_primary_label("invalid `main` signature"),
            );
        }
    }

    fn resolve_adt_fields(&mut self, adt: AdtId) {
        let (module, node) = {
            let def = &self.adts[adt.0 as usize];
            (def.module.expect("user adt"), def.node.expect("user adt"))
        };
        self.current_module = module;
        let param_names = self.generic_param_names(module, node);
        let saved_params = std::mem::replace(&mut self.type_param_scope, param_names);
        let tree = self.tree_of(module);
        let kind = self.adts[adt.0 as usize].kind.clone();
        match kind {
            AdtKind::Struct => {
                let mut fields = Vec::new();
                if let Some(list) = syntax::first_child_of_kind(tree, node, NodeKind::FieldList) {
                    for field in syntax::child_nodes_of_kind(tree, list, NodeKind::StructField) {
                        fields.push(self.resolve_field(module, field));
                    }
                }
                self.adts[adt.0 as usize].fields = fields;
            }
            AdtKind::Enum => {
                let mut variants = Vec::new();
                for variant in syntax::child_nodes_of_kind(tree, node, NodeKind::Variant) {
                    let (name, span) = first_ident_token(self, module, variant)
                        .unwrap_or_else(|| (String::new(), tree.span(variant)));
                    let mut fields = Vec::new();
                    if let Some(list) =
                        syntax::first_child_of_kind(tree, variant, NodeKind::FieldList)
                    {
                        for field in syntax::child_nodes_of_kind(tree, list, NodeKind::StructField)
                        {
                            fields.push(self.resolve_field(module, field));
                        }
                    }
                    variants.push(crate::check::VariantDef { name, span, fields });
                }
                self.adts[adt.0 as usize].variants = variants;
            }
            AdtKind::Opaque => {}
        }
        self.type_param_scope = saved_params;
    }

    pub fn resolve_field(&mut self, module: ModuleId, field: NodeId) -> crate::check::FieldDef {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let is_pub = syntax::is_pub(tree, field);
        let named = syntax::has_direct_token(tree, field, TokenKind::Colon);
        let mut name = String::new();
        let mut span = tree.span(field);
        let mut ty = self.error_ty();
        for element in syntax::sig_children(tree, field) {
            match element {
                Element::Token(t) => {
                    let token = tree.token(t);
                    if named && name.is_empty() && token.kind == TokenKind::Ident {
                        name = token.text(source).to_string();
                        span = token.span;
                    }
                }
                Element::Node(child) if is_type_kind(tree.kind(child)) => {
                    ty = self.resolve_ty(module, child, false);
                }
                _ => {}
            }
        }
        crate::check::FieldDef {
            name,
            ty,
            is_pub,
            span,
            payload: Some(PayloadTy::Concrete(ty)),
        }
    }

    fn alias_target(&mut self, module: ModuleId, node: NodeId) -> TyId {
        let types = self.type_children(module, node);
        match types.last() {
            Some(type_node) => self.resolve_ty(module, *type_node, false),
            None => self.error_ty(),
        }
    }

    /// The type after `:` in a const item, if written.
    fn annotation_type(
        &mut self,
        module: ModuleId,
        node: NodeId,
        _colon: TokenKind,
    ) -> Option<TyId> {
        let tree = self.tree_of(module);
        let mut after_colon = false;
        let mut found = None;
        for element in syntax::sig_children(tree, node) {
            match element {
                Element::Token(t) if tree.token(t).kind == TokenKind::Colon => {
                    after_colon = true;
                }
                Element::Node(child)
                    if after_colon && found.is_none() && is_type_kind(tree.kind(child)) =>
                {
                    found = Some(child);
                }
                _ => {}
            }
        }
        found.map(|type_node| self.resolve_ty(module, type_node, false))
    }

    fn resolve_fn_signature(&mut self, index: usize, module: ModuleId, node: NodeId) {
        let tree = self.tree_of(module);
        let param_names = self.fn_scope_names(index);
        let saved_params = std::mem::replace(&mut self.type_param_scope, param_names);

        // Self type for methods (resolved once in resolve_impl_self_types,
        // with the impl's own type arguments, e.g. `Box<int>`).
        let self_ty = self.fns[index]
            .impl_self_ty
            .unwrap_or_else(|| self.error_ty());

        let mut params = Vec::new();
        if let Some(list) = syntax::first_child_of_kind(tree, node, NodeKind::ParamList) {
            for param in syntax::child_nodes_of_kind(tree, list, NodeKind::Param) {
                params.push(self.resolve_param(module, param, self_ty));
            }
        }

        let has_arrow = self.fns[index].has_arrow;
        let name_span = self.fns[index].name_span;
        let ret = if has_arrow {
            self.return_type(module, node)
        } else {
            // R15. The parser deliberately stays silent; this is semantic.
            self.diagnostics.push(
                Diagnostic::error(
                    "E2004",
                    "every function signature needs an explicit return type".to_string(),
                    name_span,
                )
                .with_primary_label("missing `-> T`")
                .with_help("write `-> ()` if the function returns nothing"),
            );
            self.error_ty()
        };

        self.type_param_scope = saved_params;
        self.fns[index].sig = FnSig { params, ret };
        self.fns[index].sig_resolved = true;
    }

    fn resolve_param(&mut self, module: ModuleId, param: NodeId, self_ty: TyId) -> ParamDef {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let mut kind = ParamKind::Normal;
        let mut name = String::new();
        let mut span = tree.span(param);
        let mut ty = self_ty;
        let mut saw_amp = false;
        for element in syntax::sig_children(tree, param) {
            match element {
                Element::Token(t) => {
                    let token = tree.token(t);
                    match token.kind {
                        TokenKind::Amp => saw_amp = true,
                        TokenKind::Keyword(zyl_lexer::Keyword::SelfValue) => {
                            name = "self".to_string();
                            span = token.span;
                            kind = if saw_amp {
                                if syntax::has_direct_kw(tree, param, zyl_lexer::Keyword::Mut) {
                                    ParamKind::SelfMutRef
                                } else {
                                    ParamKind::SelfRef
                                }
                            } else {
                                ParamKind::SelfValue
                            };
                            ty = match kind {
                                ParamKind::SelfValue => self_ty,
                                ParamKind::SelfRef => {
                                    let inner = self_ty;
                                    self.interner.intern(Ty::Ref {
                                        mutable: false,
                                        inner,
                                    })
                                }
                                ParamKind::SelfMutRef => {
                                    let inner = self_ty;
                                    self.interner.intern(Ty::Ref {
                                        mutable: true,
                                        inner,
                                    })
                                }
                                ParamKind::Normal => self_ty,
                            };
                        }
                        TokenKind::Ident if name.is_empty() => {
                            name = token.text(source).to_string();
                            span = token.span;
                        }
                        _ => {}
                    }
                }
                Element::Node(child) if is_type_kind(tree.kind(child)) => {
                    ty = self.resolve_ty(module, child, false);
                }
                _ => {}
            }
        }
        ParamDef {
            name,
            ty,
            kind,
            span,
        }
    }

    fn return_type(&mut self, module: ModuleId, node: NodeId) -> TyId {
        let tree = self.tree_of(module);
        let mut after_arrow = false;
        for element in syntax::sig_children(tree, node) {
            match element {
                Element::Token(t) if tree.token(t).kind == TokenKind::Arrow => {
                    after_arrow = true;
                }
                Element::Node(child) if after_arrow && is_type_kind(tree.kind(child)) => {
                    return self.resolve_ty(module, child, false);
                }
                _ => {}
            }
        }
        self.error_ty()
    }

    // -- type syntax ---------------------------------------------------------

    /// Resolve a type-syntax node to a `TyId`. `behind_ref` is true when
    /// this type is the direct inner type of a reference (the only place an
    /// unsized `[T]` may appear).
    pub fn resolve_ty(&mut self, module: ModuleId, node: NodeId, behind_ref: bool) -> TyId {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        match tree.kind(node) {
            NodeKind::PathType => {
                let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, node)
                    .into_iter()
                    .map(|(text, span, _)| (text, span))
                    .collect();
                if segments.len() == 1 {
                    if let Some(ty) = primitive_ty(&segments[0].0) {
                        let ty = self.interner.intern(ty);
                        return ty;
                    }
                    if let Some(index) = self
                        .type_param_scope
                        .iter()
                        .position(|name| name == &segments[0].0)
                    {
                        return self.interner.intern(Ty::Param(index as u32));
                    }
                }
                let args_node = syntax::first_child_of_kind(tree, node, NodeKind::GenericArgs);
                let mut args: Vec<TyId> = Vec::new();
                if let Some(args_node) = args_node {
                    for child in syntax::child_nodes(tree, args_node) {
                        args.push(self.resolve_ty(module, child, false));
                    }
                }
                match self.resolve_path(module, &segments, true) {
                    Some(crate::resolve::Resolved::Adt(id)) => {
                        self.instantiate_adt(module, id, args, args_node.is_some(), segments[0].1)
                    }
                    Some(crate::resolve::Resolved::Alias(id)) => {
                        self.alias_instantiated(id, args, segments[0].1)
                    }
                    Some(crate::resolve::Resolved::Variant { adt, .. }) => {
                        let _ = adt;
                        self.diag(
                            "E2009",
                            format!(
                                "`{}` is a value, not a type",
                                segments.last().map(|(n, _)| n.as_str()).unwrap_or("")
                            ),
                            segments[0].1,
                        );
                        self.error_ty()
                    }
                    Some(_) => {
                        self.diag(
                            "E2009",
                            format!(
                                "`{}` is not a type",
                                segments.last().map(|(n, _)| n.as_str()).unwrap_or("")
                            ),
                            segments[0].1,
                        );
                        self.error_ty()
                    }
                    None => self.error_ty(),
                }
            }
            NodeKind::RefType => {
                let raw = syntax::has_direct_token(tree, node, TokenKind::Star);
                let mutable = syntax::has_direct_kw(tree, node, zyl_lexer::Keyword::Mut);
                let inner_node = syntax::child_nodes(tree, node)
                    .into_iter()
                    .find(|child| is_type_kind(tree.kind(*child)));
                let inner = match inner_node {
                    Some(child) => self.resolve_ty(module, child, true),
                    None => self.error_ty(),
                };
                self.interner.intern(if raw {
                    Ty::RawPtr { mutable, inner }
                } else {
                    Ty::Ref { mutable, inner }
                })
            }
            NodeKind::SliceType => {
                let inner_node = syntax::child_nodes(tree, node)
                    .into_iter()
                    .find(|child| is_type_kind(tree.kind(*child)));
                let inner = match inner_node {
                    Some(child) => self.resolve_ty(module, child, false),
                    None => self.error_ty(),
                };
                if !behind_ref {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E2015",
                            format!(
                                "`[{}]` is unsized and may only appear behind a reference",
                                self.ty_name(inner)
                            ),
                            tree.span(node),
                        )
                        .with_primary_label("unsized type")
                        .with_help("write `&[T]` to borrow a slice"),
                    );
                }
                self.interner.intern(Ty::Slice(inner))
            }
            NodeKind::ArrayType => {
                let children = syntax::child_nodes(tree, node);
                let elem_ty = children
                    .first()
                    .map(|child| self.resolve_ty(module, *child, false))
                    .unwrap_or_else(|| self.error_ty());
                let count = self.array_length(module, node);
                self.interner.intern(Ty::Array(elem_ty, count))
            }
            NodeKind::TupleType => {
                let elems: Vec<TyId> = syntax::child_nodes(tree, node)
                    .iter()
                    .map(|child| self.resolve_ty(module, *child, false))
                    .collect();
                if elems.len() == 1 {
                    self.diag(
                        "E2009",
                        "tuples have arity at least 2".to_string(),
                        tree.span(node),
                    );
                    return elems[0];
                }
                self.interner.intern(Ty::Tuple(elems))
            }
            NodeKind::UnitType => self.unit_ty(),
            NodeKind::DynType => {
                self.feature("dyn", tree.span(node));
                self.error_ty()
            }
            NodeKind::Type => {
                // A wrapper node (not produced by today's parser): resolve
                // its single type child.
                match syntax::child_nodes(tree, node).first() {
                    Some(child) => self.resolve_ty(module, *child, behind_ref),
                    None => self.error_ty(),
                }
            }
            _ => {
                self.diag("E2009", "expected a type".to_string(), tree.span(node));
                self.error_ty()
            }
        }
    }

    fn instantiate_adt(
        &mut self,
        _module: ModuleId,
        id: AdtId,
        args: Vec<TyId>,
        has_args: bool,
        span: Span,
    ) -> TyId {
        let def = &self.adts[id.0 as usize];
        let expected = def.generic_params;
        let name = def.name.clone();
        if expected == 0 {
            if has_args {
                self.diag(
                    "E2013",
                    format!("`{name}` takes no generic arguments"),
                    span,
                );
            }
            return self.interner.intern(Ty::Adt(id, Vec::new()));
        }
        if args.len() != expected {
            self.diag(
                "E2013",
                format!(
                    "`{name}` takes {expected} generic argument{}, found {}",
                    if expected == 1 { "" } else { "s" },
                    args.len()
                ),
                span,
            );
        }
        self.interner.intern(Ty::Adt(id, args))
    }

    pub fn alias_resolved(&mut self, id: usize) -> TyId {
        self.alias_instantiated(id, Vec::new(), Span::default())
    }

    pub fn alias_instantiated(&mut self, id: usize, args: Vec<TyId>, span: Span) -> TyId {
        let expected = self.aliases[id].generic_params.len();
        if args.len() != expected {
            let name = self.aliases[id].name.clone();
            self.diag(
                "E2013",
                format!(
                    "`{name}` takes {expected} generic argument{}, found {}",
                    if expected == 1 { "" } else { "s" },
                    args.len()
                ),
                span,
            );
        }
        let target = self.alias_target_resolved(id);
        if args.is_empty() {
            return target;
        }
        let subs: std::collections::HashMap<u32, TyId> = args
            .into_iter()
            .enumerate()
            .map(|(index, ty)| (index as u32, ty))
            .collect();
        self.substitute(target, &subs)
    }

    fn alias_target_resolved(&mut self, id: usize) -> TyId {
        if let Some(target) = self.aliases[id].target {
            return target;
        }
        if self.aliases[id].resolving {
            return self.error_ty();
        }
        self.aliases[id].resolving = true;
        let (module, node) = (self.aliases[id].module, self.aliases[id].node);
        self.current_module = module;
        let saved_params = std::mem::replace(
            &mut self.type_param_scope,
            self.aliases[id].generic_params.clone(),
        );
        let target = self.alias_target(module, node);
        self.type_param_scope = saved_params;
        self.current_module = self.graph.root;
        self.aliases[id].resolving = false;
        self.aliases[id].target = Some(target);
        target
    }

    /// Substitute type parameters (by index) throughout a type.
    pub fn substitute(&mut self, ty: TyId, subs: &std::collections::HashMap<u32, TyId>) -> TyId {
        match self.interner.get(ty).clone() {
            Ty::Param(index) => subs.get(&index).copied().unwrap_or(ty),
            Ty::Tuple(elems) => {
                let elems: Vec<TyId> = elems
                    .iter()
                    .map(|elem| self.substitute(*elem, subs))
                    .collect();
                self.interner.intern(Ty::Tuple(elems))
            }
            Ty::Array(elem, count) => {
                let elem = self.substitute(elem, subs);
                self.interner.intern(Ty::Array(elem, count))
            }
            Ty::Slice(elem) => {
                let elem = self.substitute(elem, subs);
                self.interner.intern(Ty::Slice(elem))
            }
            Ty::Ref { mutable, inner } => {
                let inner = self.substitute(inner, subs);
                self.interner.intern(Ty::Ref { mutable, inner })
            }
            Ty::RawPtr { mutable, inner } => {
                let inner = self.substitute(inner, subs);
                self.interner.intern(Ty::RawPtr { mutable, inner })
            }
            Ty::Adt(id, args) => {
                let args: Vec<TyId> = args.iter().map(|arg| self.substitute(*arg, subs)).collect();
                self.interner.intern(Ty::Adt(id, args))
            }
            Ty::Fn(params, ret) => {
                let params: Vec<TyId> = params
                    .iter()
                    .map(|param| self.substitute(*param, subs))
                    .collect();
                let ret = self.substitute(ret, subs);
                self.interner.intern(Ty::Fn(params, ret))
            }
            _ => ty,
        }
    }

    /// Whether the type mentions any type parameter.
    pub fn contains_param(&self, ty: TyId) -> bool {
        match self.interner.get(ty) {
            Ty::Param(_) => true,
            Ty::Tuple(elems) => elems.iter().any(|elem| self.contains_param(*elem)),
            Ty::Array(elem, _) | Ty::Slice(elem) => self.contains_param(*elem),
            Ty::Ref { inner, .. } | Ty::RawPtr { inner, .. } => self.contains_param(*inner),
            Ty::Adt(_, args) => args.iter().any(|arg| self.contains_param(*arg)),
            Ty::Fn(params, ret) => {
                params.iter().any(|param| self.contains_param(*param)) || self.contains_param(*ret)
            }
            _ => false,
        }
    }

    /// Unify a formal parameter type with an argument type, recording
    /// parameter bindings into `subs`.
    pub fn unify(
        &mut self,
        formal: TyId,
        arg: TyId,
        subs: &mut std::collections::HashMap<u32, TyId>,
    ) {
        if self.is_error_ty(arg) {
            return;
        }
        match (
            self.interner.get(formal).clone(),
            self.interner.get(arg).clone(),
        ) {
            (Ty::Param(index), _) => {
                subs.entry(index).or_insert(arg);
            }
            (Ty::Adt(fid, fargs), Ty::Adt(aid, aargs)) if fid == aid => {
                for (f, a) in fargs.iter().zip(aargs.iter()) {
                    self.unify(*f, *a, subs);
                }
            }
            (Ty::Tuple(felems), Ty::Tuple(aelems)) => {
                for (f, a) in felems.iter().zip(aelems.iter()) {
                    self.unify(*f, *a, subs);
                }
            }
            (Ty::Array(felem, _), Ty::Array(aelem, _)) | (Ty::Slice(felem), Ty::Slice(aelem)) => {
                self.unify(felem, aelem, subs);
            }
            (Ty::Ref { inner: fi, .. }, Ty::Ref { inner: ai, .. })
            | (Ty::RawPtr { inner: fi, .. }, Ty::RawPtr { inner: ai, .. }) => {
                self.unify(fi, ai, subs);
            }
            (Ty::Fn(fparams, fret), Ty::Fn(aparams, aret)) => {
                for (f, a) in fparams.iter().zip(aparams.iter()) {
                    self.unify(*f, *a, subs);
                }
                self.unify(fret, aret, subs);
            }
            _ => {}
        }
    }

    fn array_length(&mut self, module: ModuleId, node: NodeId) -> u64 {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        // Children: [elem type, length expr]. The length is the second node.
        let children = syntax::child_nodes(tree, node);
        let Some(len_node) = children.get(1) else {
            return 0;
        };
        // `[T; N]`: N must be an integer literal in Phase 3.
        let literal = find_int_literal_token(tree, source, *len_node);
        match literal {
            Some((text, span)) => match zyl_lexer::literal::parse_int(&text) {
                Some(value) if value <= u64::MAX as u128 => value as u64,
                _ => {
                    self.diag("E2014", "array length is out of range".to_string(), span);
                    0
                }
            },
            None => {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E2014",
                        "array length must be a constant".to_string(),
                        tree.span(*len_node),
                    )
                    .with_primary_label("not a constant")
                    .with_help("write an integer literal, e.g. `[int; 4]`"),
                );
                0
            }
        }
    }
}

fn first_ident_token(checker: &Checker, module: ModuleId, node: NodeId) -> Option<(String, Span)> {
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

fn find_int_literal_token(
    tree: &zyl_parser::Tree,
    source: &str,
    node: NodeId,
) -> Option<(String, Span)> {
    for element in tree.children(node) {
        match *element {
            Element::Token(t) => {
                let token = tree.token(t);
                if token.kind == TokenKind::Int {
                    return Some((token.text(source).to_string(), token.span));
                }
            }
            Element::Node(child) => {
                if let Some(found) = find_int_literal_token(tree, source, child) {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn primitive_ty(name: &str) -> Option<Ty> {
    Some(match name {
        "int" | "i64" => Ty::Int,
        "i8" => Ty::I8,
        "i16" => Ty::I16,
        "i32" => Ty::I32,
        "i128" => Ty::I128,
        "u8" => Ty::U8,
        "u16" => Ty::U16,
        "u32" => Ty::U32,
        "u64" => Ty::U64,
        "u128" => Ty::U128,
        "float" | "f64" => Ty::Float,
        "f32" => Ty::F32,
        "bool" => Ty::Bool,
        "char" => Ty::Char,
        "str" => Ty::Str,
        "string" => Ty::String,
        _ => return None,
    })
}

pub fn is_type_kind(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::PathType
            | NodeKind::RefType
            | NodeKind::ArrayType
            | NodeKind::SliceType
            | NodeKind::TupleType
            | NodeKind::UnitType
            | NodeKind::DynType
            | NodeKind::Type
    )
}
