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

/// Development-only code reserved for features that arrive in a later
/// phase. Not part of the released code space; currently unused.
pub const E_FEATURE: &str = "E0000";

pub const PRELUDE: [&str; 7] = ["Option", "Result", "Vec", "Map", "Range", "Box", "ArenaVec"];

/// Prelude trait names (the closed operator-trait set). Like `PRELUDE`,
/// these cannot be redefined by user code (`E1004`).
pub const PRELUDE_TRAITS: [&str; 12] = [
    "Add", "Sub", "Mul", "Div", "Rem", "Neg", "Eq", "Ord", "Index", "IndexMut", "Error", "Drop",
];

pub use crate::ty::TraitId;

/// One declared bound (`T: Ord`, from an inline bound or a `where`
/// predicate). `param` indexes the declaring item's type-parameter scope.
#[derive(Clone, Debug)]
pub struct GenericBound {
    pub param: u32,
    pub trait_id: TraitId,
    pub trait_args: Vec<TyId>,
    pub span: Span,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ItemDef {
    Fn(usize),
    Adt(AdtId),
    Variant { adt: AdtId, index: usize },
    Const(usize),
    Alias(usize),
    Module(ModuleId),
    Trait(TraitId),
}

#[derive(Clone, Debug)]
pub struct AssocTypeDef {
    pub name: String,
    pub name_span: Span,
    /// The declaration carried a default (`type Item = int;`).
    pub has_default: bool,
    /// The resolved default type, when one was written. Indices follow the
    /// trait scope (`Self` is 0, then the trait's parameters).
    pub default_ty: Option<TyId>,
}

#[derive(Clone, Debug)]
pub struct TraitDef {
    pub name: String,
    pub module: ModuleId,
    pub node: zyl_parser::NodeId,
    pub name_span: Span,
    /// Whether this trait comes from the prelude/stdlib rather than the
    /// current crate. Only affects the orphan rule (`E3001`).
    pub prelude: bool,
    /// The trait's own type parameters (`Self` is the implicit parameter 0
    /// of its methods, not one of these).
    pub generic_params: Vec<String>,
    pub supertraits: Vec<TraitId>,
    /// Declared methods in declaration order, as indices into `Checker::fns`.
    pub methods: Vec<usize>,
    /// Associated types in declaration order.
    pub assoc_types: Vec<AssocTypeDef>,
    /// Bounds on this trait's own parameters (`trait Foo<T: Bar>`), with
    /// indices in the trait scope (`Self` is 0).
    pub bounds: Vec<GenericBound>,
}

#[derive(Clone, Debug)]
pub struct TraitImpl {
    pub trait_id: TraitId,
    /// Trait arguments as written on the impl (empty for a non-generic trait).
    pub trait_args: Vec<TyId>,
    /// Self type template; may mention the impl's own parameters.
    pub self_ty: TyId,
    /// The impl's own type-parameter names.
    pub generic_params: Vec<String>,
    pub module: ModuleId,
    pub name_span: Span,
    /// Trait method name → impl method (index into `Checker::fns`).
    pub methods: HashMap<String, usize>,
    /// Associated type name → type as written in the impl (impl scope).
    pub assoc_types: HashMap<String, TyId>,
    /// Bounds on the impl's own parameters, indices in the impl scope.
    pub bounds: Vec<GenericBound>,
}

/// What a method call resolves to. `trait_impl` is the matching impl when
/// the method is dispatched through a trait.
#[derive(Clone, Debug)]
pub enum MethodLookup {
    Found {
        fn_id: usize,
        trait_impl: Option<usize>,
    },
    /// Two or more traits provide the name for this receiver.
    Ambiguous(Vec<String>),
    Missing,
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
    /// Bounds on this type's parameters, indices in its own scope.
    pub bounds: Vec<GenericBound>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ParamKind {
    Normal,
    SelfValue,
    SelfRef,
    SelfMutRef,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PointerOwnership {
    Borrowed,
    Owned,
    Out,
}

#[derive(Clone, Debug)]
pub struct ParamDef {
    pub name: String,
    pub ty: TyId,
    pub kind: ParamKind,
    pub span: Span,
    /// `borrowed` / `owned` / `out` before the type, required on `extern`
    /// pointer parameters (E5007).
    pub ownership: Option<PointerOwnership>,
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
    /// Declared `unsafe fn`: the body is an unsafe context and a call
    /// outside `unsafe` is `E5003`.
    pub is_unsafe: bool,
    /// Declared `extern "C"`: a link-time symbol with no Zyl body.
    pub is_extern: bool,
    /// Whether the declaration carries a `requires` contract.
    pub has_requires: bool,
    pub self_adt: Option<AdtId>,
    pub has_arrow: bool,
    pub sig_resolved: bool,
    /// Generic parameter names declared by this function (may be empty).
    pub generic_params: Vec<String>,
    /// Generic parameter names of the enclosing impl/adts this method
    /// belongs to (for methods, the ADT's parameters).
    pub owner_generic_params: Vec<String>,
    /// The `Self` type of the enclosing impl, resolved in the impl's
    /// parameter scope (e.g. `Box<$0>` for `impl<T> Box<T>`). Trait method
    /// declarations use `$0` for `Self`.
    pub impl_self_ty: Option<TyId>,
    /// The declaring trait, for methods declared by `trait` or supplied by
    /// `impl Trait for Type`.
    pub trait_id: Option<TraitId>,
    /// Bounds declared on this function's own parameters and (for methods,
    /// copied at impl resolution) on the enclosing impl's parameters.
    /// Indices are in this function's scope (owner parameters first).
    pub bounds: Vec<GenericBound>,
    /// Contract strictness: 0 = check (default), 1 = strict, 2 = prove.
    pub level: u8,
    /// Declared `@pure`: total and side-effect-free (checked in bodies, E6006).
    pub pure: bool,
    /// Compiler-provided method (prelude Vec/Map/String surface): no
    /// body exists; MIR/codegen/interp lower calls by intrinsic name.
    pub intrinsic: bool,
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
    /// `type` definitions in the impl body (associated types).
    pub assoc: Vec<NodeId>,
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
    pub traits: Vec<TraitDef>,
    pub trait_impls: Vec<TraitImpl>,
    pub inherent_methods: HashMap<AdtId, Vec<usize>>,
    pub pending_impls: Vec<PendingImpl>,
    /// The function whose body is being checked, for `Self`-receiver
    /// dispatch inside trait default methods.
    pub current_fn: Option<usize>,
    /// The enclosing impl's self type while resolving a method signature
    /// or body, so a bare `Self` in type position resolves to it (in trait
    /// declarations `Self` is simply parameter 0 of the scope).
    pub current_self_ty: Option<TyId>,
    /// Traits named by a `dyn Trait` type anywhere in the crate.
    pub used_dyn_traits: HashSet<TraitId>,
    /// (`TraitId` as u32, method) pairs already reported object-unsafe.
    pub dyn_safety_reported: HashSet<(u32, String)>,
    /// True while inferring an assignment target that is an index
    /// expression (so trait indexing requires `IndexMut`, not `Index`).
    pub index_write_context: bool,
    pub prelude: HashMap<String, AdtId>,
    /// Prelude (operator) trait name → id.
    pub prelude_traits: HashMap<String, TraitId>,
    pub diagnostics: Vec<Diagnostic>,
    /// Unknown (module, name) pairs already reported, for one-error-per-cause.
    pub reported_unknown: HashSet<(ModuleId, String)>,
    /// Generic parameter names in scope while resolving one item's types.
    pub type_param_scope: Vec<String>,
    /// Bounds in scope while resolving one item's types (for
    /// associated-type projections `T::Item`).
    pub current_bounds: Vec<GenericBound>,
    /// Trait whose method signature is being resolved, if any (for
    /// `Self::Item` projections).
    pub current_trait: Option<TraitId>,
    /// Spans already given the development-only feature diagnostic.
    pub feature_spans: HashSet<(u32, u32)>,
    /// File of the module currently being checked (for token text lookups
    /// the passes always re-derive it from the graph instead).
    pub current_module: ModuleId,
    /// Default contract level (CLI `--level`) for items without an
    /// explicit `@level(...)`: 0 check, 1 strict, 2 prove.
    pub default_level: u8,
    /// `(fn id, clause index among the fn's Contract children)` pairs
    /// discharged at `prove` — MIR skips their runtime checks.
    pub proved_clauses: HashSet<(usize, usize)>,
    /// `(file, start, end)` spans of call sites and invariant clauses
    /// discharged at `prove` — MIR skips their runtime checks.
    pub proved_sites: HashSet<(u32, u32, u32)>,
    /// Closure literal node → inferred `Fn` type (for MIR lifting).
    pub closure_tys: HashMap<NodeId, TyId>,
    /// Refinement newtypes by ADT id: inclusive `(lo, hi)` range.
    pub refinements: HashMap<AdtId, (i128, i128)>,
    /// Bodies a previous clean check already verified, as
    /// `(signature hash, body hash)` pairs. Only the incremental check
    /// path sets this; `None` checks every body.
    pub body_filter: Option<HashSet<(u64, u64)>>,
    /// Explicit `let` annotation spans retained during checking, keyed
    /// by binding span `(file id, start)` — the provenance
    /// `query why-type` reports instead of re-deriving it from syntax.
    pub let_annotations: HashMap<(u32, u32), Span>,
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
            traits: Vec::new(),
            trait_impls: Vec::new(),
            inherent_methods: HashMap::new(),
            pending_impls: Vec::new(),
            current_fn: None,
            current_self_ty: None,
            used_dyn_traits: HashSet::new(),
            dyn_safety_reported: HashSet::new(),
            index_write_context: false,
            prelude: HashMap::new(),
            prelude_traits: HashMap::new(),
            diagnostics: Vec::new(),
            reported_unknown: HashSet::new(),
            type_param_scope: Vec::new(),
            current_bounds: Vec::new(),
            current_trait: None,
            feature_spans: HashSet::new(),
            current_module: graph.root,
            default_level: 0,
            proved_clauses: HashSet::new(),
            proved_sites: HashSet::new(),
            closure_tys: HashMap::new(),
            refinements: HashMap::new(),
            body_filter: None,
            let_annotations: HashMap::new(),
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
    /// Nesting depth of `unsafe` blocks. Inside an `unsafe fn` the body
    /// starts at 1; everything that needs `unsafe` checks `> 0`.
    pub unsafe_depth: u32,
    /// Enclosing arena names, innermost last (`arena a { ... }`).
    pub arenas: Vec<String>,
}

impl Env {
    pub fn new(fn_ret: TyId, self_adt: Option<AdtId>) -> Self {
        Self {
            scopes: vec![HashMap::new()],
            loops: Vec::new(),
            fn_ret,
            self_adt,
            unsafe_depth: 0,
            arenas: Vec::new(),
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
    check_retain_level(graph, None)
}

/// Like [`check_retain`], but reusing bodies a previous clean check
/// already verified. `clean` holds `(signature hash, body hash)` pairs
/// from the incremental cache; matching bodies are skipped.
pub fn check_retain_cached<'g>(graph: &'g ModuleGraph, clean: &HashSet<(u64, u64)>) -> Checked<'g> {
    let indexed = run_checks_filtered(graph, 0, Some(clean));
    Checked {
        checker: indexed.0,
        diagnostics: indexed.1,
    }
}

/// Like [`check_retain`] with an incremental body filter.
pub fn check_retain_level<'g>(graph: &'g ModuleGraph, level: Option<u8>) -> Checked<'g> {
    let indexed = run_checks(graph, level.unwrap_or(0));
    Checked {
        checker: indexed.0,
        diagnostics: indexed.1,
    }
}

fn run_checks(graph: &ModuleGraph, default_level: u8) -> (Checker<'_>, Vec<Diagnostic>) {
    run_checks_filtered(graph, default_level, None)
}

fn run_checks_filtered<'g>(
    graph: &'g ModuleGraph,
    default_level: u8,
    body_filter: Option<&HashSet<(u64, u64)>>,
) -> (Checker<'g>, Vec<Diagnostic>) {
    let timings = std::env::var_os("ZYL_TIMINGS").is_some();
    let mut mark = std::time::Instant::now();
    let stage = |name: &str, mark: &mut std::time::Instant| {
        if timings {
            eprintln!("zyl-sema: {name}: {:?}", mark.elapsed());
            *mark = std::time::Instant::now();
        }
    };
    let mut checker = Checker::new(graph);
    checker.default_level = default_level;
    checker.body_filter = body_filter.cloned();
    checker.register_prelude();
    stage("prelude", &mut mark);
    checker.collect_declarations();
    stage("declarations", &mut mark);
    checker.register_sync_intrinsics();
    checker.process_imports();
    stage("imports", &mut mark);
    checker.resolve_impl_self_types();
    stage("impl-self", &mut mark);
    checker.resolve_signatures();
    stage("signatures", &mut mark);
    checker.check_dyn_object_safety();
    stage("dyn", &mut mark);
    checker.check_bodies();
    stage("bodies", &mut mark);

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
    run_checks(graph, 0).1
}

impl<'g> Checker<'g> {
    pub fn register_prelude(&mut self) {
        let specs: [(&str, usize); 7] = [
            ("Option", 1),
            ("Result", 2),
            ("Vec", 1),
            ("Map", 2),
            ("Range", 1),
            ("Box", 1),
            ("ArenaVec", 1),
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
                bounds: Vec::new(),
            });
            self.prelude.insert(name.to_string(), id);
        }
        self.register_prelude_traits();
        self.register_vec_intrinsics();
        self.register_map_intrinsics();
        self.register_arena_vec_intrinsics();
    }

    /// Prelude `Map<K, V>` surface as intrinsic methods (insertion
    /// order preserved; runtime does the scanning).
    fn register_map_intrinsics(&mut self) {
        let Some(map_id) = self.prelude.get("Map").copied() else {
            return;
        };
        let option_id = self.prelude.get("Option").copied();
        let dummy = Span::empty(FileId(0), 0);
        let k = self.interner.intern(Ty::Param(0));
        let v = self.interner.intern(Ty::Param(1));
        let map_t = self.interner.intern(Ty::Adt(map_id, vec![k, v]));
        let ref_map = self.interner.intern(Ty::Ref {
            mutable: false,
            inner: map_t,
        });
        let ref_mut_map = self.interner.intern(Ty::Ref {
            mutable: true,
            inner: map_t,
        });
        let option_v = option_id.map(|id| self.interner.intern(Ty::Adt(id, vec![v])));
        let option_ref_v = option_id.map(|id| {
            let ref_v = self.interner.intern(Ty::Ref {
                mutable: false,
                inner: v,
            });
            self.interner.intern(Ty::Adt(id, vec![ref_v]))
        });
        let int_ty = self.interner.intern(Ty::Int);
        let bool_ty = self.interner.intern(Ty::Bool);
        let param = |name: &str, ty: TyId, kind: ParamKind| ParamDef {
            name: name.to_string(),
            ty,
            kind,
            span: dummy,
            ownership: None,
        };
        let specs: Vec<(&str, Vec<ParamDef>, TyId, bool)> = vec![
            ("new", vec![], map_t, false),
            (
                "insert",
                vec![
                    param("self", ref_mut_map, ParamKind::SelfMutRef),
                    param("key", k, ParamKind::Normal),
                    param("value", v, ParamKind::Normal),
                ],
                option_v.unwrap_or(map_t),
                true,
            ),
            (
                "get",
                vec![
                    param("self", ref_map, ParamKind::SelfRef),
                    param("key", k, ParamKind::Normal),
                ],
                option_ref_v.unwrap_or(map_t),
                true,
            ),
            (
                "contains",
                vec![
                    param("self", ref_map, ParamKind::SelfRef),
                    param("key", k, ParamKind::Normal),
                ],
                bool_ty,
                true,
            ),
            (
                "remove",
                vec![
                    param("self", ref_mut_map, ParamKind::SelfMutRef),
                    param("key", k, ParamKind::Normal),
                ],
                option_v.unwrap_or(map_t),
                true,
            ),
            (
                "len",
                vec![param("self", ref_map, ParamKind::SelfRef)],
                int_ty,
                true,
            ),
            (
                "is_empty",
                vec![param("self", ref_map, ParamKind::SelfRef)],
                bool_ty,
                true,
            ),
        ];
        let mut ids = Vec::new();
        for (name, params, ret, is_method) in specs {
            let id = self.fns.len();
            self.fns.push(FnDef {
                name: name.to_string(),
                module: self.graph.root,
                node: NodeId(0),
                sig: FnSig { params, ret },
                name_span: dummy,
                is_method,
                is_unsafe: false,
                is_extern: false,
                has_requires: false,
                self_adt: Some(map_id),
                has_arrow: true,
                sig_resolved: true,
                generic_params: Vec::new(),
                owner_generic_params: vec!["K".to_string(), "V".to_string()],
                impl_self_ty: Some(map_t),
                trait_id: None,
                bounds: Vec::new(),
                level: 0,
                pure: false,
                intrinsic: true,
            });
            ids.push(id);
        }
        self.inherent_methods.insert(map_id, ids);
    }

    /// Prelude `ArenaVec<T>` surface as intrinsic methods: the
    /// arena-owned sibling of `Vec<T>`. Buffers are allocated from the
    /// arena named at `new_in` (growth leaks the old buffer into the
    /// arena; dropping the vector frees nothing). `new_in`'s arena
    /// argument is typed by name in `infer_call`, hence the `Error`
    /// parameter type here (it matches anything).
    fn register_arena_vec_intrinsics(&mut self) {
        let Some(vec_id) = self.prelude.get("ArenaVec").copied() else {
            return;
        };
        let option_id = self.prelude.get("Option").copied();
        let dummy = Span::empty(FileId(0), 0);
        let t = self.interner.intern(Ty::Param(0));
        let vec_t = self.interner.intern(Ty::Adt(vec_id, vec![t]));
        let ref_vec = self.interner.intern(Ty::Ref {
            mutable: false,
            inner: vec_t,
        });
        let ref_mut_vec = self.interner.intern(Ty::Ref {
            mutable: true,
            inner: vec_t,
        });
        let option_t = option_id.map(|id| self.interner.intern(Ty::Adt(id, vec![t])));
        let option_ref_t = option_id.map(|id| {
            let ref_t = self.interner.intern(Ty::Ref {
                mutable: false,
                inner: t,
            });
            self.interner.intern(Ty::Adt(id, vec![ref_t]))
        });
        let int_ty = self.interner.intern(Ty::Int);
        let bool_ty = self.interner.intern(Ty::Bool);
        let unit = self.unit_ty();
        let param = |name: &str, ty: TyId, kind: ParamKind| ParamDef {
            name: name.to_string(),
            ty,
            kind,
            span: dummy,
            ownership: None,
        };
        let specs: Vec<(&str, Vec<ParamDef>, TyId, bool)> = vec![
            (
                "new_in",
                vec![param("arena", self.error_ty(), ParamKind::Normal)],
                vec_t,
                false,
            ),
            (
                "push",
                vec![
                    param("self", ref_mut_vec, ParamKind::SelfMutRef),
                    param("value", t, ParamKind::Normal),
                ],
                unit,
                true,
            ),
            (
                "pop",
                vec![param("self", ref_mut_vec, ParamKind::SelfMutRef)],
                option_t.unwrap_or(vec_t),
                true,
            ),
            (
                "len",
                vec![param("self", ref_vec, ParamKind::SelfRef)],
                int_ty,
                true,
            ),
            (
                "is_empty",
                vec![param("self", ref_vec, ParamKind::SelfRef)],
                bool_ty,
                true,
            ),
            (
                "get",
                vec![
                    param("self", ref_vec, ParamKind::SelfRef),
                    param("index", int_ty, ParamKind::Normal),
                ],
                option_ref_t.unwrap_or(vec_t),
                true,
            ),
            (
                "clear",
                vec![param("self", ref_mut_vec, ParamKind::SelfMutRef)],
                unit,
                true,
            ),
        ];
        let mut ids = Vec::new();
        for (name, params, ret, is_method) in specs {
            let id = self.fns.len();
            self.fns.push(FnDef {
                name: name.to_string(),
                module: self.graph.root,
                node: NodeId(0),
                sig: FnSig { params, ret },
                name_span: dummy,
                is_method,
                is_unsafe: false,
                is_extern: false,
                has_requires: false,
                self_adt: Some(vec_id),
                has_arrow: true,
                sig_resolved: true,
                generic_params: Vec::new(),
                owner_generic_params: vec!["T".to_string()],
                impl_self_ty: Some(vec_t),
                trait_id: None,
                bounds: Vec::new(),
                level: 0,
                pure: false,
                intrinsic: true,
            });
            ids.push(id);
        }
        self.inherent_methods.insert(vec_id, ids);
    }

    /// Prelude `Vec<T>` surface as intrinsic methods (no bodies; MIR,
    /// codegen, and the interpreter lower them by name — see
    /// `docs/contracts.md` siblings in the stdlib plan). `new` is an
    /// associated function; the rest are methods.
    fn register_vec_intrinsics(&mut self) {
        let Some(vec_id) = self.prelude.get("Vec").copied() else {
            return;
        };
        let option_id = self.prelude.get("Option").copied();
        let dummy = Span::empty(FileId(0), 0);
        let t = self.interner.intern(Ty::Param(0));
        let u = self.interner.intern(Ty::Param(1));
        let vec_t = self.interner.intern(Ty::Adt(vec_id, vec![t]));
        let vec_vec_t = self.interner.intern(Ty::Adt(vec_id, vec![vec_t]));
        let ref_vec = self.interner.intern(Ty::Ref {
            mutable: false,
            inner: vec_t,
        });
        let ref_mut_vec = self.interner.intern(Ty::Ref {
            mutable: true,
            inner: vec_t,
        });
        let option_t = option_id.map(|id| self.interner.intern(Ty::Adt(id, vec![t])));
        let option_ref_t = option_id.map(|id| {
            let ref_t = self.interner.intern(Ty::Ref {
                mutable: false,
                inner: t,
            });
            self.interner.intern(Ty::Adt(id, vec![ref_t]))
        });
        let slice_t = self.interner.intern(Ty::Slice(t));
        let slice_ref_t = self.interner.intern(Ty::Ref {
            mutable: false,
            inner: slice_t,
        });
        let int_ty = self.interner.intern(Ty::Int);
        let bool_ty = self.interner.intern(Ty::Bool);
        let unit = self.unit_ty();
        let param = |name: &str, ty: TyId, kind: ParamKind| ParamDef {
            name: name.to_string(),
            ty,
            kind,
            span: dummy,
            ownership: None,
        };
        let specs: Vec<(&str, Vec<ParamDef>, TyId, bool)> = vec![
            ("new", vec![], vec_t, false),
            (
                "push",
                vec![
                    param("self", ref_mut_vec, ParamKind::SelfMutRef),
                    param("value", t, ParamKind::Normal),
                ],
                unit,
                true,
            ),
            (
                "pop",
                vec![param("self", ref_mut_vec, ParamKind::SelfMutRef)],
                option_t.unwrap_or(vec_t),
                true,
            ),
            (
                "len",
                vec![param("self", ref_vec, ParamKind::SelfRef)],
                int_ty,
                true,
            ),
            (
                "is_empty",
                vec![param("self", ref_vec, ParamKind::SelfRef)],
                bool_ty,
                true,
            ),
            (
                "get",
                vec![
                    param("self", ref_vec, ParamKind::SelfRef),
                    param("index", int_ty, ParamKind::Normal),
                ],
                option_ref_t.unwrap_or(vec_t),
                true,
            ),
            (
                "clear",
                vec![param("self", ref_mut_vec, ParamKind::SelfMutRef)],
                unit,
                true,
            ),
            (
                "extend",
                vec![
                    param("self", ref_mut_vec, ParamKind::SelfMutRef),
                    param("other", slice_ref_t, ParamKind::Normal),
                ],
                unit,
                true,
            ),
            (
                "iter",
                vec![param("self", ref_vec, ParamKind::SelfRef)],
                self.interner.intern(Ty::Ref {
                    mutable: false,
                    inner: slice_t,
                }),
                true,
            ),
            (
                "windows",
                vec![
                    param("self", ref_vec, ParamKind::SelfRef),
                    param("size", int_ty, ParamKind::Normal),
                ],
                vec_vec_t,
                true,
            ),
            (
                "chunks",
                vec![
                    param("self", ref_vec, ParamKind::SelfRef),
                    param("size", int_ty, ParamKind::Normal),
                ],
                vec_vec_t,
                true,
            ),
            (
                "sort",
                vec![param("self", ref_mut_vec, ParamKind::SelfMutRef)],
                unit,
                true,
            ),
            (
                "map",
                vec![
                    param("self", ref_vec, ParamKind::SelfRef),
                    param(
                        "f",
                        self.interner.intern(Ty::Fn(vec![t], u)),
                        ParamKind::Normal,
                    ),
                ],
                self.interner.intern(Ty::Adt(vec_id, vec![u])),
                true,
            ),
            (
                "filter",
                vec![
                    param("self", ref_vec, ParamKind::SelfRef),
                    param(
                        "f",
                        self.interner.intern(Ty::Fn(vec![t], bool_ty)),
                        ParamKind::Normal,
                    ),
                ],
                vec_t,
                true,
            ),
            (
                "fold",
                vec![
                    param("self", ref_vec, ParamKind::SelfRef),
                    param("init", u, ParamKind::Normal),
                    param(
                        "f",
                        self.interner.intern(Ty::Fn(vec![u, t], u)),
                        ParamKind::Normal,
                    ),
                ],
                u,
                true,
            ),
            (
                "sort_by",
                vec![
                    param("self", ref_mut_vec, ParamKind::SelfMutRef),
                    param(
                        "f",
                        self.interner.intern(Ty::Fn(vec![t, t], int_ty)),
                        ParamKind::Normal,
                    ),
                ],
                unit,
                true,
            ),
        ];
        let mut ids = Vec::new();
        for (name, params, ret, is_method) in specs {
            let id = self.fns.len();
            self.fns.push(FnDef {
                name: name.to_string(),
                module: self.graph.root,
                node: NodeId(0),
                sig: FnSig { params, ret },
                name_span: dummy,
                is_method,
                is_unsafe: false,
                is_extern: false,
                has_requires: false,
                self_adt: Some(vec_id),
                has_arrow: true,
                sig_resolved: true,
                generic_params: Vec::new(),
                owner_generic_params: vec!["T".to_string()],
                impl_self_ty: Some(vec_t),
                trait_id: None,
                bounds: Vec::new(),
                level: 0,
                pure: false,
                intrinsic: true,
            });
            ids.push(id);
        }
        // `sort` requires `T: Ord`.
        if let Some(ord_id) = self.prelude_traits.get("Ord").copied() {
            for id in &ids {
                if self.fns[*id].name == "sort" {
                    self.fns[*id].bounds.push(GenericBound {
                        param: 0,
                        trait_id: ord_id,
                        trait_args: Vec::new(),
                        span: dummy,
                    });
                }
            }
        }
        // Higher-order methods own one extra type parameter (`U`/`Acc`).
        for id in &ids {
            match self.fns[*id].name.as_str() {
                "map" | "fold" => {
                    self.fns[*id].generic_params = vec!["U".to_string()];
                }
                _ => {}
            }
        }
        self.inherent_methods.insert(vec_id, ids);
    }

    /// Intrinsic methods for the `std::sync` / `std::thread` /
    /// `std::rc` types declared in the stdlib Zyl sources. Same
    /// pattern as the prelude Vec/Map registration: FnDefs with
    /// `intrinsic = true`, lowered directly to sync rvalues in MIR.
    /// Runs after declaration collection so the ADT ids exist.
    fn register_sync_intrinsics(&mut self) {
        fn find_adt(checker: &Checker, path: &[&str], name: &str) -> Option<AdtId> {
            let segments: Vec<String> = path.iter().map(|s| s.to_string()).collect();
            let module = checker.graph.find_by_path(&segments)?;
            checker
                .adts
                .iter()
                .position(|def| def.name == name && def.module == Some(module))
                .map(|index| AdtId(index as u32))
        }
        let sync = ["std", "sync"];
        let thread = ["std", "thread"];
        let rc_path = ["std", "rc"];
        // Each module registers independently: a crate using only
        // `std::thread` (no sync/rc) still gets nursery intrinsics.
        let mutex_id = find_adt(self, &sync, "Mutex");
        let guard_id = find_adt(self, &sync, "MutexGuard");
        let rwlock_id = find_adt(self, &sync, "RwLock");
        let rw_read_id = find_adt(self, &sync, "RwReadGuard");
        let rw_write_id = find_adt(self, &sync, "RwWriteGuard");
        let ordering_id = find_adt(self, &sync, "Ordering");
        let atomic_int_id = find_adt(self, &sync, "AtomicInt");
        let atomic_bool_id = find_adt(self, &sync, "AtomicBool");
        let sender_id = find_adt(self, &sync, "Sender");
        let receiver_id = find_adt(self, &sync, "Receiver");
        let handle_id = find_adt(self, &thread, "JoinHandle");
        let nursery_id = find_adt(self, &thread, "Nursery");
        let rc_id = find_adt(self, &rc_path, "Rc");
        let dummy = Span::empty(FileId(0), 0);
        let t = self.interner.intern(Ty::Param(0));
        let int_ty = self.interner.intern(Ty::Int);
        let bool_ty = self.interner.intern(Ty::Bool);
        let unit = self.unit_ty();
        let option_id = self.prelude.get("Option").copied();
        let result_id = self.prelude.get("Result").copied();
        let vec_id = self.prelude.get("Vec").copied();
        let adt_ty = |interner: &mut Interner, id: AdtId, args: Vec<TyId>| {
            interner.intern(Ty::Adt(id, args))
        };
        let ref_of = |interner: &mut Interner, inner: TyId, mutable: bool| {
            interner.intern(Ty::Ref { mutable, inner })
        };
        let ref_t = ref_of(&mut self.interner, t, false);
        let ref_mut_t = ref_of(&mut self.interner, t, true);
        let method = |checker: &mut Checker,
                      adt: AdtId,
                      name: &str,
                      params: Vec<ParamDef>,
                      ret: TyId,
                      is_method: bool,
                      owner_params: Vec<String>| {
            let id = checker.fns.len();
            checker.fns.push(FnDef {
                name: name.to_string(),
                module: checker.adts[adt.0 as usize]
                    .module
                    .unwrap_or(checker.graph.root),
                node: NodeId(0),
                sig: FnSig { params, ret },
                name_span: dummy,
                is_method,
                is_unsafe: false,
                is_extern: false,
                has_requires: false,
                self_adt: Some(adt),
                has_arrow: true,
                sig_resolved: true,
                generic_params: Vec::new(),
                owner_generic_params: owner_params,
                impl_self_ty: Some(adt_ty(
                    &mut checker.interner,
                    adt,
                    vec![t; checker.adts[adt.0 as usize].generic_params],
                )),
                trait_id: None,
                bounds: Vec::new(),
                level: 0,
                pure: false,
                intrinsic: true,
            });
            checker.inherent_methods.entry(adt).or_default().push(id);
            id
        };
        let param = |name: &str, ty: TyId, kind: ParamKind| ParamDef {
            name: name.to_string(),
            ty,
            kind,
            span: dummy,
            ownership: None,
        };
        let unowned = vec!["T".to_string()];
        if let (
            Some(mutex_id),
            Some(guard_id),
            Some(rwlock_id),
            Some(rw_read_id),
            Some(rw_write_id),
            Some(ordering_id),
            Some(atomic_int_id),
            Some(atomic_bool_id),
            Some(sender_id),
            Some(receiver_id),
        ) = (
            mutex_id,
            guard_id,
            rwlock_id,
            rw_read_id,
            rw_write_id,
            ordering_id,
            atomic_int_id,
            atomic_bool_id,
            sender_id,
            receiver_id,
        ) {
            let ordering_ty = self.interner.intern(Ty::Adt(ordering_id, Vec::new()));
            let mutex_ty = adt_ty(&mut self.interner, mutex_id, vec![t]);
            let guard_ty = adt_ty(&mut self.interner, guard_id, vec![t]);
            let rwlock_ty = adt_ty(&mut self.interner, rwlock_id, vec![t]);
            let rw_read_ty = adt_ty(&mut self.interner, rw_read_id, vec![t]);
            let rw_write_ty = adt_ty(&mut self.interner, rw_write_id, vec![t]);
            let sender_ty = adt_ty(&mut self.interner, sender_id, vec![t]);
            let receiver_ty = adt_ty(&mut self.interner, receiver_id, vec![t]);
            let atomic_int_ty = adt_ty(&mut self.interner, atomic_int_id, Vec::new());
            let atomic_bool_ty = adt_ty(&mut self.interner, atomic_bool_id, Vec::new());
            let ref_mutex = ref_of(&mut self.interner, mutex_ty, false);
            let ref_guard = ref_of(&mut self.interner, guard_ty, false);
            let ref_mut_guard = ref_of(&mut self.interner, guard_ty, true);
            let ref_rwlock = ref_of(&mut self.interner, rwlock_ty, false);
            let ref_atomic_int = ref_of(&mut self.interner, atomic_int_ty, false);
            let ref_mut_atomic_int = ref_of(&mut self.interner, atomic_int_ty, true);
            let ref_atomic_bool = ref_of(&mut self.interner, atomic_bool_ty, false);
            let ref_mut_atomic_bool = ref_of(&mut self.interner, atomic_bool_ty, true);
            let ref_sender = ref_of(&mut self.interner, sender_ty, false);
            let ref_receiver = ref_of(&mut self.interner, receiver_ty, false);
            method(
                self,
                mutex_id,
                "new",
                vec![param("value", t, ParamKind::Normal)],
                mutex_ty,
                false,
                unowned.clone(),
            );
            method(
                self,
                mutex_id,
                "lock",
                vec![param("self", ref_mutex, ParamKind::SelfRef)],
                guard_ty,
                true,
                unowned.clone(),
            );
            method(
                self,
                guard_id,
                "get",
                vec![param("self", ref_guard, ParamKind::SelfRef)],
                ref_t,
                true,
                unowned.clone(),
            );
            method(
                self,
                guard_id,
                "get_mut",
                vec![param("self", ref_mut_guard, ParamKind::SelfMutRef)],
                ref_mut_t,
                true,
                unowned.clone(),
            );
            method(
                self,
                guard_id,
                "unlock",
                vec![param("self", guard_ty, ParamKind::SelfValue)],
                unit,
                true,
                unowned.clone(),
            );
            method(
                self,
                guard_id,
                "release",
                vec![param("self", ref_mut_guard, ParamKind::SelfMutRef)],
                unit,
                true,
                unowned.clone(),
            );
            method(
                self,
                rwlock_id,
                "new",
                vec![param("value", t, ParamKind::Normal)],
                rwlock_ty,
                false,
                unowned.clone(),
            );
            method(
                self,
                rwlock_id,
                "read",
                vec![param("self", ref_rwlock, ParamKind::SelfRef)],
                rw_read_ty,
                true,
                unowned.clone(),
            );
            method(
                self,
                rwlock_id,
                "write",
                vec![param("self", ref_rwlock, ParamKind::SelfRef)],
                rw_write_ty,
                true,
                unowned.clone(),
            );
            for (guard_id, guard, is_write) in [
                (rw_read_id, rw_read_ty, false),
                (rw_write_id, rw_write_ty, true),
            ] {
                let ref_guard_loop = ref_of(&mut self.interner, guard, false);
                let ref_mut_guard_loop = ref_of(&mut self.interner, guard, true);
                method(
                    self,
                    guard_id,
                    "get",
                    vec![param("self", ref_guard_loop, ParamKind::SelfRef)],
                    ref_t,
                    true,
                    unowned.clone(),
                );
                if is_write {
                    method(
                        self,
                        guard_id,
                        "get_mut",
                        vec![param("self", ref_mut_guard_loop, ParamKind::SelfMutRef)],
                        ref_mut_t,
                        true,
                        unowned.clone(),
                    );
                }
                method(
                    self,
                    guard_id,
                    "unlock",
                    vec![param("self", guard, ParamKind::SelfValue)],
                    unit,
                    true,
                    unowned.clone(),
                );
                method(
                    self,
                    guard_id,
                    "release",
                    vec![param("self", ref_mut_guard_loop, ParamKind::SelfMutRef)],
                    unit,
                    true,
                    unowned.clone(),
                );
            }
            // Atomics (no type parameters on the ADTs).
            let none: Vec<String> = Vec::new();
            method(
                self,
                atomic_int_id,
                "new",
                vec![param("value", int_ty, ParamKind::Normal)],
                atomic_int_ty,
                false,
                none.clone(),
            );
            method(
                self,
                atomic_int_id,
                "load",
                vec![
                    param("self", ref_atomic_int, ParamKind::SelfRef),
                    param("ordering", ordering_ty, ParamKind::Normal),
                ],
                int_ty,
                true,
                none.clone(),
            );
            method(
                self,
                atomic_int_id,
                "store",
                vec![
                    param("self", ref_mut_atomic_int, ParamKind::SelfMutRef),
                    param("value", int_ty, ParamKind::Normal),
                    param("ordering", ordering_ty, ParamKind::Normal),
                ],
                unit,
                true,
                none.clone(),
            );
            method(
                self,
                atomic_int_id,
                "fetch_add",
                vec![
                    param("self", ref_mut_atomic_int, ParamKind::SelfMutRef),
                    param("value", int_ty, ParamKind::Normal),
                    param("ordering", ordering_ty, ParamKind::Normal),
                ],
                int_ty,
                true,
                none.clone(),
            );
            let int_bool_pair = self.interner.intern(Ty::Tuple(vec![int_ty, bool_ty]));
            method(
                self,
                atomic_int_id,
                "compare_exchange",
                vec![
                    param("self", ref_mut_atomic_int, ParamKind::SelfMutRef),
                    param("expected", int_ty, ParamKind::Normal),
                    param("new", int_ty, ParamKind::Normal),
                    param("ordering", ordering_ty, ParamKind::Normal),
                ],
                int_bool_pair,
                true,
                none.clone(),
            );
            method(
                self,
                atomic_bool_id,
                "new",
                vec![param("value", bool_ty, ParamKind::Normal)],
                atomic_bool_ty,
                false,
                none.clone(),
            );
            method(
                self,
                atomic_bool_id,
                "load",
                vec![
                    param("self", ref_atomic_bool, ParamKind::SelfRef),
                    param("ordering", ordering_ty, ParamKind::Normal),
                ],
                bool_ty,
                true,
                none.clone(),
            );
            method(
                self,
                atomic_bool_id,
                "store",
                vec![
                    param("self", ref_mut_atomic_bool, ParamKind::SelfMutRef),
                    param("value", bool_ty, ParamKind::Normal),
                    param("ordering", ordering_ty, ParamKind::Normal),
                ],
                unit,
                true,
                none.clone(),
            );
            let bool_bool_pair = self.interner.intern(Ty::Tuple(vec![bool_ty, bool_ty]));
            method(
                self,
                atomic_bool_id,
                "compare_exchange",
                vec![
                    param("self", ref_mut_atomic_bool, ParamKind::SelfMutRef),
                    param("expected", bool_ty, ParamKind::Normal),
                    param("new", bool_ty, ParamKind::Normal),
                    param("ordering", ordering_ty, ParamKind::Normal),
                ],
                bool_bool_pair,
                true,
                none.clone(),
            );
            // Channels.
            let send_ret = match result_id {
                Some(result) => adt_ty(&mut self.interner, result, vec![unit, t]),
                None => t,
            };
            let recv_ret = match option_id {
                Some(option) => adt_ty(&mut self.interner, option, vec![t]),
                None => t,
            };
            let channel_pair = {
                let pair = vec![sender_ty, receiver_ty];
                self.interner.intern(Ty::Tuple(pair))
            };
            method(
                self,
                sender_id,
                "send",
                vec![
                    param("self", ref_sender, ParamKind::SelfRef),
                    param("value", t, ParamKind::Normal),
                ],
                send_ret,
                true,
                unowned.clone(),
            );
            method(
                self,
                sender_id,
                "close",
                vec![param("self", ref_sender, ParamKind::SelfRef)],
                unit,
                true,
                unowned.clone(),
            );
            method(
                self,
                sender_id,
                "channel",
                vec![param("capacity", int_ty, ParamKind::Normal)],
                channel_pair,
                false,
                unowned.clone(),
            );
            method(
                self,
                receiver_id,
                "recv",
                vec![param("self", ref_receiver, ParamKind::SelfRef)],
                recv_ret,
                true,
                unowned.clone(),
            );
            method(
                self,
                receiver_id,
                "close",
                vec![param("self", ref_receiver, ParamKind::SelfRef)],
                unit,
                true,
                unowned.clone(),
            );
            // The free `channel` fn in sync.zyl delegates to the
            // intrinsic above; mark it intrinsic so calls lower directly.
            if let Some(sync_module) = self
                .graph
                .find_by_path(&["std".to_string(), "sync".to_string()])
            {
                for func in &mut self.fns {
                    if func.module == sync_module && func.name == "channel" && !func.is_method {
                        func.intrinsic = true;
                    }
                }
            }
        }
        // Threads.
        if let (Some(handle_id), Some(nursery_id)) = (handle_id, nursery_id) {
            let thread_module = self
                .graph
                .find_by_path(&["std".to_string(), "thread".to_string()])
                .expect("std::thread module");
            let handle_ty = adt_ty(&mut self.interner, handle_id, vec![t]);
            let nursery_ty = adt_ty(&mut self.interner, nursery_id, vec![t]);
            let ref_nursery = ref_of(&mut self.interner, nursery_ty, false);
            let ref_mut_nursery = ref_of(&mut self.interner, nursery_ty, true);
            let fn_ret_t = self.interner.intern(Ty::Fn(Vec::new(), t));
            method(
                self,
                handle_id,
                "join",
                vec![param("self", handle_ty, ParamKind::SelfValue)],
                t,
                true,
                vec!["R".to_string()],
            );
            method(
                self,
                nursery_id,
                "new",
                Vec::new(),
                nursery_ty,
                false,
                vec!["R".to_string()],
            );
            method(
                self,
                nursery_id,
                "spawn",
                vec![
                    param("self", ref_mut_nursery, ParamKind::SelfMutRef),
                    param("f", fn_ret_t, ParamKind::Normal),
                ],
                unit,
                true,
                vec!["R".to_string()],
            );
            // `spawn_async(call)`: nursery-owned async task; the
            // argument must be a direct call to an `async fn` (checked
            // at the call site in `infer_method_call`). Results are
            // collected by `join_all`, like `spawn`.
            method(
                self,
                nursery_id,
                "spawn_async",
                vec![
                    param("self", ref_mut_nursery, ParamKind::SelfMutRef),
                    param("f", handle_ty, ParamKind::Normal),
                ],
                unit,
                true,
                vec!["R".to_string()],
            );
            let vec_ret = match vec_id {
                Some(vec) => adt_ty(&mut self.interner, vec, vec![t]),
                None => t,
            };
            method(
                self,
                nursery_id,
                "join_all",
                vec![param("self", ref_mut_nursery, ParamKind::SelfMutRef)],
                vec_ret,
                true,
                vec!["R".to_string()],
            );
            method(
                self,
                nursery_id,
                "cancel",
                vec![param("self", ref_mut_nursery, ParamKind::SelfMutRef)],
                unit,
                true,
                vec!["R".to_string()],
            );
            method(
                self,
                nursery_id,
                "is_cancelled",
                vec![param("self", ref_nursery, ParamKind::SelfRef)],
                bool_ty,
                true,
                vec!["R".to_string()],
            );
            // Free `std::thread::spawn(f) -> JoinHandle<R>` (synthetic).
            let spawn_id = self.fns.len();
            self.fns.push(FnDef {
                name: "spawn".to_string(),
                module: thread_module,
                node: NodeId(0),
                sig: FnSig {
                    params: vec![param("f", fn_ret_t, ParamKind::Normal)],
                    ret: handle_ty,
                },
                name_span: dummy,
                is_method: false,
                is_unsafe: false,
                is_extern: false,
                has_requires: false,
                self_adt: None,
                has_arrow: true,
                sig_resolved: true,
                generic_params: vec!["R".to_string()],
                owner_generic_params: Vec::new(),
                impl_self_ty: None,
                trait_id: None,
                bounds: Vec::new(),
                level: 0,
                pure: false,
                intrinsic: true,
            });
            self.register_item(
                thread_module,
                "spawn".to_string(),
                ItemDef::Fn(spawn_id),
                dummy,
                true,
            );
            // Free `std::thread::sleep_ms(ms: int) -> ()` (synthetic):
            // blocks the current thread. Stage-1 async tasks are
            // thread-backed, so this is the honest sleep; the poll
            // executor (async stage 2) will suspend instead.
            let sleep_id = self.fns.len();
            self.fns.push(FnDef {
                name: "sleep_ms".to_string(),
                module: thread_module,
                node: NodeId(0),
                sig: FnSig {
                    params: vec![param("ms", int_ty, ParamKind::Normal)],
                    ret: unit,
                },
                name_span: dummy,
                is_method: false,
                is_unsafe: false,
                is_extern: false,
                has_requires: false,
                self_adt: None,
                has_arrow: true,
                sig_resolved: true,
                generic_params: Vec::new(),
                owner_generic_params: Vec::new(),
                impl_self_ty: None,
                trait_id: None,
                bounds: Vec::new(),
                level: 0,
                pure: false,
                intrinsic: true,
            });
            self.register_item(
                thread_module,
                "sleep_ms".to_string(),
                ItemDef::Fn(sleep_id),
                dummy,
                true,
            );
        }
        // Rc<T> (single-threaded; !Send enforced in MIR lowering).
        if let Some(rc_id) = rc_id {
            let rc_ty = adt_ty(&mut self.interner, rc_id, vec![t]);
            let ref_rc = ref_of(&mut self.interner, rc_ty, false);
            let ref_mut_rc = ref_of(&mut self.interner, rc_ty, true);
            method(
                self,
                rc_id,
                "new",
                vec![param("value", t, ParamKind::Normal)],
                rc_ty,
                false,
                unowned.clone(),
            );
            method(
                self,
                rc_id,
                "clone",
                vec![param("self", ref_rc, ParamKind::SelfRef)],
                rc_ty,
                true,
                unowned.clone(),
            );
            method(
                self,
                rc_id,
                "get",
                vec![param("self", ref_rc, ParamKind::SelfRef)],
                ref_t,
                true,
                unowned.clone(),
            );
            method(
                self,
                rc_id,
                "release",
                vec![param("self", rc_ty, ParamKind::SelfValue)],
                unit,
                true,
                unowned.clone(),
            );
            method(
                self,
                rc_id,
                "release_ref",
                vec![param("self", ref_mut_rc, ParamKind::SelfMutRef)],
                unit,
                true,
                unowned.clone(),
            );
        }
    }
    /// synthetic (source-less, pre-resolved) method signatures.
    fn register_prelude_traits(&mut self) {
        let dummy_span = Span::empty(FileId(0), 0);
        let param0 = self.interner.intern(Ty::Param(0));
        let param1 = self.interner.intern(Ty::Param(1));
        let bool_ty = self.interner.intern(Ty::Bool);
        let unit_ty = self.unit_ty();
        let int_ty = self.interner.intern(Ty::Int);
        let ref_self = self.interner.intern(Ty::Ref {
            mutable: false,
            inner: param0,
        });
        let ref_mut_self = self.interner.intern(Ty::Ref {
            mutable: true,
            inner: param0,
        });
        let ref_elem = self.interner.intern(Ty::Ref {
            mutable: false,
            inner: param1,
        });
        let ref_mut_elem = self.interner.intern(Ty::Ref {
            mutable: true,
            inner: param1,
        });
        // (trait name, own generic params, [(method, receiver kind, param tys, ret)])
        type MethodSpec = (&'static str, ParamKind, Vec<TyId>, TyId);
        let specs: Vec<(&str, Vec<String>, Vec<MethodSpec>)> = vec![
            (
                "Add",
                Vec::new(),
                vec![("add", ParamKind::SelfValue, vec![param0], param0)],
            ),
            (
                "Sub",
                Vec::new(),
                vec![("sub", ParamKind::SelfValue, vec![param0], param0)],
            ),
            (
                "Mul",
                Vec::new(),
                vec![("mul", ParamKind::SelfValue, vec![param0], param0)],
            ),
            (
                "Div",
                Vec::new(),
                vec![("div", ParamKind::SelfValue, vec![param0], param0)],
            ),
            (
                "Rem",
                Vec::new(),
                vec![("rem", ParamKind::SelfValue, vec![param0], param0)],
            ),
            (
                "Neg",
                Vec::new(),
                vec![("neg", ParamKind::SelfValue, vec![], param0)],
            ),
            (
                "Eq",
                Vec::new(),
                vec![("eq", ParamKind::SelfRef, vec![ref_self], bool_ty)],
            ),
            (
                "Ord",
                Vec::new(),
                vec![("cmp", ParamKind::SelfRef, vec![ref_self], int_ty)],
            ),
            (
                "Index",
                vec!["Elem".to_string()],
                vec![("index", ParamKind::SelfRef, vec![int_ty], ref_elem)],
            ),
            (
                "IndexMut",
                vec!["Elem".to_string()],
                vec![(
                    "index_mut",
                    ParamKind::SelfMutRef,
                    vec![int_ty],
                    ref_mut_elem,
                )],
            ),
            (
                "Error",
                Vec::new(),
                vec![(
                    "message",
                    ParamKind::SelfValue,
                    vec![],
                    self.interner.prim(Ty::String),
                )],
            ),
            (
                "Drop",
                Vec::new(),
                vec![("drop", ParamKind::SelfMutRef, vec![], unit_ty)],
            ),
        ];
        let mut ids: HashMap<&str, TraitId> = HashMap::new();
        for (name, generic_params, methods) in &specs {
            let trait_id = TraitId(self.traits.len() as u32);
            ids.insert(name, trait_id);
            let mut owner = vec!["Self".to_string()];
            owner.extend(generic_params.iter().cloned());
            let mut method_ids: Vec<usize> = Vec::new();
            for (method_name, receiver_kind, param_tys, ret) in methods {
                let mut params: Vec<ParamDef> = vec![ParamDef {
                    name: "self".to_string(),
                    ty: match receiver_kind {
                        ParamKind::SelfValue => param0,
                        ParamKind::SelfRef => ref_self,
                        ParamKind::SelfMutRef => ref_mut_self,
                        ParamKind::Normal => param0,
                    },
                    kind: *receiver_kind,
                    span: dummy_span,
                    ownership: None,
                }];
                for (index, ty) in param_tys.iter().enumerate() {
                    params.push(ParamDef {
                        name: format!("arg{index}"),
                        ty: *ty,
                        kind: ParamKind::Normal,
                        span: dummy_span,
                        ownership: None,
                    });
                }
                let fn_id = self.fns.len();
                self.fns.push(FnDef {
                    name: method_name.to_string(),
                    module: self.graph.root,
                    node: NodeId(0),
                    sig: FnSig { params, ret: *ret },
                    name_span: dummy_span,
                    is_method: true,
                    is_unsafe: false,
                    is_extern: false,
                    has_requires: false,
                    self_adt: None,
                    has_arrow: true,
                    sig_resolved: true,
                    generic_params: Vec::new(),
                    owner_generic_params: owner.clone(),
                    impl_self_ty: Some(param0),
                    trait_id: Some(trait_id),
                    bounds: Vec::new(),
                    level: 0,
                    pure: false,
                    intrinsic: false,
                });
                method_ids.push(fn_id);
            }
            self.traits.push(TraitDef {
                name: name.to_string(),
                module: self.graph.root,
                node: NodeId(0),
                name_span: dummy_span,
                prelude: true,
                generic_params: generic_params.clone(),
                supertraits: Vec::new(),
                methods: method_ids,
                assoc_types: Vec::new(),
                bounds: Vec::new(),
            });
            self.prelude_traits.insert(name.to_string(), trait_id);
        }
        if let (Some(eq), Some(ord)) = (ids.get("Eq").copied(), ids.get("Ord").copied()) {
            self.traits[ord.0 as usize].supertraits = vec![eq];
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
            Ty::Dyn(trait_id, args) => {
                let name = self.trait_name(*trait_id).to_string();
                if args.is_empty() {
                    format!("dyn {name}")
                } else {
                    let parts: Vec<String> = args
                        .iter()
                        .map(|arg| self.ty_name_depth(*arg, depth + 1))
                        .collect();
                    format!("dyn {name}<{}>", parts.join(", "))
                }
            }
            Ty::Projection { base, assoc, .. } => {
                format!("{}::{assoc}", self.ty_name_depth(*base, depth + 1))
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

    /// Whether `actual` unsizes to `expected`: `&[T; N]` → `&[T]`
    /// (same mutability and element type), or `&string` → `&str`.
    pub fn is_unsizing_of(&self, actual: TyId, expected: TyId) -> bool {
        match (
            self.interner.get(actual).clone(),
            self.interner.get(expected).clone(),
        ) {
            (
                Ty::String,
                Ty::Ref {
                    mutable: false,
                    inner: ei,
                },
            ) => matches!(self.interner.get(ei), Ty::Str),
            (
                Ty::Ref {
                    mutable: am,
                    inner: ai,
                },
                Ty::Ref {
                    mutable: em,
                    inner: ei,
                },
            ) if am == em => {
                (matches!(self.interner.get(ai), Ty::String)
                    && matches!(self.interner.get(ei), Ty::Str))
                    || match (self.interner.get(ai), self.interner.get(ei)) {
                        (Ty::Array(elem, _), Ty::Slice(expected_elem)) => {
                            self.types_equal(*elem, *expected_elem)
                        }
                        _ => false,
                    }
            }
            _ => false,
        }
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

    /// Extract and resolve the bounds declared on `item` (`<T: Ord>` inline
    /// bounds and `where T: Ord` predicates). `scope` names the item's
    /// type parameters in index order; the caller must have it installed
    /// as `type_param_scope` so bound trait arguments resolve correctly.
    /// A bound naming a non-trait is `E3014`.
    pub fn extract_bounds(
        &mut self,
        module: ModuleId,
        item: NodeId,
        scope: &[String],
    ) -> Vec<GenericBound> {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let mut pairs: Vec<(String, NodeId)> = Vec::new();
        for list in syntax::child_nodes_of_kind(tree, item, NodeKind::GenericParams) {
            for param in syntax::child_nodes_of_kind(tree, list, NodeKind::GenericParam) {
                let mut name: Option<String> = None;
                for element in syntax::sig_children(tree, param) {
                    if let Element::Token(t) = element
                        && tree.token(t).kind == TokenKind::Ident
                    {
                        name = Some(tree.token(t).text(source).to_string());
                        break;
                    }
                }
                let Some(name) = name else { continue };
                for bound in syntax::child_nodes_of_kind(tree, param, NodeKind::Bound) {
                    pairs.push((name.clone(), bound));
                }
            }
        }
        for clause in syntax::child_nodes_of_kind(tree, item, NodeKind::WhereClause) {
            for predicate in syntax::child_nodes_of_kind(tree, clause, NodeKind::WherePredicate) {
                let children = syntax::child_nodes(tree, predicate);
                let Some(lhs) = children.first().copied() else {
                    continue;
                };
                if tree.kind(lhs) != NodeKind::PathType {
                    continue;
                }
                let segments = syntax::path_segments(tree, source, lhs);
                if segments.len() != 1 {
                    continue;
                }
                for bound in syntax::child_nodes_of_kind(tree, predicate, NodeKind::Bound) {
                    pairs.push((segments[0].0.clone(), bound));
                }
            }
        }
        let mut bounds = Vec::new();
        for (param_name, bound_node) in pairs {
            let Some(param) = scope.iter().position(|name| name == &param_name) else {
                continue;
            };
            let Some(path_node) = syntax::child_nodes(tree, bound_node).first().copied() else {
                continue;
            };
            let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, path_node)
                .into_iter()
                .map(|(text, span, _)| (text, span))
                .collect();
            let trait_id = match self.resolve_path(module, &segments, false) {
                Some(crate::resolve::Resolved::Trait(id)) => id,
                _ => {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E3014",
                            format!(
                                "expected a trait in the bound on `{param_name}`, found `{}`",
                                segments.first().map(|s| s.0.as_str()).unwrap_or("?")
                            ),
                            tree.span(path_node),
                        )
                        .with_primary_label("not a trait"),
                    );
                    continue;
                }
            };
            let mut trait_args = Vec::new();
            if let Some(args_node) =
                syntax::first_child_of_kind(tree, path_node, NodeKind::GenericArgs)
            {
                for child in syntax::child_nodes(tree, args_node) {
                    trait_args.push(self.resolve_ty(module, child, false));
                }
            }
            bounds.push(GenericBound {
                param: param as u32,
                trait_id,
                trait_args,
                span: tree.span(path_node),
            });
        }
        bounds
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
            if syntax::has_direct_kw(
                self.tree_of(pending_impl.module),
                pending_impl.node,
                zyl_lexer::Keyword::For,
            ) {
                self.resolve_trait_impl(pending_impl);
                self.pending_impls.push(pending_impl.clone());
                continue;
            }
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
            // Bounds on the impl's parameters (`impl<T: Ord> Box<T>`) apply
            // to every method: copy them onto the methods (indices already
            // match the methods' owner scope).
            {
                let impl_params = self.generic_param_names(pending_impl.module, pending_impl.node);
                let saved_scope =
                    std::mem::replace(&mut self.type_param_scope, impl_params.clone());
                let impl_bounds =
                    self.extract_bounds(pending_impl.module, pending_impl.node, &impl_params);
                self.type_param_scope = saved_scope;
                if !impl_bounds.is_empty() {
                    for fn_id in &pending_impl.methods {
                        self.fns[*fn_id].bounds.extend(impl_bounds.iter().cloned());
                    }
                }
            }
            // Associated types only exist inside `impl Trait for Type`.
            for assoc_node in &pending_impl.assoc {
                let tree = self.tree_of(pending_impl.module);
                let source = self.source_of(pending_impl.module);
                if let Some((assoc_name, assoc_span)) = syntax::item_name(tree, source, *assoc_node)
                {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E3016",
                            format!(
                                "associated type `{assoc_name}` in an inherent impl has no trait"
                            ),
                            assoc_span,
                        )
                        .with_primary_label("associated type without a trait"),
                    );
                }
            }
            // Methods on non-ADT self types keep the resolved type in the
            // signature pass via `self_type_of_impl` again; no registration
            // is needed for checking their bodies.
            self.pending_impls.push(pending_impl.clone());
        }
        self.current_module = self.graph.root;
    }

    /// Resolve `impl Trait for Type`: record the impl, bind its methods'
    /// self type, and reject overlapping impls.
    fn resolve_trait_impl(&mut self, pending: &PendingImpl) {
        let module = pending.module;
        let tree = self.tree_of(module);
        let types = self.type_children(module, pending.node);
        let (Some(trait_node), Some(self_node)) = (types.first().copied(), types.get(1).copied())
        else {
            return;
        };
        let impl_params = self.generic_param_names(module, pending.node);
        let saved = std::mem::replace(&mut self.type_param_scope, impl_params.clone());
        let source = self.source_of(module);
        let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, trait_node)
            .into_iter()
            .map(|(text, span, _)| (text, span))
            .collect();
        let resolved = self.resolve_path(module, &segments, false);
        let trait_id = match resolved {
            Some(crate::resolve::Resolved::Trait(id)) => Some(id),
            _ => {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E3007",
                        "expected a trait after `impl`".to_string(),
                        tree.span(trait_node),
                    )
                    .with_primary_label("not a trait"),
                );
                None
            }
        };
        let mut trait_args = Vec::new();
        if let Some(args_node) =
            syntax::first_child_of_kind(tree, trait_node, NodeKind::GenericArgs)
        {
            for child in syntax::child_nodes(tree, args_node) {
                trait_args.push(self.resolve_ty(module, child, false));
            }
        }
        let self_ty = self.resolve_ty(module, self_node, false);
        // Associated-type definitions resolve in the impl's parameter scope.
        let mut assoc_types: HashMap<String, TyId> = HashMap::new();
        for assoc_node in &pending.assoc {
            let Some((assoc_name, assoc_span)) = syntax::item_name(tree, source, *assoc_node)
            else {
                continue;
            };
            let target = self
                .type_children(module, *assoc_node)
                .last()
                .map(|type_node| self.resolve_ty(module, *type_node, false))
                .unwrap_or_else(|| self.error_ty());
            if assoc_types.insert(assoc_name.clone(), target).is_some() {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E3017",
                        format!("associated type `{assoc_name}` is defined twice"),
                        assoc_span,
                    )
                    .with_primary_label("duplicate definition"),
                );
            }
        }
        let impl_bounds = self.extract_bounds(module, pending.node, &impl_params);
        self.type_param_scope = saved;
        if matches!(self.interner.get(self_ty), Ty::Param(_)) {
            self.diagnostics.push(
                Diagnostic::error(
                    "E3008",
                    "a blanket impl (`impl<T> Trait for T`) is not supported".to_string(),
                    tree.span(self_node),
                )
                .with_primary_label("parameter used as the self type"),
            );
        }
        let Some(trait_id) = trait_id else {
            for fn_id in &pending.methods {
                self.fns[*fn_id].impl_self_ty = Some(self_ty);
            }
            return;
        };
        // Orphan rule (`E3001`): the trait or the self type must be local
        // to this crate. A user trait may be implemented for a prelude type
        // (that is how `Display` for `Result<T, MyError>` works); a prelude
        // trait may only be implemented for a user type.
        {
            let trait_local = !self.traits[trait_id.0 as usize].prelude;
            let type_local = match self.interner.get(self_ty).clone() {
                Ty::Adt(id, _) => {
                    let def = &self.adts[id.0 as usize];
                    !def.prelude && def.module.is_some()
                }
                _ => false,
            };
            if !trait_local && !type_local {
                let trait_name = self.trait_name(trait_id).to_string();
                let ty_name = self.ty_name(self_ty);
                self.diagnostics.push(
                    Diagnostic::error(
                        "E3001",
                        format!(
                            "cannot implement foreign trait `{trait_name}` for foreign type `{ty_name}`"
                        ),
                        tree.span(pending.node),
                    )
                    .with_primary_label("orphan implementation")
                    .with_help(
                        "implement a trait you define, or implement it for a type you define",
                    ),
                );
            }
        }
        if let Some(existing) = self
            .trait_impls
            .iter()
            .find(|imp| imp.trait_id == trait_id && self.impls_overlap(imp.self_ty, self_ty))
        {
            let trait_name = self.trait_name(trait_id).to_string();
            let ty_name = self.ty_name(self_ty);
            let first_span = existing.name_span;
            self.diagnostics.push(
                Diagnostic::error(
                    "E3002",
                    format!("conflicting implementations of `{trait_name}` for `{ty_name}`"),
                    tree.span(pending.node),
                )
                .with_primary_label("second implementation")
                .with_secondary(first_span, "first implementation here"),
            );
        }
        let mut method_map = HashMap::new();
        for fn_id in &pending.methods {
            let (name, method_span) = {
                let def = &self.fns[*fn_id];
                (def.name.clone(), def.name_span)
            };
            if method_map.insert(name.clone(), *fn_id).is_some() {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E1005",
                        format!("`{name}` is implemented twice"),
                        method_span,
                    )
                    .with_primary_label("duplicate definition"),
                );
            }
            self.fns[*fn_id].impl_self_ty = Some(self_ty);
            self.fns[*fn_id].trait_id = Some(trait_id);
            if let Ty::Adt(adt, _) = self.interner.get(self_ty).clone() {
                self.fns[*fn_id].self_adt = Some(adt);
            }
        }
        self.trait_impls.push(TraitImpl {
            trait_id,
            trait_args,
            self_ty,
            generic_params: impl_params,
            module,
            name_span: tree.span(pending.node),
            methods: method_map,
            assoc_types,
            bounds: impl_bounds,
        });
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

        // Aliases (refinement wrapping happens inside).
        for index in 0..self.aliases.len() {
            let _ = self.alias_target_resolved(index);
        }

        // Supertraits (`trait Ord: Eq`).
        self.resolve_trait_supertraits();
        self.resolve_assoc_defaults();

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
        self.check_trait_impls();
    }

    /// Resolve each trait's supertrait list.
    fn resolve_trait_supertraits(&mut self) {
        for index in 0..self.traits.len() {
            let (module, node, generic_params) = {
                let def = &self.traits[index];
                (def.module, def.node, def.generic_params.clone())
            };
            self.current_module = module;
            let saved = std::mem::replace(&mut self.type_param_scope, generic_params);
            let tree = self.tree_of(module);
            let source = self.source_of(module);
            // Supertraits are the `Bound` nodes directly under the trait
            // declaration (`trait Ord: Eq`), each wrapping one path type.
            let mut supertraits = Vec::new();
            for child in syntax::child_nodes(tree, node) {
                if tree.kind(child) != NodeKind::Bound {
                    continue;
                }
                let Some(child) = syntax::child_nodes(tree, child).first().copied() else {
                    continue;
                };
                if tree.kind(child) != NodeKind::PathType {
                    continue;
                }
                let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, child)
                    .into_iter()
                    .map(|(text, span, _)| (text, span))
                    .collect();
                match self.resolve_path(module, &segments, false) {
                    Some(crate::resolve::Resolved::Trait(id)) => supertraits.push(id),
                    _ => {
                        self.diagnostics.push(
                            Diagnostic::error(
                                "E3009",
                                format!(
                                    "unknown supertrait `{}`",
                                    segments
                                        .first()
                                        .map(|segment| segment.0.as_str())
                                        .unwrap_or("?")
                                ),
                                tree.span(child),
                            )
                            .with_primary_label("not a trait"),
                        );
                    }
                }
            }
            self.type_param_scope = saved;
            self.traits[index].supertraits = supertraits;
        }
        // Bounds on the traits' own parameters, in trait scope (`Self`=0).
        for index in 0..self.traits.len() {
            let (module, node, generic_params) = {
                let def = &self.traits[index];
                (def.module, def.node, def.generic_params.clone())
            };
            self.current_module = module;
            let mut scope = vec!["Self".to_string()];
            scope.extend(generic_params.iter().cloned());
            let saved = std::mem::replace(&mut self.type_param_scope, scope.clone());
            let bounds = self.extract_bounds(module, node, &scope);
            self.type_param_scope = saved;
            self.traits[index].bounds = bounds;
        }
        self.current_module = self.graph.root;
    }

    /// Resolve associated-type defaults written in trait declarations.
    fn resolve_assoc_defaults(&mut self) {
        for index in 0..self.traits.len() {
            let (module, node, generic_params) = {
                let def = &self.traits[index];
                (def.module, def.node, def.generic_params.clone())
            };
            let defaults: Vec<String> = self.traits[index]
                .assoc_types
                .iter()
                .filter(|assoc| assoc.has_default)
                .map(|assoc| assoc.name.clone())
                .collect();
            if defaults.is_empty() {
                continue;
            }
            self.current_module = module;
            let mut scope = vec!["Self".to_string()];
            scope.extend(generic_params.iter().cloned());
            let saved = std::mem::replace(&mut self.type_param_scope, scope);
            let tree = self.tree_of(module);
            let source = self.source_of(module);
            for member in crate::resolve::members_after_lbrace(self, module, node) {
                let member = match tree.kind(member) {
                    NodeKind::TraitItem => {
                        match syntax::child_nodes(tree, member).first().copied() {
                            Some(child) => child,
                            None => continue,
                        }
                    }
                    _ => member,
                };
                if tree.kind(member) != NodeKind::TypeAlias {
                    continue;
                }
                let Some((assoc_name, _)) = syntax::item_name(tree, source, member) else {
                    continue;
                };
                if !defaults.contains(&assoc_name) {
                    continue;
                }
                let target = self
                    .type_children(module, member)
                    .last()
                    .map(|type_node| self.resolve_ty(module, *type_node, false));
                if let Some(position) = self.traits[index]
                    .assoc_types
                    .iter()
                    .position(|assoc| assoc.name == assoc_name)
                {
                    self.traits[index].assoc_types[position].default_ty = target;
                }
            }
            self.type_param_scope = saved;
        }
        self.current_module = self.graph.root;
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
            // `Self` and the enclosing impl's parameters come first.
            let offset = def.owner_generic_params.len();
            let mut used = vec![false; offset + def.generic_params.len()];
            for param in &def.sig.params {
                self.mark_params(param.ty, &mut used);
            }
            self.mark_params(def.sig.ret, &mut used);
            for (position, name) in def.generic_params.iter().enumerate() {
                let slot = offset + position;
                if slot < used.len() && !used[slot] {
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

    /// Compare every `impl Trait for Type` against its trait: required
    /// methods and associated types are present, no method or associated
    /// type is foreign, signatures agree, and supertraits are implemented.
    fn check_trait_impls(&mut self) {
        let impls = self.trait_impls.clone();
        for imp in &impls {
            let trait_def = self.traits[imp.trait_id.0 as usize].clone();
            let trait_name = trait_def.name.clone();
            // Extra methods.
            for (name, fn_id) in &imp.methods {
                if trait_def
                    .methods
                    .iter()
                    .any(|trait_fn| self.fns[*trait_fn].name == *name)
                {
                    continue;
                }
                let span = self.fns[*fn_id].name_span;
                self.diagnostics.push(
                    Diagnostic::error(
                        "E3004",
                        format!("`{name}` is not a method of trait `{trait_name}`"),
                        span,
                    )
                    .with_primary_label("method not declared by the trait"),
                );
            }
            // Extra associated types.
            for name in imp.assoc_types.keys() {
                if trait_def
                    .assoc_types
                    .iter()
                    .any(|assoc| &assoc.name == name)
                {
                    continue;
                }
                self.diagnostics.push(
                    Diagnostic::error(
                        "E3016",
                        format!("`{name}` is not an associated type of trait `{trait_name}`"),
                        imp.name_span,
                    )
                    .with_primary_label("associated type not declared by the trait"),
                );
            }
            // Missing required associated types (those without a default).
            for assoc in &trait_def.assoc_types {
                if assoc.has_default || imp.assoc_types.contains_key(&assoc.name) {
                    continue;
                }
                self.diagnostics.push(
                    Diagnostic::error(
                        "E3015",
                        format!(
                            "missing associated type `{}` of trait `{trait_name}`",
                            assoc.name
                        ),
                        imp.name_span,
                    )
                    .with_primary_label("required associated type not defined"),
                );
            }
            // Missing required methods.
            for trait_fn in &trait_def.methods {
                let name = self.fns[*trait_fn].name.clone();
                if imp.methods.contains_key(&name) || self.trait_method_has_default(*trait_fn) {
                    continue;
                }
                self.diagnostics.push(
                    Diagnostic::error(
                        "E3003",
                        format!("missing required method `{name}` of trait `{trait_name}`"),
                        imp.name_span,
                    )
                    .with_primary_label("required method not implemented"),
                );
            }
            // Signature agreement.
            for (name, impl_fn) in &imp.methods {
                let Some(trait_fn) = trait_def
                    .methods
                    .iter()
                    .copied()
                    .find(|trait_fn| self.fns[*trait_fn].name == *name)
                else {
                    continue;
                };
                if let Some(problem) = self.method_signature_problem(trait_fn, *impl_fn, imp) {
                    let span = self.fns[*impl_fn].name_span;
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E3005",
                            format!("`{name}` does not match the trait's signature: {problem}"),
                            span,
                        )
                        .with_primary_label("incompatible method"),
                    );
                }
            }
            // Supertraits must hold for the same self type.
            if !self.mentions_params(imp.self_ty) {
                for supertrait in &trait_def.supertraits {
                    let satisfied = self
                        .trait_impls
                        .iter()
                        .any(|other| other.trait_id == *supertrait && other.self_ty == imp.self_ty);
                    if !satisfied {
                        let super_name = self.trait_name(*supertrait).to_string();
                        let ty_name = self.ty_name(imp.self_ty);
                        self.diagnostics.push(
                            Diagnostic::error(
                                "E3008",
                                format!(
                                    "cannot implement `{trait_name}` for `{ty_name}` without implementing supertrait `{super_name}`"
                                ),
                                imp.name_span,
                            )
                            .with_primary_label("supertrait not implemented"),
                        );
                    }
                }
            }
        }
    }

    fn method_signature_problem(
        &mut self,
        trait_fn: usize,
        impl_fn: usize,
        imp: &TraitImpl,
    ) -> Option<String> {
        let trait_sig = self.fns[trait_fn].sig.clone();
        let impl_sig = self.fns[impl_fn].sig.clone();
        let mut subs: HashMap<u32, TyId> = HashMap::new();
        // `Self` is parameter 0 of a trait method; the trait's own
        // parameters follow.
        subs.insert(0, imp.self_ty);
        for (index, arg) in imp.trait_args.iter().enumerate() {
            subs.insert(index as u32 + 1, *arg);
        }
        if trait_sig.params.len() != impl_sig.params.len() {
            return Some(format!(
                "the trait declares {} parameter(s), the impl has {}",
                trait_sig.params.len(),
                impl_sig.params.len()
            ));
        }
        for (expected, actual) in trait_sig.params.iter().zip(impl_sig.params.iter()) {
            if expected.kind != actual.kind {
                return Some("one uses `self`, the other a normal parameter".to_string());
            }
            let expected_ty = self.substitute(expected.ty, &subs);
            if !self.strict_unify(expected_ty, actual.ty, &mut HashMap::new()) {
                return Some(format!(
                    "expected `{}`, found `{}`",
                    self.ty_name(expected_ty),
                    self.ty_name(actual.ty)
                ));
            }
        }
        let expected_ret = self.substitute(trait_sig.ret, &subs);
        if !self.strict_unify(expected_ret, impl_sig.ret, &mut HashMap::new()) {
            return Some(format!(
                "expected return type `{}`, found `{}`",
                self.ty_name(expected_ret),
                self.ty_name(impl_sig.ret)
            ));
        }
        None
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
            Ty::Adt(_, args) | Ty::Dyn(_, args) => {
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
        // `Result<(), E>` requires `E: Error` (prelude trait); integral
        // and `string` errors are builtin Error types.
        let err_ok = |checker: &mut Self, e_ty: TyId| -> bool {
            let ty = checker.interner.get(e_ty).clone();
            if ty.is_integral_no_char() || matches!(ty, Ty::String) {
                return true;
            }
            match checker.prelude_traits.get("Error").copied() {
                Some(error_id) => checker.bound_satisfied(error_id, &[], e_ty, 0),
                None => false,
            }
        };
        let (shape_ok, bound_ok) = match self.interner.get(ret).clone() {
            Ty::Adt(id, args)
                if self.adts[id.0 as usize].prelude
                    && self.adts[id.0 as usize].name == "Result"
                    && args.first() == Some(&self.unit_ty()) =>
            {
                (true, args.get(1).is_some_and(|e| err_ok(self, *e)))
            }
            _ => (false, false),
        };
        let ok = ret == self.unit_ty() || (shape_ok && bound_ok);
        if !ok {
            let found = self.ty_name(ret);
            let mut diagnostic = Diagnostic::error(
                "E2016",
                format!(
                    "`main` must return `()` or `Result<(), E>` where `E: Error`, found `{found}`"
                ),
                def.name_span,
            )
            .with_primary_label("invalid `main` signature");
            if shape_ok {
                diagnostic = diagnostic
                    .with_help("implement the prelude `Error` trait: `fn message(self) -> string`");
            }
            self.diagnostics.push(diagnostic);
        }
    }

    fn resolve_adt_fields(&mut self, adt: AdtId) {
        let (module, node) = {
            let def = &self.adts[adt.0 as usize];
            (def.module.expect("user adt"), def.node.expect("user adt"))
        };
        self.current_module = module;
        let param_names = self.generic_param_names(module, node);
        let scope_for_bounds = param_names.clone();
        let saved_params = std::mem::replace(&mut self.type_param_scope, param_names);
        let bounds = self.extract_bounds(module, node, &scope_for_bounds);
        self.adts[adt.0 as usize].bounds = bounds.clone();
        let saved_bounds = std::mem::replace(&mut self.current_bounds, bounds);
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
        self.current_bounds = saved_bounds;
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
        let scope_for_bounds = param_names.clone();
        let saved_params = std::mem::replace(&mut self.type_param_scope, param_names);
        let bounds = self.extract_bounds(module, node, &scope_for_bounds);
        let saved_bounds = std::mem::replace(&mut self.current_bounds, bounds.clone());
        let saved_trait = std::mem::replace(&mut self.current_trait, self.fns[index].trait_id);

        // Self type for methods (resolved once in resolve_impl_self_types,
        // with the impl's own type arguments, e.g. `Box<int>`).
        let self_ty = self.fns[index]
            .impl_self_ty
            .unwrap_or_else(|| self.error_ty());
        let saved_self_ty = self.current_self_ty.replace(self_ty);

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
        self.current_bounds = saved_bounds;
        self.current_trait = saved_trait;
        self.current_self_ty = saved_self_ty;
        self.fns[index].sig = FnSig { params, ret };
        // Extend: inherent-impl bounds were copied onto the method earlier.
        self.fns[index].bounds.extend(bounds);
        self.fns[index].sig_resolved = true;
        if self.fns[index].is_unsafe && !self.fns[index].has_requires {
            let name = self.fns[index].name.clone();
            let span = self.fns[index].name_span;
            self.diagnostics.push(
                Diagnostic::error(
                    "E5004",
                    format!("`unsafe fn {name}` must declare a `requires` contract"),
                    span,
                )
                .with_primary_label("no `requires` clause")
                .with_help("state what the caller must uphold: `requires <condition>`"),
            );
        }
        if self.fns[index].is_extern {
            self.check_extern_signature(index);
            // A Zyl body on an `extern` item would need C-ABI export rules
            // (and panic containment). Only declarations are supported now.
            if let Some(block) = syntax::first_child_of_kind(
                self.tree_of(self.fns[index].module),
                self.fns[index].node,
                NodeKind::Block,
            ) {
                let span = self.tree_of(self.fns[index].module).span(block);
                self.diagnostics.push(
                    Diagnostic::error(
                        "E5010",
                        "an `extern` declaration cannot have a body".to_string(),
                        span,
                    )
                    .with_primary_label("Zyl does not export functions through `extern` yet")
                    .with_help(
                        "declare the foreign function in `extern \"C\" { ... }` and call it",
                    ),
                );
            }
        }
    }

    /// `extern` declarations: every pointer parameter carries an ownership
    /// annotation (`borrowed`, `owned`, `out`), and every cross-boundary
    /// type is FFI-safe.
    fn check_extern_signature(&mut self, index: usize) {
        let params = self.fns[index].sig.params.clone();
        let ret = self.fns[index].sig.ret;
        for param in &params {
            let is_pointer = matches!(
                self.interner.get(param.ty),
                Ty::Ref { .. } | Ty::RawPtr { .. }
            );
            if is_pointer && param.ownership.is_none() {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E5007",
                        format!(
                            "pointer parameter `{}` needs an ownership annotation",
                            param.name
                        ),
                        param.span,
                    )
                    .with_primary_label("write `borrowed`, `owned` or `out` before the type")
                    .with_help("the boundary never transfers ownership implicitly"),
                );
            } else if !is_pointer && param.ownership.is_some() {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E5009",
                        format!(
                            "ownership annotation on `{}`, which is not a pointer",
                            param.name
                        ),
                        param.span,
                    )
                    .with_primary_label("annotations belong on pointer parameters")
                    .with_help("use `*const T` or `*mut T` for an FFI pointer"),
                );
            } else if !self.ffi_safe(param.ty) {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E5008",
                        format!("`{}` is not FFI-safe", self.ty_name(param.ty)),
                        param.span,
                    )
                    .with_primary_label("this type has no C representation")
                    .with_help("use a scalar, a `*const`/`*mut` pointer, or a declared struct"),
                );
            }
        }
        if !self.ffi_safe(ret) && !matches!(self.interner.get(ret), Ty::Unit) {
            let span = self.fns[index].name_span;
            self.diagnostics.push(
                Diagnostic::error(
                    "E5008",
                    format!("`{}` is not FFI-safe as a return type", self.ty_name(ret)),
                    span,
                )
                .with_primary_label("this type has no C representation")
                .with_help(
                    "return a scalar or a pointer and write the payload through an `out` parameter",
                ),
            );
        }
    }

    /// Whether a type owns heap data and therefore needs a destructor
    /// (`Drop`): `string`, `Vec`/`Map`/`Box`, `dyn`, and aggregates
    /// containing them. Arena data may not have one (E4009); the owned
    /// tier inserts the `Drop` at scope exit.
    pub fn is_drop_type(&self, ty: TyId) -> bool {
        fn owns(checker: &Checker, ty: TyId, depth: usize) -> bool {
            if depth > 8 {
                return false;
            }
            match checker.interner.get(ty) {
                Ty::String | Ty::Dyn(_, _) => true,
                Ty::Adt(id, args) => {
                    let def = &checker.adts[id.0 as usize];
                    if def.prelude && matches!(def.name.as_str(), "Vec" | "Map" | "Box") {
                        return true;
                    }
                    // User `Drop` impls make the type a drop type.
                    if let Some(drop_trait) = checker.prelude_traits.get("Drop").copied()
                        && checker.trait_impls.iter().any(|imp| {
                            imp.trait_id == drop_trait
                                && matches!(checker.interner.get(imp.self_ty), Ty::Adt(impl_id, _) if *impl_id == *id)
                        })
                    {
                        return true;
                    }
                    def.fields
                        .iter()
                        .any(|field| owns(checker, field.ty, depth + 1))
                        || def
                            .variants
                            .iter()
                            .flat_map(|variant| variant.fields.iter())
                            .any(|field| owns(checker, field.ty, depth + 1))
                        || args.iter().any(|arg| owns(checker, *arg, depth + 1))
                }
                Ty::Tuple(elems) => elems.iter().any(|elem| owns(checker, *elem, depth + 1)),
                Ty::Array(elem, _) => owns(checker, *elem, depth + 1),
                _ => false,
            }
        }
        owns(self, ty, 0)
    }

    /// Whether a type may cross the C boundary by value/pointer at all.
    /// Fat pointers (`&str`, `&[T]`, `&dyn`) and heap handles are refused.
    fn ffi_safe(&self, ty: TyId) -> bool {
        match self.interner.get(ty) {
            Ty::Bool
            | Ty::Int
            | Ty::I8
            | Ty::I16
            | Ty::I32
            | Ty::I128
            | Ty::U8
            | Ty::U16
            | Ty::U32
            | Ty::U64
            | Ty::U128
            | Ty::Float
            | Ty::F32
            | Ty::Char
            | Ty::Unit
            | Ty::Error
            | Ty::RawPtr { .. } => true,
            Ty::Ref { inner, .. } => !matches!(
                self.interner.get(*inner),
                Ty::Str | Ty::Slice(_) | Ty::Dyn(_, _) | Ty::String
            ),
            Ty::Adt(adt, _) => {
                let name = self.adt_name(*adt);
                !matches!(name, "Vec" | "Map" | "Box")
            }
            _ => false,
        }
    }

    /// Whether `fn_id` was declared `async`. Contextual keyword: an
    /// `async` identifier token before `fn` in the declaration.
    /// Synthetic/intrinsic fns are never async.
    pub fn is_async_fn(&self, fn_id: usize) -> bool {
        let Some(def) = self.fns.get(fn_id) else {
            return false;
        };
        if def.intrinsic {
            return false;
        }
        let tree = self.tree_of(def.module);
        let source = self.source_of(def.module);
        for element in syntax::sig_children(tree, def.node) {
            match element {
                Element::Token(t) => {
                    let token = tree.token(t);
                    if token.kind == TokenKind::Keyword(zyl_lexer::Keyword::Fn) {
                        return false;
                    }
                    if token.kind == TokenKind::Ident && token.text(source) == "async" {
                        return true;
                    }
                }
                Element::Node(_) => {}
            }
        }
        false
    }

    /// The `std::thread::JoinHandle` ADT id, if registered.
    pub fn join_handle_id(&self) -> Option<AdtId> {
        self.adts
            .iter()
            .position(|def| def.name == "JoinHandle")
            .map(|index| AdtId(index as u32))
    }

    fn resolve_param(&mut self, module: ModuleId, param: NodeId, self_ty: TyId) -> ParamDef {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let mut kind = ParamKind::Normal;
        let mut name = String::new();
        let mut span = tree.span(param);
        let mut ty = self_ty;
        let mut saw_amp = false;
        let mut ownership = None;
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
                        TokenKind::Ident => {
                            ownership = match token.text(source) {
                                "borrowed" => Some(PointerOwnership::Borrowed),
                                "owned" => Some(PointerOwnership::Owned),
                                "out" => Some(PointerOwnership::Out),
                                _ => ownership,
                            };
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
        // `self: &T` / `self: &mut T` spell the receiver's type instead of
        // using the `&self` shorthand. The kind must follow the resolved
        // type: leaving it `SelfValue` made call sites pass the pointee by
        // value where the signature (and LLVM) expects a pointer.
        if name == "self"
            && let Ty::Ref { mutable, .. } = self.interner.get(ty).clone()
        {
            kind = if mutable {
                ParamKind::SelfMutRef
            } else {
                ParamKind::SelfRef
            };
        }
        ParamDef {
            name,
            ty,
            kind,
            span,
            ownership,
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

    fn trait_declares_assoc(&self, trait_id: TraitId, assoc: &str) -> bool {
        self.traits[trait_id.0 as usize]
            .assoc_types
            .iter()
            .any(|def| def.name == assoc)
    }

    /// Resolve a concrete-base projection through every trait that
    /// declares `assoc` and has an impl for `base`. `None` means "not a
    /// projection" (fall through to ordinary path resolution).
    fn projection_for_base(&mut self, base: TyId, assoc: &str, span: Span) -> Option<TyId> {
        let mut found: Option<TyId> = None;
        let mut ambiguous = false;
        let mut any_declaring = false;
        for trait_index in 0..self.traits.len() {
            let trait_id = TraitId(trait_index as u32);
            if !self.trait_declares_assoc(trait_id, assoc) {
                continue;
            }
            any_declaring = true;
            if let Some(resolved) = self.resolve_projection(base, trait_id, assoc) {
                if found.is_some_and(|previous| previous != resolved) {
                    ambiguous = true;
                }
                found = Some(resolved);
            }
        }
        if ambiguous {
            self.diag(
                "E3020",
                format!(
                    "associated type `{assoc}` is ambiguous for `{}`",
                    self.ty_name(base)
                ),
                span,
            );
            return Some(self.error_ty());
        }
        if let Some(resolved) = found {
            return Some(resolved);
        }
        if any_declaring {
            self.diag(
                "E3020",
                format!(
                    "no implementation of a trait declaring `{assoc}` for `{}`",
                    self.ty_name(base)
                ),
                span,
            );
            return Some(self.error_ty());
        }
        None
    }

    /// Try `Base::Assoc` type syntax: `Self::Item` in a trait/impl,
    /// `T::Item` for a bounded type parameter, or `Concrete::Item`.
    /// Returns `None` when the path is an ordinary type path.
    fn try_resolve_projection(
        &mut self,
        module: ModuleId,
        node: NodeId,
        segments: &[(String, Span)],
    ) -> Option<TyId> {
        let (assoc, assoc_span) = segments.last()?;
        let base_segments = &segments[..segments.len() - 1];
        if base_segments.len() == 1 && base_segments[0].0 == "Self" {
            let base = self.current_self_ty?;
            if let Some(trait_id) = self.current_trait
                && self.trait_declares_assoc(trait_id, assoc)
            {
                if let Some(resolved) = self.resolve_projection(base, trait_id, assoc) {
                    return Some(resolved);
                }
                return Some(self.interner.intern(Ty::Projection {
                    base,
                    trait_id,
                    assoc: assoc.clone(),
                }));
            }
            return self.projection_for_base(base, assoc, *assoc_span);
        }
        if base_segments.len() == 1
            && let Some(index) = self
                .type_param_scope
                .iter()
                .position(|name| name == &base_segments[0].0)
        {
            let base = self.interner.intern(Ty::Param(index as u32));
            let candidates: Vec<TraitId> = self
                .current_bounds
                .iter()
                .filter(|bound| bound.param == index as u32)
                .map(|bound| bound.trait_id)
                .filter(|trait_id| self.trait_declares_assoc(*trait_id, assoc))
                .collect();
            return match candidates.as_slice() {
                [trait_id] => Some(self.interner.intern(Ty::Projection {
                    base,
                    trait_id: *trait_id,
                    assoc: assoc.clone(),
                })),
                [] => {
                    self.diag(
                        "E3020",
                        format!(
                            "`{}` has no associated type `{assoc}` (bound a trait that declares it)",
                            base_segments[0].0
                        ),
                        *assoc_span,
                    );
                    Some(self.error_ty())
                }
                _ => {
                    self.diag(
                        "E3020",
                        format!(
                            "associated type `{assoc}` of `{}` is ambiguous across its bounds",
                            base_segments[0].0
                        ),
                        *assoc_span,
                    );
                    Some(self.error_ty())
                }
            };
        }
        // Concrete ADT base, possibly with generic arguments (`Box<T>::Item`).
        if let Some(crate::resolve::Resolved::Adt(id)) =
            self.resolve_path(module, base_segments, true)
        {
            let tree = self.tree_of(module);
            let mut args: Vec<TyId> = Vec::new();
            let mut has_args = false;
            if let Some(args_node) = syntax::first_child_of_kind(tree, node, NodeKind::GenericArgs)
            {
                has_args = true;
                for child in syntax::child_nodes(tree, args_node) {
                    args.push(self.resolve_ty(module, child, false));
                }
            }
            let base = self.instantiate_adt(module, id, args, has_args, base_segments[0].1);
            if self.interner.get(base).is_error() {
                return Some(base);
            }
            return self.projection_for_base(base, assoc, *assoc_span);
        }
        None
    }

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
                    // `Self` outside a trait declaration: the enclosing
                    // impl's self type.
                    if segments[0].0 == "Self"
                        && let Some(self_ty) = self.current_self_ty
                    {
                        return self_ty;
                    }
                }
                if segments.len() >= 2
                    && let Some(ty) = self.try_resolve_projection(module, node, &segments)
                {
                    return ty;
                }
                let args_node = syntax::first_child_of_kind(tree, node, NodeKind::GenericArgs);
                // `dyn` arguments are at home inside `Box<...>` (the owning
                // form); elsewhere they must sit behind a reference.
                let in_box = segments
                    .last()
                    .is_some_and(|segment| segment.0 == "Box" && self.prelude.contains_key("Box"));
                let mut args: Vec<TyId> = Vec::new();
                if let Some(args_node) = args_node {
                    for child in syntax::child_nodes(tree, args_node) {
                        args.push(self.resolve_ty(module, child, in_box));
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
            NodeKind::FnType => {
                // `fn(A, B) -> R`: type children in order, last is ret.
                let parts: Vec<NodeId> = syntax::child_nodes(tree, node)
                    .into_iter()
                    .filter(|child| is_type_kind(tree.kind(*child)))
                    .collect();
                if parts.is_empty() {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E2009",
                            "expected a return type after `->`".to_string(),
                            tree.span(node),
                        )
                        .with_primary_label("missing return type")
                        .with_help("write `fn(A) -> R`"),
                    );
                    return self.error_ty();
                }
                let (param_nodes, ret_node) = parts.split_at(parts.len() - 1);
                let params: Vec<TyId> = param_nodes
                    .iter()
                    .map(|child| self.resolve_ty(module, *child, false))
                    .collect();
                let ret = self.resolve_ty(module, ret_node[0], false);
                self.interner.intern(Ty::Fn(params, ret))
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
                let children = syntax::child_nodes(tree, node);
                let Some(path_node) = children
                    .iter()
                    .copied()
                    .find(|child| tree.kind(*child) == NodeKind::PathType)
                else {
                    return self.error_ty();
                };
                let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, path_node)
                    .into_iter()
                    .map(|(text, span, _)| (text, span))
                    .collect();
                let trait_id = match self.resolve_path(module, &segments, false) {
                    Some(crate::resolve::Resolved::Trait(id)) => Some(id),
                    _ => {
                        self.diagnostics.push(
                            Diagnostic::error(
                                "E3019",
                                format!(
                                    "expected a trait after `dyn`, found `{}`",
                                    segments.first().map(|s| s.0.as_str()).unwrap_or("?")
                                ),
                                tree.span(path_node),
                            )
                            .with_primary_label("not a trait"),
                        );
                        None
                    }
                };
                if children
                    .iter()
                    .any(|child| tree.kind(*child) == NodeKind::Bound)
                {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E3019",
                            "`dyn` takes exactly one trait".to_string(),
                            tree.span(node),
                        )
                        .with_primary_label("multiple traits in `dyn`"),
                    );
                }
                let Some(trait_id) = trait_id else {
                    return self.error_ty();
                };
                let mut args: Vec<TyId> = Vec::new();
                if let Some(args_node) =
                    syntax::first_child_of_kind(tree, path_node, NodeKind::GenericArgs)
                {
                    for child in syntax::child_nodes(tree, args_node) {
                        args.push(self.resolve_ty(module, child, false));
                    }
                }
                let expected = self.traits[trait_id.0 as usize].generic_params.len();
                if args.len() != expected {
                    let trait_name = self.trait_name(trait_id).to_string();
                    self.diag(
                        "E2013",
                        format!(
                            "`{trait_name}` takes {expected} generic argument{}, found {}",
                            if expected == 1 { "" } else { "s" },
                            args.len()
                        ),
                        tree.span(path_node),
                    );
                }
                if !behind_ref {
                    let trait_name = self.trait_name(trait_id).to_string();
                    self.diagnostics.push(
                        Diagnostic::error(
                            "E2015",
                            format!("`dyn {trait_name}` is unsized and cannot be used by value"),
                            tree.span(node),
                        )
                        .with_primary_label("unsized type used by value")
                        .with_help(format!("write `&dyn {trait_name}` instead")),
                    );
                }
                self.used_dyn_traits.insert(trait_id);
                self.check_dyn_generic_methods(trait_id, tree.span(node));
                self.interner.intern(Ty::Dyn(trait_id, args))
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
        let bounds = def.bounds.clone();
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
        // Bounds on the ADT's parameters, checked when every argument is
        // concrete (parameter arguments defer to the instantiation site).
        if !bounds.is_empty()
            && args.len() == expected
            && args.iter().all(|arg| !self.mentions_params(*arg))
        {
            let subs: std::collections::HashMap<u32, TyId> = args
                .iter()
                .enumerate()
                .map(|(index, ty)| (index as u32, *ty))
                .collect();
            self.enforce_bounds(&bounds, &subs, span);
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
        let target = self.refinement_wrap(id, module, node, target);
        self.aliases[id].target = Some(target);
        target
    }

    /// Integer-literal value of a literal/unary-minus node, if any.
    pub fn literal_int(&self, module: ModuleId, node: NodeId) -> Option<i128> {
        let tree = self.tree_of(module);
        match tree.kind(node) {
            NodeKind::Literal => {
                let text =
                    syntax::first_significant_token(tree, node).and_then(|(t, kind, _)| {
                        if kind == TokenKind::Int {
                            Some(tree.token(t).text(self.source_of(module)).to_string())
                        } else {
                            None
                        }
                    })?;
                let value = zyl_lexer::literal::parse_int(&text)?;
                i128::try_from(value).ok()
            }
            NodeKind::Unary => {
                let inner = syntax::child_nodes(tree, node).first().copied()?;
                let is_neg = syntax::sig_children(tree, node).into_iter().any(|element| {
                    matches!(element, Element::Token(t) if tree.token(t).kind == TokenKind::Minus)
                });
                if is_neg {
                    self.literal_int(module, inner)?.checked_neg()
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// If alias `id` is a refinement (`type P = int where lo..=hi;`),
    /// wrap its target in a fresh single-field ADT and record the
    /// range. Malformed refinements are `E6003` and stay plain aliases.
    fn refinement_wrap(&mut self, id: usize, module: ModuleId, node: NodeId, target: TyId) -> TyId {
        let tree = self.tree_of(module);
        let Some(clause) = syntax::first_child_of_kind(tree, node, NodeKind::WhereClause) else {
            return target;
        };
        let malformed = |checker: &mut Checker, span: Span| {
            checker.diagnostics.push(
                Diagnostic::error(
                    "E6003",
                    "malformed refinement: expected `type Name = int where lo..=hi`".to_string(),
                    span,
                )
                .with_primary_label("refinements wrap `int` with an inclusive range")
                .with_help("write `type Percent = int where 0..=100;`"),
            );
        };
        let span = tree.span(clause);
        let expr = syntax::child_nodes(tree, clause).first().copied();
        let range = expr.filter(|e| tree.kind(*e) == NodeKind::Range);
        let Some(range) = range else {
            malformed(self, span);
            return target;
        };
        let inclusive = syntax::sig_children(tree, range).into_iter().any(|element| {
            matches!(element, Element::Token(t) if tree.token(t).kind == TokenKind::DotDotEq)
        });
        let parts = syntax::child_nodes(tree, range);
        let (Some(lo_node), Some(hi_node)) = (parts.first().copied(), parts.get(1).copied()) else {
            malformed(self, span);
            return target;
        };
        let (Some(lo), Some(hi_raw)) = (
            self.literal_int(module, lo_node),
            self.literal_int(module, hi_node),
        ) else {
            malformed(self, span);
            return target;
        };
        let hi = if inclusive { hi_raw } else { hi_raw - 1 };
        if lo > hi
            || !matches!(self.interner.get(target), Ty::Int)
            || !self.aliases[id].generic_params.is_empty()
        {
            malformed(self, span);
            return target;
        }
        let name = self.aliases[id].name.clone();
        let name_span = self.aliases[id].name_span;
        let adt_id = AdtId(self.adts.len() as u32);
        self.adts.push(AdtDef {
            name,
            module: Some(module),
            kind: AdtKind::Struct,
            span: name_span,
            generic_params: 0,
            generic_param_names: Vec::new(),
            prelude: false,
            fields: vec![FieldDef {
                name: "value".to_string(),
                ty: target,
                is_pub: true,
                span: name_span,
                payload: None,
            }],
            variants: Vec::new(),
            node: Some(node),
            bounds: Vec::new(),
        });
        self.refinements.insert(adt_id, (lo, hi));
        self.interner.intern(Ty::Adt(adt_id, Vec::new()))
    }

    /// Resolve `base::Assoc` for `trait_id` through the registered
    /// impls: match the impl's self-type template against `base`,
    /// then substitute the associated type (or the trait default).
    pub fn resolve_projection(
        &mut self,
        base: TyId,
        trait_id: TraitId,
        assoc: &str,
    ) -> Option<TyId> {
        for index in 0..self.trait_impls.len() {
            if self.trait_impls[index].trait_id != trait_id {
                continue;
            }
            let (self_ty, found, default_ty) = {
                let imp = &self.trait_impls[index];
                let trait_def = &self.traits[trait_id.0 as usize];
                let default_ty = trait_def
                    .assoc_types
                    .iter()
                    .find(|def| def.name == assoc)
                    .and_then(|def| def.default_ty);
                (imp.self_ty, imp.assoc_types.get(assoc).copied(), default_ty)
            };
            let mut seed: HashMap<u32, TyId> = HashMap::new();
            if !self.match_type_params(self_ty, base, &mut seed) {
                continue;
            }
            if let Some(target) = found {
                return Some(self.substitute(target, &seed));
            }
            if let Some(default_ty) = default_ty {
                // Trait defaults may mention the trait's own parameters;
                // seed them from the impl's trait arguments.
                let trait_args = self.trait_impls[index].trait_args.clone();
                for (position, arg) in trait_args.into_iter().enumerate() {
                    // Trait scope: `Self` is 0, trait parameters follow.
                    seed.entry(position as u32 + 1).or_insert(arg);
                }
                return Some(self.substitute(default_ty, &seed));
            }
        }
        None
    }

    /// Match a type template against a concrete type, recording
    /// parameter bindings (template `Param(i)` → concrete subterm).
    fn match_type_params(
        &mut self,
        template: TyId,
        concrete: TyId,
        seed: &mut HashMap<u32, TyId>,
    ) -> bool {
        match self.interner.get(template).clone() {
            Ty::Param(index) => {
                seed.insert(index, concrete);
                true
            }
            Ty::Ref { mutable, inner } => match self.interner.get(concrete).clone() {
                Ty::Ref {
                    mutable: other,
                    inner: other_inner,
                } => mutable == other && self.match_type_params(inner, other_inner, seed),
                _ => false,
            },
            Ty::Adt(id, args) => match self.interner.get(concrete).clone() {
                Ty::Adt(other_id, other_args) => {
                    id == other_id
                        && args.len() == other_args.len()
                        && args
                            .iter()
                            .zip(&other_args)
                            .all(|(a, b)| self.match_type_params(*a, *b, seed))
                }
                _ => false,
            },
            Ty::Tuple(elems) => match self.interner.get(concrete).clone() {
                Ty::Tuple(other) => {
                    elems.len() == other.len()
                        && elems
                            .iter()
                            .zip(&other)
                            .all(|(a, b)| self.match_type_params(*a, *b, seed))
                }
                _ => false,
            },
            Ty::Array(elem, count) => match self.interner.get(concrete).clone() {
                Ty::Array(other_elem, other_count) => {
                    count == other_count && self.match_type_params(elem, other_elem, seed)
                }
                _ => false,
            },
            _ => template == concrete,
        }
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
            Ty::Dyn(trait_id, args) => {
                let args: Vec<TyId> = args.iter().map(|arg| self.substitute(*arg, subs)).collect();
                self.interner.intern(Ty::Dyn(trait_id, args))
            }
            Ty::Projection {
                base,
                trait_id,
                assoc,
            } => {
                let base = self.substitute(base, subs);
                if self.contains_param(base) {
                    self.interner.intern(Ty::Projection {
                        base,
                        trait_id,
                        assoc,
                    })
                } else {
                    self.resolve_projection(base, trait_id, &assoc)
                        .unwrap_or_else(|| {
                            self.interner.intern(Ty::Projection {
                                base,
                                trait_id,
                                assoc,
                            })
                        })
                }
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
            Ty::Dyn(_, args) => args.iter().any(|arg| self.contains_param(*arg)),
            Ty::Projection { base, .. } => self.contains_param(*base),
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
                match subs.get(&index).copied() {
                    // Chain refinement: this parameter already aliases
                    // another parameter variable (e.g. an owner
                    // parameter unified with a receiver local's
                    // inference variable). A concrete argument binds
                    // that variable too, so later reads see `Vec<int>`
                    // instead of the unresolved placeholder.
                    Some(existing) => {
                        if let Ty::Param(other) = self.interner.get(existing).clone()
                            && !matches!(self.interner.get(arg), Ty::Param(_))
                        {
                            let slot = subs.entry(other).or_insert(arg);
                            if matches!(self.interner.get(*slot), Ty::Param(p) if *p == other) {
                                *slot = arg;
                            }
                        }
                    }
                    None => {
                        subs.insert(index, arg);
                    }
                }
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
            // Unsizing: an array argument unifies with a slice formal.
            (Ty::Slice(felem), Ty::Array(aelem, _)) => {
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
            | NodeKind::FnType
            | NodeKind::Type
    )
}
