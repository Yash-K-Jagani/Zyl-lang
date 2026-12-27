//! HIR (checked syntax tree) → MIR lowering.
//!
//! Lowering consumes the retained [`zyl_sema::check::Checked`] state, so
//! signatures and ADT definitions come from semantics, never recomputed.
//! Programs with errors never reach here: `lower_graph` refuses them.

use std::collections::HashMap;

use zyl_common::{Diagnostic, Span};
use zyl_lexer::{Keyword, TokenKind};
use zyl_parser::{Element, NodeId, NodeKind};
use zyl_sema::check::{AdtKind as SemaAdtKind, Checker, PayloadTy as SemaPayload};
use zyl_sema::intern::TyId;
use zyl_sema::module::{ModuleGraph, ModuleId};
use zyl_sema::resolve::Resolved;
use zyl_sema::syntax;
use zyl_sema::ty::{AdtId, TraitId, Ty as SemaTy};

use crate::block::{
    AdtDef, AdtKind, BasicBlock, BlockId, FieldDef, Function, Param, ParamKind, Program, Stmt,
    Terminator, VTableDef, VariantDef,
};
use crate::place::{LocalDef, LocalId, Place};
use crate::rvalue::{BinOp, Callee, Constant, Rvalue, UnOp};
use crate::ty::{MirTy, PayloadTy};

/// Default ceiling on monomorphized instances per crate.
const DEFAULT_MAX_INSTANCES: usize = 100_000;

/// Maximum nesting depth of an instantiation's type arguments.
/// Recursive formatting/cloning of `MirTy` follows nesting, so
/// depth — not just instance count — must be bounded (see
/// `instance_for`).
const MAX_INSTANCE_TYPE_DEPTH: usize = 128;

/// Whether `ty` nests deeper than `limit`, computed iteratively
/// (a recursive walk would overflow on the very types this guards).
fn ty_depth_exceeds(ty: &MirTy, limit: usize) -> bool {
    let mut stack: Vec<(&MirTy, usize)> = vec![(ty, 0)];
    while let Some((ty, depth)) = stack.pop() {
        if depth > limit {
            return true;
        }
        match ty {
            MirTy::Tuple(elems) => stack.extend(elems.iter().map(|e| (e, depth + 1))),
            MirTy::Array(elem, _) | MirTy::Slice(elem) => stack.push((elem, depth + 1)),
            MirTy::Ref { inner, .. } | MirTy::RawPtr { inner, .. } => {
                stack.push((inner, depth + 1))
            }
            MirTy::Adt { args, .. } => stack.extend(args.iter().map(|e| (e, depth + 1))),
            MirTy::Fn(params, ret) => {
                stack.extend(params.iter().map(|e| (e, depth + 1)));
                stack.push((ret, depth + 1));
            }
            MirTy::Dyn { args, .. } => stack.extend(args.iter().map(|e| (e, depth + 1))),
            MirTy::Projection { base, .. } => stack.push((base, depth + 1)),
            _ => {}
        }
    }
    false
}

/// Lower a checked graph to MIR. Any error diagnostic (load or semantic)
/// aborts lowering and is returned instead.
pub fn lower_graph(graph: &ModuleGraph) -> Result<Program, Vec<Diagnostic>> {
    lower_graph_with_cap(graph, max_instances())
}

/// `lower_graph` with a CLI-imposed default contract level, so MIR
/// sees the same `prove` discharge decisions as the checker.
pub fn lower_graph_level(
    graph: &ModuleGraph,
    level: Option<u8>,
) -> Result<Program, Vec<Diagnostic>> {
    lower_graph_inner(graph, max_instances(), level)
}

/// `lower_graph` with an explicit monomorphization cap (tests use this; the
/// driver uses the environment/default ceiling).
pub fn lower_graph_with_cap(
    graph: &ModuleGraph,
    max_instances: usize,
) -> Result<Program, Vec<Diagnostic>> {
    lower_graph_inner(graph, max_instances, None)
}

fn lower_graph_inner(
    graph: &ModuleGraph,
    max_instances: usize,
    level: Option<u8>,
) -> Result<Program, Vec<Diagnostic>> {
    let checked = zyl_sema::check_retain_level(graph, level);
    if checked.diagnostics.iter().any(|d| d.is_error()) {
        return Err(checked.diagnostics);
    }
    lower_checked_inner(graph, checked.checker, max_instances, None)
}

/// Lower an already-checked graph, reusing the caller's checker
/// instead of re-running semantic checks (the driver check path
/// checks once for diagnostics, then lowers).
pub fn lower_checked(
    graph: &ModuleGraph,
    checker: Checker<'_>,
) -> Result<Program, Vec<Diagnostic>> {
    lower_checked_inner(graph, checker, max_instances(), None)
}

/// Lower an already-checked graph, giving signature-only stubs to
/// bodies a previous clean check verified (`clean` pairs match the
/// incremental check's body filter). Used by `zyl check`'s warm path.
pub fn lower_checked_cached(
    graph: &ModuleGraph,
    checker: Checker<'_>,
    clean: &std::collections::HashSet<(u64, u64)>,
) -> Result<Program, Vec<Diagnostic>> {
    lower_checked_inner(graph, checker, max_instances(), Some(clean.clone()))
}

fn lower_checked_inner(
    graph: &ModuleGraph,
    checker: Checker<'_>,
    max_instances: usize,
    body_filter: Option<std::collections::HashSet<(u64, u64)>>,
) -> Result<Program, Vec<Diagnostic>> {
    let mut lowerer = Lowerer {
        checker,
        graph,
        fn_map: HashMap::new(),
        instances: Vec::new(),
        instance_keys: HashMap::new(),
        functions: Vec::new(),
        subst: Vec::new(),
        max_instances,
        overflow: None,
        vtables: Vec::new(),
        vtable_keys: HashMap::new(),
        arenas: Vec::new(),
        current_fn: None,
        capture_refs: std::collections::HashSet::new(),
        last_closure_captures: Vec::new(),
        send_errors: Vec::new(),
        body_filter,
        force_unchecked: std::env::var("ZYL_UNCHECKED").is_ok_and(|value| value == "1"),
    };
    let program = lowerer.lower_program();
    if !lowerer.send_errors.is_empty() {
        return Err(std::mem::take(&mut lowerer.send_errors));
    }
    if let Some(diagnostic) = lowerer.overflow.take() {
        return Err(vec![diagnostic]);
    }
    Ok(program)
}

fn max_instances() -> usize {
    std::env::var("ZYL_MAX_INSTANCES")
        .ok()
        .and_then(|raw| raw.parse().ok())
        .filter(|limit| *limit > 0)
        .unwrap_or(DEFAULT_MAX_INSTANCES)
}

/// One monomorphized function: the sema function plus its type arguments.
#[derive(Clone)]
struct Instance {
    fn_id: usize,
    subst: Vec<MirTy>,
    /// Set for lambda-lifted closures (`fn_id` is then unused).
    closure: Option<ClosureInfo>,
    /// Set for fn-item thunks: forwards `($closure, args...)` to the
    /// plain function at this slot (which takes no hidden argument).
    thunk: Option<usize>,
}

/// A lambda-lifted closure literal: synthetic function whose leading
/// parameters are the captured bindings.
#[derive(Clone)]
struct ClosureInfo {
    node: NodeId,
    module: ModuleId,
    name: String,
    symbol: String,
    captures: Vec<(String, MirTy)>,
    /// `(name, ty, pattern)` per parameter; pattern set for destructuring params.
    params: Vec<(String, MirTy, Option<NodeId>)>,
    ret: MirTy,
}

struct Lowerer<'g> {
    checker: Checker<'g>,
    graph: &'g ModuleGraph,
    /// Sema function id → instance slot, for non-generic functions.
    fn_map: HashMap<usize, usize>,
    /// Every instance, in slot order (`functions[i]` is `instances[i]`).
    instances: Vec<Instance>,
    /// `fn_id|args` → slot, so identical instantiations are shared.
    instance_keys: HashMap<String, usize>,
    functions: Vec<Option<Function>>,
    /// Type arguments of the instance currently being lowered.
    subst: Vec<MirTy>,
    /// Ceiling on instances when the queue grows.
    max_instances: usize,
    /// Set once when the cap is exceeded; lowering finishes so callers get
    /// a diagnostic instead of a hang.
    overflow: Option<Diagnostic>,
    /// Vtables created by `dyn` casts, in creation order.
    vtables: Vec<VTableDef>,
    /// `(trait, self type, trait args)` → vtable index.
    vtable_keys: HashMap<String, usize>,
    /// Enclosing arenas of the function currently being lowered:
    /// `(name, handle local)`, innermost last.
    arenas: Vec<(String, LocalId)>,
    /// Function currently being lowered (for contract clauses at
    /// `return` sites).
    current_fn: Option<usize>,
    /// Names captured by reference in the closure body currently being
    /// lowered (bare reads/writes deref through them).
    capture_refs: std::collections::HashSet<String>,
    /// Capture types of the most recently lifted closure literal
    /// (for `Send` checks at spawn/send sites).
    last_closure_captures: Vec<MirTy>,
    /// `Send` violations found while lowering (E4011), returned as
    /// lowering errors.
    send_errors: Vec<Diagnostic>,
    /// Bodies a previous clean check verified, as `(sig hash, body
    /// hash)` pairs. Matching functions get a signature-only stub: the
    /// check path never reads their bodies.
    body_filter: Option<std::collections::HashSet<(u64, u64)>>,
    /// Measurement mode (`ZYL_UNCHECKED=1`, set by `zyl build
    /// --unchecked`): every function body lowers as if wrapped in
    /// `unchecked {}`, disabling overflow checks only. Exists so the
    /// benchmark suite can publish the checked/unchecked pair the
    /// budget sanctions; not a language feature.
    force_unchecked: bool,
}

struct LocalBinding {
    local: LocalId,
    ty: MirTy,
    mutable: bool,
}

struct LoopFrame {
    label: Option<String>,
    header: BlockId,
    break_block: BlockId,
    result: Option<LocalId>,
    /// Number of enclosing arenas when this loop was entered. A
    /// `break`/`continue` that leaves the loop must free every arena
    /// opened after this depth (they are lexically inside the body);
    /// arenas opened before it enclose the loop and stay live.
    arena_depth: usize,
}

struct Builder {
    locals: Vec<LocalDef>,
    blocks: Vec<BasicBlock>,
    current: BlockId,
    scopes: Vec<HashMap<String, LocalBinding>>,
    /// Locals declared directly in each scope (for Drop insertion).
    scope_locals: Vec<Vec<LocalId>>,
    /// Locals moved anywhere in this function (flow-insensitive; a moved
    /// local's Drop is skipped — leaking beats double-dropping in v1).
    moved: std::collections::HashSet<LocalId>,
    /// Non-local places read by value anywhere in this function
    /// (drop-on-assign phase 2: a place moved-from must not be dropped
    /// when overwritten). Flow-insensitive like `moved`.
    moved_places: Vec<Place>,
    loops: Vec<LoopFrame>,
    ret: MirTy,
    self_adt: Option<AdtId>,
    unchecked: bool,
}

impl<'g> Lowerer<'g> {
    /// Substitute `MirTy::Param(i)` with `args[i]` (ADT type args).
    fn subst_mir_params(ty: &MirTy, args: &[MirTy]) -> MirTy {
        match ty {
            MirTy::Param(index) => args.get(*index as usize).cloned().unwrap_or(MirTy::Error),
            MirTy::Ref { mutable, inner } => MirTy::Ref {
                mutable: *mutable,
                inner: Box::new(Self::subst_mir_params(inner, args)),
            },
            MirTy::RawPtr { mutable, inner } => MirTy::RawPtr {
                mutable: *mutable,
                inner: Box::new(Self::subst_mir_params(inner, args)),
            },
            MirTy::Tuple(elems) => MirTy::Tuple(
                elems
                    .iter()
                    .map(|elem| Self::subst_mir_params(elem, args))
                    .collect(),
            ),
            MirTy::Array(elem, len) => {
                MirTy::Array(Box::new(Self::subst_mir_params(elem, args)), *len)
            }
            MirTy::Slice(elem) => MirTy::Slice(Box::new(Self::subst_mir_params(elem, args))),
            MirTy::Adt {
                id,
                name,
                args: inner,
            } => MirTy::Adt {
                id: *id,
                name: name.clone(),
                args: inner
                    .iter()
                    .map(|arg| Self::subst_mir_params(arg, args))
                    .collect(),
            },
            MirTy::Fn(params, ret) => MirTy::Fn(
                params
                    .iter()
                    .map(|param| Self::subst_mir_params(param, args))
                    .collect(),
                Box::new(Self::subst_mir_params(ret, args)),
            ),
            other => other.clone(),
        }
    }

    /// Structural `Send`/`Share` inference (Phase 12): primitives and
    /// heap containers of `Send` types are `Send`; `Mutex<T>` /
    /// `RwLock<T>` are `Send`/`Share` iff `T: Send`; `Rc<T>`, raw
    /// pointers, and nurseries are never `Send`.
    fn mir_is_send(&self, ty: &MirTy, depth: usize) -> bool {
        if depth > 16 {
            return true;
        }
        match ty {
            MirTy::Bool
            | MirTy::I8
            | MirTy::I16
            | MirTy::I32
            | MirTy::Int
            | MirTy::I128
            | MirTy::U8
            | MirTy::U16
            | MirTy::U32
            | MirTy::U64
            | MirTy::U128
            | MirTy::Float
            | MirTy::F32
            | MirTy::Char
            | MirTy::Unit
            | MirTy::Never
            | MirTy::Error
            | MirTy::Param(_)
            | MirTy::Projection { .. }
            | MirTy::Str
            | MirTy::String
            | MirTy::Fn(..) => true,
            MirTy::RawPtr { .. } => false,
            MirTy::Ref { inner, .. } => self.mir_is_send(inner, depth + 1),
            MirTy::Tuple(elems) => elems.iter().all(|elem| self.mir_is_send(elem, depth + 1)),
            MirTy::Array(elem, _) | MirTy::Slice(elem) => self.mir_is_send(elem, depth + 1),
            MirTy::Adt { id, name, args } => match name.as_str() {
                "Rc" | "Nursery" => false,
                "Mutex" | "RwLock" | "Sender" | "Receiver" | "Vec" | "Map" | "Box" | "Option"
                | "Result" => args.iter().all(|arg| self.mir_is_send(arg, depth + 1)),
                "AtomicInt" | "AtomicBool" | "JoinHandle" => true,
                _ => {
                    let def = &self.checker.adts[id.0 as usize];
                    def.fields.iter().all(|field| {
                        let field_ty =
                            Self::subst_mir_params(&self.mir_ty_template(field.ty), args);
                        self.mir_is_send(&field_ty, depth + 1)
                    }) && def.variants.iter().all(|variant| {
                        variant.fields.iter().all(|field| {
                            let field_ty =
                                Self::subst_mir_params(&self.mir_ty_template(field.ty), args);
                            self.mir_is_send(&field_ty, depth + 1)
                        })
                    })
                }
            },
            MirTy::Dyn { .. } => false,
        }
    }

    /// Record an E4011 if any capture (or the value) is not `Send`.
    fn check_send(&mut self, ty: &MirTy, span: Span, what: &str) {
        if !self.mir_is_send(ty, 0) {
            self.send_errors.push(
                Diagnostic::error(
                    "E4011",
                    format!("{ty} cannot be sent between threads ({what})"),
                    span,
                )
                .with_primary_label("not `Send`")
                .with_help(
                    "capture only `Send` values across threads; `Rc`, raw pointers, and nurseries are `!Send`",
                ),
            );
        }
    }

    /// Send-check the captures of a just-lowered closure literal.
    fn check_closure_send(&mut self, node: NodeId, module: ModuleId, span: Span) {
        let tree = self.checker.tree_of(module);
        if tree.kind(node) != NodeKind::Closure {
            return;
        }
        for capture_ty in self.last_closure_captures.clone() {
            self.check_send(&capture_ty, span, "spawned closure capture");
        }
    }

    /// `JoinHandle<ret>` in MIR types, when the thread module is loaded.
    fn join_handle_ty(&self, ret: MirTy) -> MirTy {
        match self
            .checker
            .adts
            .iter()
            .position(|def| def.name == "JoinHandle")
        {
            Some(index) => MirTy::Adt {
                id: zyl_sema::ty::AdtId(index as u32),
                name: "JoinHandle".to_string(),
                args: vec![ret],
            },
            None => MirTy::Error,
        }
    }

    /// If `closure` was built by a `MakeClosure` in this function
    /// and every owned capture is a temporary (or already moved),
    /// the spawned env can own its captures: mark them moved (which
    /// suppresses their creator-frame scope drops — the flow-
    /// insensitive `moved` set makes this hold wherever the scope
    /// exits) and report that the spawn adapter should drop the env
    /// when the task finishes. The temporary restriction is the
    /// soundness boundary: a named creator binding may be read
    /// after the spawn, and env-drop would free its payload under
    /// those reads. Closures arriving from elsewhere (parameters,
    /// fields) and named-capture spawns keep the previous behavior:
    /// creator drops only, env leaked.
    fn claim_spawn_env(&self, builder: &mut Builder, closure: LocalId) -> bool {
        for block in &builder.blocks {
            for stmt in &block.stmts {
                if let Stmt::Assign {
                    place: Place::Local(id),
                    value: Rvalue::MakeClosure { captures, .. },
                    ..
                } = stmt
                    && *id == closure
                {
                    // Reference captures stay owned by the creator
                    // frame (the env holds the loan) and never block
                    // the claim.
                    let owned: Vec<LocalId> = captures
                        .iter()
                        .copied()
                        .filter(|cap| !matches!(builder.local_ty(*cap), MirTy::Ref { .. }))
                        .collect();
                    let claimable = owned.iter().all(|cap| {
                        builder.moved.contains(cap)
                            || builder.locals[cap.0 as usize].name.is_empty()
                    });
                    if claimable {
                        for cap in owned {
                            builder.moved.insert(cap);
                        }
                        return true;
                    }
                    return false;
                }
            }
        }
        false
    }

    /// Stage-1 async call lowering: spawn a synthetic closure whose
    /// body is the async fn's body and whose captures are the call's
    /// arguments (parameters become captures). Returns the spawned
    /// `JoinHandle<ret>` local.
    fn spawn_async_call(
        &mut self,
        builder: &mut Builder,
        fn_id: usize,
        ret_ty: MirTy,
        capture_locals: Vec<LocalId>,
        span: Span,
    ) -> LocalId {
        let closure =
            self.async_closure_local(builder, fn_id, ret_ty.clone(), capture_locals, span);
        let env_drop = self.claim_spawn_env(builder, closure);
        let handle_ty = self.join_handle_ty(ret_ty);
        builder.assign_new(handle_ty, Rvalue::ThreadSpawn { closure, env_drop }, span)
    }

    /// Build the synthetic closure instance for an async call:
    /// parameters become captures (each `Send`-checked), the body is
    /// the async fn's own. Shared by free spawns (`ThreadSpawn`) and
    /// nursery-owned spawns (`NurserySpawn`).
    fn async_closure_local(
        &mut self,
        builder: &mut Builder,
        fn_id: usize,
        ret_ty: MirTy,
        capture_locals: Vec<LocalId>,
        span: Span,
    ) -> LocalId {
        let def = &self.checker.fns[fn_id];
        let (node, module) = (def.node, def.module);
        let sig = def.sig.clone();
        let mut captures: Vec<(String, MirTy)> = Vec::new();
        for (param, local) in sig.params.iter().zip(capture_locals.iter()) {
            let ty = builder.local_ty(*local);
            self.check_send(&ty, span, "async call argument");
            captures.push((param.name.clone(), ty));
        }
        let parent_symbol = self
            .current_fn
            .map(|id| self.symbol_for(id))
            .unwrap_or_else(|| "crate".to_string());
        let slot_hint = self.functions.len();
        let info = ClosureInfo {
            node,
            module,
            name: format!("async{slot_hint}"),
            symbol: format!("{parent_symbol}.$async{slot_hint}"),
            captures,
            params: Vec::new(),
            ret: ret_ty.clone(),
        };
        let slot = self.instance_for_closure(info);
        builder.assign_new(
            MirTy::Fn(Vec::new(), Box::new(ret_ty)),
            Rvalue::MakeClosure {
                func: slot,
                captures: capture_locals,
            },
            span,
        )
    }
}

/// A pattern that matches every value of its type without inspecting it.
/// Skip extracting a non-Copy payload temp when only such a pattern tests it.
fn pattern_always_matches(tree: &zyl_parser::Tree, pattern: NodeId) -> bool {
    match tree.kind(pattern) {
        NodeKind::WildcardPattern => true,
        NodeKind::BindingPattern => match syntax::child_nodes(tree, pattern).first().copied() {
            None => true,
            Some(sub) => pattern_always_matches(tree, sub),
        },
        _ => false,
    }
}

fn mir_is_copy(ty: &MirTy) -> bool {
    match ty {
        MirTy::Bool
        | MirTy::I8
        | MirTy::I16
        | MirTy::I32
        | MirTy::Int
        | MirTy::I128
        | MirTy::U8
        | MirTy::U16
        | MirTy::U32
        | MirTy::U64
        | MirTy::U128
        | MirTy::Float
        | MirTy::F32
        | MirTy::Char
        | MirTy::Unit
        | MirTy::Never
        | MirTy::Error => true,
        // References are pointers: there is nothing to drop, and treating
        // them as droppable would extend loans to scope exit.
        MirTy::Ref { .. } | MirTy::RawPtr { .. } => true,
        MirTy::Tuple(elems) => elems.iter().all(mir_is_copy),
        _ => false,
    }
}

/// Shape equality ignoring index temporaries: each lowering of an
/// index expression mints fresh locals, so `v[i]` places from two
/// statements differ in their index local even for the same element.
/// Drop-on-assign matching is deliberately conservative across them.
/// The constant value of a local assigned `const` everywhere in
/// this function, if it has exactly one such value (index temps
/// qualify; reassigned variables do not).
fn const_local_value(builder: &Builder, local: LocalId) -> Option<i128> {
    let mut found: Option<i128> = None;
    for block in &builder.blocks {
        for stmt in &block.stmts {
            if let Stmt::Assign {
                place: Place::Local(id),
                value: Rvalue::Const(Constant::Int { value, ty }),
                ..
            } = stmt
                && *id == local
            {
                let bits = ty.bits().max(1);
                let masked = if bits >= 128 {
                    *value
                } else {
                    value & ((1u128 << bits) - 1)
                };
                let v = if ty.is_signed() && bits < 128 && (masked >> (bits - 1)) & 1 == 1 {
                    masked as i128 - (1i128 << bits)
                } else {
                    masked as i128
                };
                match found {
                    None => found = Some(v),
                    Some(prev) if prev == v => {}
                    Some(_) => return None,
                }
            }
        }
    }
    found
}

fn place_shape_eq(builder: &Builder, a: &Place, b: &Place) -> bool {
    match (a, b) {
        (Place::Local(x), Place::Local(y)) => x == y,
        (Place::Field(ab, i), Place::Field(bb, j)) => i == j && place_shape_eq(builder, ab, bb),
        (Place::Index(ab, ia), Place::Index(bb, ib)) => {
            // Precision (drop-on-assign phase 3): index places match
            // only on the same temp or provably equal constants;
            // variable indices stay conservative matches.
            let same_index = ia == ib
                || match (
                    const_local_value(builder, *ia),
                    const_local_value(builder, *ib),
                ) {
                    (Some(x), Some(y)) => x == y,
                    _ => true,
                };
            same_index && place_shape_eq(builder, ab, bb)
        }
        (Place::Deref(ab), Place::Deref(bb)) => place_shape_eq(builder, ab, bb),
        (Place::EnumPayload(ab, v, i), Place::EnumPayload(bb, w, j)) => {
            v == w && i == j && place_shape_eq(builder, ab, bb)
        }
        _ => false,
    }
}

fn place_parent(place: &Place) -> Option<&Place> {
    match place {
        Place::Local(_) => None,
        Place::Field(base, _) | Place::Index(base, _) | Place::Deref(base) => Some(base),
        Place::EnumPayload(base, _, _) => Some(base),
    }
}

/// Whether `anc` is `place` itself or one of its ancestors (shape-wise).
fn place_is_prefix(builder: &Builder, anc: &Place, place: &Place) -> bool {
    let mut cur = place;
    loop {
        if place_shape_eq(builder, anc, cur) {
            return true;
        }
        match place_parent(cur) {
            Some(parent) => cur = parent,
            None => return false,
        }
    }
}

impl Builder {
    fn new(unchecked: bool) -> Self {
        let entry = BasicBlock {
            id: BlockId(0),
            stmts: Vec::new(),
            terminator: None,
        };
        Self {
            locals: Vec::new(),
            blocks: vec![entry],
            current: BlockId(0),
            scopes: vec![HashMap::new()],
            scope_locals: vec![Vec::new()],
            moved: std::collections::HashSet::new(),
            moved_places: Vec::new(),
            loops: Vec::new(),
            ret: MirTy::Error,
            self_adt: None,
            unchecked,
        }
    }

    fn new_local(&mut self, name: &str, ty: MirTy, mutable: bool, span: Span) -> LocalId {
        let id = LocalId(self.locals.len() as u32);
        self.locals.push(LocalDef {
            id,
            name: name.to_string(),
            ty,
            mutable,
            span,
        });
        id
    }

    fn temp(&mut self, ty: MirTy, span: Span) -> LocalId {
        self.new_local("", ty, false, span)
    }

    fn local_ty(&self, id: LocalId) -> MirTy {
        self.locals
            .get(id.0 as usize)
            .map(|local| local.ty.clone())
            .unwrap_or(MirTy::Error)
    }

    fn set_local_ty(&mut self, id: LocalId, ty: MirTy) {
        if let Some(local) = self.locals.get_mut(id.0 as usize)
            && local.ty.is_error()
        {
            local.ty = ty;
        }
    }

    fn new_block(&mut self) -> BlockId {
        let id = BlockId(self.blocks.len() as u32);
        self.blocks.push(BasicBlock {
            id,
            stmts: Vec::new(),
            terminator: None,
        });
        id
    }

    fn set_current(&mut self, block: BlockId) {
        self.current = block;
    }

    fn terminated(&self) -> bool {
        self.blocks[self.current.0 as usize].terminator.is_some()
    }

    /// Whether `target` is reachable from the entry block following
    /// terminator edges. Dead blocks started after a `return`
    /// terminator have no incoming edges and are unreachable.
    fn reachable_from_entry(&self, target: BlockId) -> bool {
        let mut seen = std::collections::HashSet::new();
        let mut stack = vec![BlockId(0)];
        while let Some(block_id) = stack.pop() {
            if block_id == target {
                return true;
            }
            if !seen.insert(block_id) {
                continue;
            }
            match &self.blocks[block_id.0 as usize].terminator {
                Some(Terminator::Goto(next)) => stack.push(*next),
                Some(Terminator::Switch { cases, default, .. }) => {
                    stack.push(*default);
                    stack.extend(cases.iter().map(|(_, case_block)| *case_block));
                }
                _ => {}
            }
        }
        false
    }

    fn ensure_live(&mut self) {
        if self.terminated() {
            let block = self.new_block();
            self.current = block;
        }
    }

    fn terminate(&mut self, terminator: Terminator) {
        let block = &mut self.blocks[self.current.0 as usize];
        if block.terminator.is_none() {
            block.terminator = Some(terminator);
        }
    }

    fn goto(&mut self, target: BlockId) {
        if !self.terminated() {
            self.terminate(Terminator::Goto(target));
        }
    }

    fn emit(&mut self, place: Place, value: Rvalue, span: Span) {
        self.ensure_live();
        self.blocks[self.current.0 as usize]
            .stmts
            .push(Stmt::Assign { place, value, span });
    }

    fn assign_new(&mut self, ty: MirTy, value: Rvalue, span: Span) -> LocalId {
        let local = self.temp(ty, span);
        self.emit(Place::Local(local), value, span);
        local
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
        self.scope_locals.push(Vec::new());
    }

    fn pop_scope(&mut self) {
        self.scopes.pop();
        self.scope_locals.pop();
    }

    /// Emit Drop statements for this scope's locals, reverse order.
    fn emit_scope_drops(&mut self) {
        if self.terminated() {
            return;
        }
        let Some(scope) = self.scope_locals.last() else {
            return;
        };
        let locals: Vec<LocalId> = scope.iter().rev().copied().collect();
        for local in locals {
            self.emit_drop_if_live(local);
        }
    }

    /// Emit drops for every enclosing scope, innermost first. Used on
    /// the `return` path, which exits all scopes at once; the normal
    /// block-exit path drops scope by scope and must not run again
    /// afterwards (the builder is terminated by then).
    fn emit_all_scope_drops(&mut self) {
        if self.terminated() {
            return;
        }
        let scopes: Vec<Vec<LocalId>> = self
            .scope_locals
            .iter()
            .rev()
            .map(|scope| scope.iter().rev().copied().collect())
            .collect();
        for scope in scopes {
            for local in scope {
                self.emit_drop_if_live(local);
            }
        }
    }

    fn emit_drop_if_live(&mut self, local: LocalId) {
        if self.moved.contains(&local) {
            return;
        }
        let def = &self.locals[local.0 as usize];
        if mir_is_copy(&def.ty) {
            return;
        }
        let ty = def.ty.clone();
        let span = def.span;
        self.emit_drop_place_if_live(&Place::Local(local), &ty, span);
    }

    /// Drop `place` without double-dropping any subplace that was moved
    /// out earlier (moved tracking is flow-insensitive and whole-local
    /// drops are emitted from it). An untouched place drops as one whole
    /// value, preserving the previous MIR. A partially moved tuple recurses
    /// into its fields and drops only the untouched ones. Arrays keep their
    /// whole drop (for large arrays that just frees the buffer; elements
    /// never drop individually). Everything else — enum payloads, structs
    /// (whose `Drop` cannot run on a partially moved value), containers and
    /// `Box` — stays conservative and leaks rather than double-dropping.
    fn emit_drop_place_if_live(&mut self, place: &Place, ty: &MirTy, span: Span) {
        if mir_is_copy(ty) || self.moved.contains(&place.root()) {
            return;
        }
        // The place itself (or an ancestor) was moved out.
        if self
            .moved_places
            .iter()
            .any(|entry| place_is_prefix(self, entry, place))
        {
            return;
        }
        let has_moved_descendant = self
            .moved_places
            .iter()
            .any(|entry| place_is_prefix(self, place, entry));
        if !has_moved_descendant {
            self.blocks[self.current.0 as usize].stmts.push(Stmt::Drop {
                place: place.clone(),
                span,
            });
            return;
        }
        match ty {
            MirTy::Tuple(elems) => {
                let elems = elems.clone();
                for (index, elem_ty) in elems.iter().enumerate() {
                    if mir_is_copy(elem_ty) {
                        continue;
                    }
                    let child = Place::Field(Box::new(place.clone()), index);
                    self.emit_drop_place_if_live(&child, elem_ty, span);
                }
            }
            MirTy::Array(_, _) => {
                self.blocks[self.current.0 as usize].stmts.push(Stmt::Drop {
                    place: place.clone(),
                    span,
                });
            }
            _ => {}
        }
    }

    /// Assignment to `place` re-initializes it: forget move records at
    /// or under it (records for ancestors stay — siblings may still be
    /// moved out).
    fn clear_moved_under(&mut self, place: &Place) {
        let keep: Vec<bool> = self
            .moved_places
            .iter()
            .map(|entry| !place_is_prefix(self, place, entry))
            .collect();
        let mut index = 0;
        self.moved_places.retain(|_| {
            let kept = keep[index];
            index += 1;
            kept
        });
    }

    fn lookup(&self, name: &str) -> Option<LocalBinding> {
        // Clone the small descriptor out of the scope stack.
        for scope in self.scopes.iter().rev() {
            if let Some(binding) = scope.get(name) {
                return Some(LocalBinding {
                    local: binding.local,
                    ty: binding.ty.clone(),
                    mutable: binding.mutable,
                });
            }
        }
        None
    }

    fn bind(&mut self, name: &str, local: LocalId, ty: MirTy, mutable: bool) {
        if name == "_" || name.is_empty() {
            return;
        }
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), LocalBinding { local, ty, mutable });
        }
        if let Some(declared) = self.scope_locals.last_mut()
            && !declared.contains(&local)
        {
            declared.push(local);
        }
    }

    /// Track an owned temporary (a receiver copy) for scope-exit drops.
    /// The source binding was already marked moved when the copy was
    /// taken, so the temp is the sole owner and drops exactly once.
    fn track_owned_temp(&mut self, local: LocalId) {
        if let Some(declared) = self.scope_locals.last_mut()
            && !declared.contains(&local)
        {
            declared.push(local);
        }
    }
}

impl<'g> Lowerer<'g> {
    fn lower_program(&mut self) -> Program {
        let mut program = Program {
            adts: self.convert_adts(),
            functions: Vec::new(),
            entry: None,
            vtables: Vec::new(),
            poll_infos: Default::default(),
        };
        // Seed one instance for every non-generic function that has a body.
        // Generic functions are instantiated on demand from call sites and
        // get appended while this loop runs.
        for index in 0..self.checker.fns.len() {
            if self.checker.fn_is_generic(index) {
                continue;
            }
            let (module, node) = (self.checker.fns[index].module, self.checker.fns[index].node);
            let tree = self.checker.tree_of(module);
            if syntax::first_child_of_kind(tree, node, NodeKind::Block).is_none()
                && !self.checker.fns[index].is_extern
            {
                continue;
            }
            if self.checker.fns[index].intrinsic {
                continue;
            }
            let slot = self.functions.len();
            self.fn_map.insert(index, slot);
            self.functions.push(None);
            self.instances.push(Instance {
                fn_id: index,
                subst: Vec::new(),
                closure: None,
                thunk: None,
            });
        }
        // `main -> Result<(), E>`: force-instantiate `E`'s
        // `Error::message` so the entry wrapper can call it on `Err`.
        self.force_entry_message_instance();
        let mut cursor = 0;
        loop {
            while cursor < self.functions.len() {
                let instance = self.instances[cursor].clone();
                let func = match &instance.closure {
                    Some(info) => self.lower_closure_instance(info),
                    None if instance.thunk.is_some() => {
                        self.lower_thunk_instance(instance.thunk.unwrap())
                    }
                    None if self.is_cached_body(instance.fn_id) => {
                        self.lower_cached_stub(instance.fn_id, &instance.subst)
                    }
                    None => self.lower_function_instance(instance.fn_id, &instance.subst),
                };
                self.functions[cursor] = Some(func);
                cursor += 1;
            }
            // Drop methods instantiate lazily like other trait
            // methods, but nothing calls them — force-instantiate
            // for every ADT type used by a lowered local.
            if !self.force_drop_instances() {
                break;
            }
        }
        program.functions = self
            .functions
            .drain(..)
            .map(|slot| slot.expect("filled"))
            .collect();
        program.vtables = std::mem::take(&mut self.vtables);
        program.entry = self
            .checker
            .fns
            .iter()
            .position(|def| def.name == "main" && def.module == self.graph.root && !def.is_method)
            .and_then(|id| self.fn_map.get(&id).copied());
        // Stage-2a elision: flip `checked` off at sites the interval
        // analysis proves cannot overflow (sound by construction;
        // unproven sites keep their panic checks).
        crate::ranges::elide_proven_overflow(&mut program);
        program
    }

    /// Canonical key for an instantiation.
    fn instance_key(fn_id: usize, subst: &[MirTy]) -> String {
        let args: Vec<String> = subst.iter().map(|ty| ty.to_string()).collect();
        format!("{fn_id}|{}", args.join(","))
    }

    /// The slot for `fn_id` instantiated at `subst`, creating (and queuing
    /// for lowering) a new instance when this tuple has not been seen.
    fn instance_for(&mut self, fn_id: usize, subst: Vec<MirTy>) -> usize {
        // Growing instantiations (`grow(wrap(x))` recursing as
        // `Wrap<Wrap<…>>`) must stop by depth, not by count: type
        // formatting/cloning below recurses over nesting depth and
        // would overflow the stack long before the instance cap.
        // Check depth iteratively before anything formats `subst`.
        if subst
            .iter()
            .any(|ty| ty_depth_exceeds(ty, MAX_INSTANCE_TYPE_DEPTH))
        {
            if self.overflow.is_none() {
                let def = &self.checker.fns[fn_id];
                let span = self.checker.tree_of(def.module).span(def.node);
                let message = format!(
                    "monomorphization exceeded the type-nesting limit ({}); the instantiation of `{}` does not terminate",
                    MAX_INSTANCE_TYPE_DEPTH, def.name
                );
                self.overflow = Some(
                    Diagnostic::error("E3010", message, span)
                        .with_primary_label("instantiation limit reached"),
                );
            }
            return 0;
        }
        let key = Self::instance_key(fn_id, &subst);
        if let Some(slot) = self.instance_keys.get(&key) {
            return *slot;
        }
        if self.functions.len() >= self.max_instances {
            if self.overflow.is_none() {
                let def = &self.checker.fns[fn_id];
                let span = self.checker.tree_of(def.module).span(def.node);
                let message = format!(
                    "monomorphization exceeded {} instances; the instantiation of `{}` at <{}> does not terminate",
                    self.max_instances,
                    def.name,
                    subst
                        .iter()
                        .map(|ty| ty.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                self.overflow = Some(
                    Diagnostic::error("E3010", message, span)
                        .with_primary_label("instantiation limit reached"),
                );
            }
            return 0;
        }
        let slot = self.functions.len();
        self.instance_keys.insert(key, slot);
        self.functions.push(None);
        self.instances.push(Instance {
            fn_id,
            subst,
            closure: None,
            thunk: None,
        });
        slot
    }

    /// Reserve a slot for a fn-item thunk instance forwarding to
    /// the plain function at `target`.
    fn instance_for_thunk(&mut self, target: usize) -> usize {
        let key = format!("thunk|{target}");
        if let Some(slot) = self.instance_keys.get(&key) {
            return *slot;
        }
        let slot = self.functions.len();
        self.instance_keys.insert(key, slot);
        self.functions.push(None);
        self.instances.push(Instance {
            fn_id: usize::MAX,
            subst: Vec::new(),
            closure: None,
            thunk: Some(target),
        });
        slot
    }

    /// Build the thunk body: `($closure, args...) -> target(args...)`.
    /// The target was instantiated (and thus lowered) before this
    /// slot because `instance_for` ran first.
    fn lower_thunk_instance(&mut self, target: usize) -> Function {
        let target_fn = self.functions[target]
            .clone()
            .expect("thunk target lowered before thunk");
        let span = target_fn.span;
        let mut params = vec![Param {
            local: LocalId(0),
            name: "$closure".to_string(),
            ty: MirTy::RawPtr {
                mutable: false,
                inner: Box::new(MirTy::Unit),
            },
            kind: ParamKind::Normal,
        }];
        for (index, param) in target_fn.params.iter().enumerate() {
            params.push(Param {
                local: LocalId(index as u32 + 1),
                name: param.name.clone(),
                ty: param.ty.clone(),
                kind: param.kind.clone(),
            });
        }
        let mut locals: Vec<LocalDef> = params
            .iter()
            .map(|param| LocalDef {
                id: param.local,
                name: param.name.clone(),
                ty: param.ty.clone(),
                mutable: false,
                span,
            })
            .collect();
        let ret_local = LocalId(locals.len() as u32);
        locals.push(LocalDef {
            id: ret_local,
            name: String::new(),
            ty: target_fn.ret.clone(),
            mutable: false,
            span,
        });
        let arg_locals: Vec<LocalId> = target_fn
            .params
            .iter()
            .enumerate()
            .map(|(index, _)| LocalId(index as u32 + 1))
            .collect();
        Function {
            name: format!("{}$fnthunk{}", target_fn.name, target),
            symbol: format!("{}$fnthunk{}", target_fn.symbol, target),
            params,
            ret: target_fn.ret.clone(),
            locals,
            blocks: vec![BasicBlock {
                id: BlockId(0),
                stmts: vec![Stmt::Assign {
                    place: Place::Local(ret_local),
                    value: Rvalue::Call {
                        callee: Callee::Fn(target),
                        args: arg_locals,
                        ty: target_fn.ret.clone(),
                    },
                    span,
                }],
                terminator: Some(Terminator::Return(Some(ret_local))),
            }],
            entry: BlockId(0),
            self_adt: None,
            span,
            is_extern: false,
        }
    }

    /// Reserve a slot for a lambda-lifted closure instance.
    fn instance_for_closure(&mut self, info: ClosureInfo) -> usize {
        let slot = self.functions.len();
        self.functions.push(None);
        self.instances.push(Instance {
            fn_id: usize::MAX,
            subst: Vec::new(),
            closure: Some(info),
            thunk: None,
        });
        slot
    }
    /// returns `Result<(), E>` and `E` implements `Error` via a trait
    /// impl (builtin scalar/string errors need no instance).
    /// Force-instantiate `Drop::drop` for every ADT type appearing
    /// in a lowered local/parameter that has a Drop impl. Returns
    /// true when new instances were queued.
    fn force_drop_instances(&mut self) -> bool {
        fn collect_adts(
            ty: &MirTy,
            seen: &mut std::collections::HashSet<MirTy>,
            out: &mut Vec<MirTy>,
        ) {
            match ty {
                MirTy::Adt { .. } => {
                    // Hash membership (not linear `contains`): deep
                    // types make equality scans cubic over instances.
                    if seen.insert(ty.clone()) {
                        out.push(ty.clone());
                        if let MirTy::Adt { args, .. } = ty {
                            for arg in args {
                                collect_adts(arg, seen, out);
                            }
                        }
                    }
                }
                MirTy::Ref { inner, .. } | MirTy::RawPtr { inner, .. } => {
                    collect_adts(inner, seen, out)
                }
                MirTy::Tuple(elems) => {
                    for elem in elems {
                        collect_adts(elem, seen, out);
                    }
                }
                MirTy::Array(elem, _) | MirTy::Slice(elem) => collect_adts(elem, seen, out),
                MirTy::Fn(params, ret) => {
                    for param in params {
                        collect_adts(param, seen, out);
                    }
                    collect_adts(ret, seen, out);
                }
                _ => {}
            }
        }
        let mut tys: Vec<MirTy> = Vec::new();
        let mut seen: std::collections::HashSet<MirTy> = std::collections::HashSet::new();
        for slot in self.functions.iter().flatten() {
            for local in &slot.locals {
                collect_adts(&local.ty, &mut seen, &mut tys);
            }
            collect_adts(&slot.ret, &mut seen, &mut tys);
        }
        let mut added = false;
        for ty in tys {
            let Some((fn_id, trait_impl)) = self.resolve_operator(&ty, "Drop", "drop") else {
                continue;
            };
            if self.fn_map.contains_key(&fn_id) {
                continue;
            }
            let is_default = trait_impl
                .map(|index| !self.checker.trait_impls[index].methods.contains_key("drop"))
                .unwrap_or(false);
            if is_default {
                continue;
            }
            let sig = self.checker.fns[fn_id].sig.clone();
            let before = self.functions.len();
            if self.checker.fn_is_generic(fn_id) {
                let templates: Vec<(zyl_sema::check::ParamKind, TyId)> = sig
                    .params
                    .iter()
                    .map(|param| (param.kind, param.ty))
                    .collect();
                let _ =
                    self.instantiate_call(fn_id, &templates, sig.ret, &[], Some(&ty), true, None);
            } else {
                let slot = self.functions.len();
                self.fn_map.insert(fn_id, slot);
                self.functions.push(None);
                self.instances.push(Instance {
                    fn_id,
                    subst: Vec::new(),
                    closure: None,
                    thunk: None,
                });
            }
            added |= self.functions.len() > before;
        }
        added
    }

    fn force_entry_message_instance(&mut self) {
        let Some(main_id) =
            self.checker.fns.iter().position(|def| {
                def.name == "main" && def.module == self.graph.root && !def.is_method
            })
        else {
            return;
        };
        let ret_id = self.checker.fns[main_id].sig.ret;
        let err_ty_id = match self.checker.interner.get(ret_id).clone() {
            SemaTy::Adt(id, args)
                if self.checker.adts[id.0 as usize].name == "Result" && args.len() == 2 =>
            {
                args[1]
            }
            _ => return,
        };
        let err_mir = self.mir_ty(err_ty_id);
        if !matches!(err_mir, MirTy::Adt { .. }) {
            return;
        }
        let Some((fn_id, trait_impl)) = self.resolve_operator(&err_mir, "Error", "message") else {
            return;
        };
        if self.fn_map.contains_key(&fn_id) {
            return;
        }
        let sig = self.checker.fns[fn_id].sig.clone();
        let is_default = trait_impl
            .map(|index| {
                !self.checker.trait_impls[index]
                    .methods
                    .contains_key("message")
            })
            .unwrap_or(false);
        if is_default {
            let _ =
                self.instantiate_default_method(fn_id, trait_impl.unwrap(), &err_mir, &sig, &[]);
        } else if self.checker.fn_is_generic(fn_id) {
            let templates: Vec<(zyl_sema::check::ParamKind, TyId)> = sig
                .params
                .iter()
                .map(|param| (param.kind, param.ty))
                .collect();
            let _ =
                self.instantiate_call(fn_id, &templates, sig.ret, &[], Some(&err_mir), true, None);
        }
    }

    /// Infer a call's type arguments by unifying the callee's parameter
    /// templates with the actual argument types, then return the slot.
    /// `recv` seeds the owner parameters for method calls.
    #[allow(clippy::too_many_arguments)]
    fn instantiate_call(
        &mut self,
        fn_id: usize,
        params: &[(zyl_sema::check::ParamKind, TyId)],
        ret: TyId,
        arg_tys: &[MirTy],
        recv: Option<&MirTy>,
        skip_self: bool,
        expected_ret: Option<&MirTy>,
    ) -> Option<(usize, MirTy)> {
        let arity = params.len();
        if arity != arg_tys.len() + usize::from(skip_self) {
            return None;
        }
        // Actuals from a generic caller instance can still carry
        // the caller's `Param` types (arg temps are typed from
        // unsubstituted templates); resolve them through the
        // caller's substitution first so nested generic calls bind
        // concrete types instead of leaking `Param` into instances.
        let subst_arg_tys: Vec<MirTy> = if self.subst.is_empty() {
            arg_tys.to_vec()
        } else {
            arg_tys
                .iter()
                .map(|ty| ty.substitute(&self.subst))
                .collect()
        };
        let arg_tys: &[MirTy] = &subst_arg_tys;
        let subst_recv: Option<MirTy> = recv.map(|ty| {
            if self.subst.is_empty() {
                ty.clone()
            } else {
                ty.substitute(&self.subst)
            }
        });
        let recv = subst_recv.as_ref();
        let mut bindings: HashMap<u32, MirTy> = HashMap::new();
        if skip_self {
            let (_, self_ty) = params.first()?;
            let formal = self.mir_ty_template(*self_ty).deref_ref().clone();
            let actual = recv?.deref_ref().clone();
            unify_mir(&formal, &actual, &mut bindings);
        }
        for ((_, param_ty), arg_ty) in params.iter().skip(usize::from(skip_self)).zip(arg_tys) {
            let formal = self.mir_ty_template(*param_ty);
            unify_mir(&formal, arg_ty, &mut bindings);
        }
        // The caller's expected type (e.g. a `let x: Set<int> =`
        // annotation) fills parameters no argument pinned down —
        // `Set::new()` has no arguments to unify against.
        if let Some(expected) = expected_ret {
            let formal = self.mir_ty_template(ret);
            unify_mir(&formal, expected, &mut bindings);
        }
        let count = self.checker.fn_scope_names(fn_id).len();
        let subst: Vec<MirTy> = (0..count)
            .map(|index| {
                bindings
                    .get(&(index as u32))
                    .cloned()
                    .unwrap_or(MirTy::Error)
            })
            .collect();
        let ret_ty = self.resolve_mir_projection(&self.mir_ty_template(ret).substitute(&subst));
        let slot = self.instance_for(fn_id, subst);
        Some((slot, ret_ty))
    }

    /// Strict structural match of a type template against a concrete type,
    /// binding `MirTy::Param` indices. Unlike [`unify_mir`], a mismatch in
    /// a concrete position fails, so impl self-types only match the types
    /// they were written for.
    fn mir_match(
        &self,
        formal: &MirTy,
        actual: &MirTy,
        bindings: &mut HashMap<u32, MirTy>,
    ) -> bool {
        match (formal, actual) {
            (MirTy::Param(index), _) => {
                if actual.is_error() {
                    return false;
                }
                match bindings.get(index) {
                    Some(existing) => existing == actual,
                    None => {
                        bindings.insert(*index, actual.clone());
                        true
                    }
                }
            }
            (MirTy::Tuple(formals), MirTy::Tuple(actuals)) => {
                formals.len() == actuals.len()
                    && formals
                        .iter()
                        .zip(actuals.iter())
                        .all(|(f, a)| self.mir_match(f, a, bindings))
            }
            (MirTy::Array(f, fcount), MirTy::Array(a, acount)) if fcount == acount => {
                self.mir_match(f, a, bindings)
            }
            (MirTy::Slice(f), MirTy::Slice(a)) => self.mir_match(f, a, bindings),
            (MirTy::Ref { inner: f, .. }, MirTy::Ref { inner: a, .. })
            | (MirTy::RawPtr { inner: f, .. }, MirTy::RawPtr { inner: a, .. }) => {
                self.mir_match(f, a, bindings)
            }
            (
                MirTy::Adt {
                    id: f_id,
                    args: f_args,
                    ..
                },
                MirTy::Adt {
                    id: a_id,
                    args: a_args,
                    ..
                },
            ) => {
                f_id == a_id
                    && f_args.len() == a_args.len()
                    && f_args
                        .iter()
                        .zip(a_args.iter())
                        .all(|(f, a)| self.mir_match(f, a, bindings))
            }
            (MirTy::Fn(f_params, f_ret), MirTy::Fn(a_params, a_ret)) => {
                f_params.len() == a_params.len()
                    && f_params
                        .iter()
                        .zip(a_params.iter())
                        .all(|(f, a)| self.mir_match(f, a, bindings))
                    && self.mir_match(f_ret, a_ret, bindings)
            }
            (formal, actual) => formal == actual,
        }
    }

    /// Bindings of an impl's own parameters against a concrete receiver;
    /// `None` when the impl does not cover this receiver.
    fn impl_bindings(&self, imp: &zyl_sema::check::TraitImpl, recv: &MirTy) -> Option<Vec<MirTy>> {
        let template = self.mir_ty_template(imp.self_ty);
        let mut bindings: HashMap<u32, MirTy> = HashMap::new();
        if !self.mir_match(&template, recv.deref_ref(), &mut bindings) {
            return None;
        }
        let mut subst = Vec::with_capacity(imp.generic_params.len());
        for index in 0..imp.generic_params.len() {
            subst.push(bindings.get(&(index as u32))?.clone());
        }
        Some(subst)
    }

    /// Resolve a method call in MIR: inherent methods first, then trait
    /// impls for the receiver type (the impl's own method, or the trait's
    /// default when the impl does not override it).
    /// Returns `(fn_id, trait_impl_index)`; the index is `None` for
    /// inherent methods.
    fn resolve_call_method(
        &mut self,
        recv_ty: &MirTy,
        name: &str,
    ) -> Option<(usize, Option<usize>)> {
        // Inherent methods exist only on ADTs; trait impls can target
        // anything (including primitives: `impl Hash for int`).
        if let Some((adt, _)) = recv_ty.deref_ref().adt()
            && let Some(methods) = self.checker.inherent_methods.get(&adt).cloned()
        {
            for fn_id in methods {
                if self.checker.fns[fn_id].name == name {
                    return Some((fn_id, None));
                }
            }
        }
        for index in 0..self.checker.trait_impls.len() {
            let imp = self.checker.trait_impls[index].clone();
            if self.impl_bindings(&imp, recv_ty).is_none() {
                continue;
            }
            if let Some(fn_id) = imp.methods.get(name).copied() {
                return Some((fn_id, Some(index)));
            }
            if let Some(fn_id) = self.checker.trait_method_named(imp.trait_id, name)
                && self.checker.trait_method_has_default(fn_id)
            {
                return Some((fn_id, Some(index)));
            }
        }
        None
    }

    /// Instantiate a trait default method for one impl: `Self` is the
    /// receiver type, the trait's parameters come from the impl's trait
    /// arguments (substituted with the impl's own bindings), and any
    /// method-local parameters unify against the actual arguments.
    fn instantiate_default_method(
        &mut self,
        fn_id: usize,
        trait_impl: usize,
        recv_actual: &MirTy,
        sig: &zyl_sema::check::FnSig,
        arg_tys: &[MirTy],
    ) -> Option<(usize, MirTy)> {
        let imp = self.checker.trait_impls[trait_impl].clone();
        let impl_subst = self.impl_bindings(&imp, recv_actual)?;
        let mut bindings: HashMap<u32, MirTy> = HashMap::new();
        bindings.insert(0, recv_actual.clone());
        for (index, arg) in imp.trait_args.iter().enumerate() {
            let converted = self.mir_ty_template(*arg).substitute(&impl_subst);
            bindings.insert(index as u32 + 1, converted);
        }
        // The receiver itself, then the ordinary arguments.
        if let Some(self_param) = sig.params.first() {
            let formal = self.mir_ty_template(self_param.ty).deref_ref().clone();
            unify_mir(&formal, recv_actual.deref_ref(), &mut bindings);
        }
        let normal: Vec<MirTy> = sig
            .params
            .iter()
            .filter(|param| param.kind == zyl_sema::check::ParamKind::Normal)
            .map(|param| self.mir_ty_template(param.ty))
            .collect();
        if normal.len() != arg_tys.len() {
            return None;
        }
        for (formal, actual) in normal.iter().zip(arg_tys.iter()) {
            unify_mir(formal, actual, &mut bindings);
        }
        let count = self.checker.fn_scope_names(fn_id).len();
        let subst: Vec<MirTy> = (0..count)
            .map(|index| {
                bindings
                    .get(&(index as u32))
                    .cloned()
                    .unwrap_or(MirTy::Error)
            })
            .collect();
        let ret_ty = self.resolve_mir_projection(&self.mir_ty_template(sig.ret).substitute(&subst));
        let slot = self.instance_for(fn_id, subst);
        Some((slot, ret_ty))
    }

    /// The vtable index for `(trait_id, concrete)`, building the table on
    /// first use. Slots follow `Checker::dyn_slots` order; each slot is
    /// resolved exactly like a static method call on the concrete type.
    fn vtable_for(&mut self, trait_id: TraitId, concrete: &MirTy) -> usize {
        let key = format!("{}|{concrete}", trait_id.0);
        if let Some(index) = self.vtable_keys.get(&key) {
            return *index;
        }
        let slot_decls = self.checker.dyn_slots(trait_id);
        let mut slots: Vec<usize> = Vec::new();
        for decl_id in slot_decls {
            let name = self.checker.fns[decl_id].name.clone();
            let slot = self
                .resolve_call_method(concrete, &name)
                .and_then(|(fn_id, trait_impl)| {
                    self.slot_for_method(fn_id, trait_impl, concrete, &name)
                })
                .unwrap_or(0);
            slots.push(slot);
        }
        let drop_fn = self
            .resolve_call_method(concrete, "drop")
            .and_then(|(fn_id, trait_impl)| {
                // Only the prelude `Drop::drop(&mut self)` shape can be
                // called through a header slot with just the data
                // pointer; an inherent by-value `drop(self)` keeps the
                // plain-value path only.
                let self_mut = self.checker.fns[fn_id]
                    .sig
                    .params
                    .first()
                    .map(|param| param.kind == zyl_sema::check::ParamKind::SelfMutRef)
                    .unwrap_or(false);
                if self_mut {
                    self.slot_for_method(fn_id, trait_impl, concrete, "drop")
                } else {
                    None
                }
            });
        let index = self.vtables.len();
        self.vtables.push(VTableDef {
            trait_id,
            trait_name: self.checker.trait_name(trait_id).to_string(),
            self_ty: concrete.clone(),
            slots,
            drop_fn,
        });
        self.vtable_keys.insert(key, index);
        index
    }

    /// Instance slot for one concrete method implementation (impl method
    /// or trait default) at receiver type `concrete`.
    fn slot_for_method(
        &mut self,
        fn_id: usize,
        trait_impl: Option<usize>,
        concrete: &MirTy,
        name: &str,
    ) -> Option<usize> {
        let sig = self.checker.fns[fn_id].sig.clone();
        let is_default = trait_impl
            .map(|index| !self.checker.trait_impls[index].methods.contains_key(name))
            .unwrap_or(false);
        if is_default {
            let imp_index = trait_impl?;
            let imp = self.checker.trait_impls[imp_index].clone();
            let impl_subst = self.impl_bindings(&imp, concrete)?;
            // Expected argument types for the default: trait-scope
            // templates with Self/trait args substituted.
            let mut seed: Vec<MirTy> = vec![concrete.clone()];
            for arg in &imp.trait_args {
                seed.push(self.mir_ty_template(*arg).substitute(&impl_subst));
            }
            let arg_tys: Vec<MirTy> = sig
                .params
                .iter()
                .filter(|param| param.kind == zyl_sema::check::ParamKind::Normal)
                .map(|param| {
                    let converted = self.mir_ty_template(param.ty).substitute(&seed);
                    self.resolve_mir_projection(&converted)
                })
                .collect();
            self.instantiate_default_method(fn_id, imp_index, concrete, &sig, &arg_tys)
                .map(|(slot, _)| slot)
        } else if self.checker.fn_is_generic(fn_id) {
            let templates: Vec<(zyl_sema::check::ParamKind, TyId)> = sig
                .params
                .iter()
                .map(|param| (param.kind, param.ty))
                .collect();
            let imp_subst = trait_impl.and_then(|index| {
                self.impl_bindings(&self.checker.trait_impls[index].clone(), concrete)
            });
            let arg_tys: Vec<MirTy> = sig
                .params
                .iter()
                .filter(|param| param.kind == zyl_sema::check::ParamKind::Normal)
                .map(|param| {
                    let converted = self.mir_ty_template(param.ty);
                    match &imp_subst {
                        Some(subst) => {
                            let substituted = converted.substitute(subst);
                            self.resolve_mir_projection(&substituted)
                        }
                        None => converted,
                    }
                })
                .collect();
            self.instantiate_call(
                fn_id,
                &templates,
                sig.ret,
                &arg_tys,
                Some(concrete),
                true,
                None,
            )
            .map(|(slot, _)| slot)
        } else {
            self.fn_map.get(&fn_id).copied()
        }
    }

    fn convert_adts(&mut self) -> Vec<AdtDef> {
        let mut out = Vec::new();
        for (index, def) in self.checker.adts.clone().iter().enumerate() {
            let module_path: Vec<String> = def
                .module
                .map(|module| self.graph.module(module).path.clone())
                .unwrap_or_default();
            let mut fields: Vec<FieldDef> = def
                .fields
                .iter()
                .map(|field| self.convert_field(field))
                .collect();
            if def.prelude && def.name == "Range" && fields.is_empty() {
                fields = vec![
                    FieldDef {
                        name: "start".to_string(),
                        ty: MirTy::Error,
                        payload: Some(PayloadTy::Generic(0)),
                    },
                    FieldDef {
                        name: "end".to_string(),
                        ty: MirTy::Error,
                        payload: Some(PayloadTy::Generic(0)),
                    },
                ];
            }
            let variants: Vec<VariantDef> = def
                .variants
                .iter()
                .map(|variant| VariantDef {
                    name: variant.name.clone(),
                    fields: variant
                        .fields
                        .iter()
                        .map(|field| self.convert_field(field))
                        .collect(),
                })
                .collect();
            out.push(AdtDef {
                id: AdtId(index as u32),
                name: def.name.clone(),
                module_path,
                kind: match def.kind {
                    SemaAdtKind::Struct => AdtKind::Struct,
                    SemaAdtKind::Enum => AdtKind::Enum,
                    SemaAdtKind::Opaque => AdtKind::Opaque,
                },
                generic_params: def.generic_params,
                prelude: def.prelude,
                fields,
                variants,
            });
        }
        out
    }

    fn convert_field(&mut self, field: &zyl_sema::check::FieldDef) -> FieldDef {
        // Field types are templates: they may mention the ADT's parameters.
        let template = self.mir_ty_template(field.ty);
        let payload = match &field.payload {
            Some(SemaPayload::Generic(index)) => Some(PayloadTy::Generic(*index)),
            Some(SemaPayload::Concrete(ty)) => {
                let converted = self.mir_ty_template(*ty);
                Some(match converted {
                    // A field that *is* the parameter uses the index form
                    // so prelude-style instantiation sees it directly.
                    MirTy::Param(index) => PayloadTy::Generic(index as usize),
                    other => PayloadTy::Concrete(other),
                })
            }
            None => Some(PayloadTy::Concrete(template.clone())),
        };
        FieldDef {
            name: field.name.clone(),
            ty: template,
            payload,
        }
    }

    fn mir_ty(&mut self, id: TyId) -> MirTy {
        if let SemaTy::Param(index) = self.checker.interner.get(id) {
            return self
                .subst
                .get(*index as usize)
                .cloned()
                .unwrap_or(MirTy::Error);
        }
        match self.checker.interner.get(id).clone() {
            SemaTy::Bool => MirTy::Bool,
            SemaTy::Int => MirTy::Int,
            SemaTy::I8 => MirTy::I8,
            SemaTy::I16 => MirTy::I16,
            SemaTy::I32 => MirTy::I32,
            SemaTy::I128 => MirTy::I128,
            SemaTy::U8 => MirTy::U8,
            SemaTy::U16 => MirTy::U16,
            SemaTy::U32 => MirTy::U32,
            SemaTy::U64 => MirTy::U64,
            SemaTy::U128 => MirTy::U128,
            SemaTy::Float => MirTy::Float,
            SemaTy::F32 => MirTy::F32,
            SemaTy::Char => MirTy::Char,
            SemaTy::Str => MirTy::Str,
            SemaTy::String => MirTy::String,
            SemaTy::Unit => MirTy::Unit,
            SemaTy::Never => MirTy::Never,
            SemaTy::Error => MirTy::Error,
            SemaTy::Projection {
                base,
                trait_id,
                assoc,
            } => {
                let base = self.mir_ty(base);
                self.resolve_mir_projection(&MirTy::Projection {
                    base: Box::new(base),
                    trait_id,
                    assoc,
                })
            }
            SemaTy::Tuple(elems) => {
                MirTy::Tuple(elems.iter().map(|elem| self.mir_ty(*elem)).collect())
            }
            SemaTy::Array(elem, count) => MirTy::Array(Box::new(self.mir_ty(elem)), count),
            SemaTy::Slice(elem) => MirTy::Slice(Box::new(self.mir_ty(elem))),
            SemaTy::Ref { mutable, inner } => {
                // `&dyn Trait` *is* the fat pointer in MIR (no extra layer).
                let inner_ty = self.mir_ty(inner);
                if matches!(inner_ty, MirTy::Dyn { .. }) {
                    inner_ty
                } else {
                    MirTy::Ref {
                        mutable,
                        inner: Box::new(inner_ty),
                    }
                }
            }
            SemaTy::RawPtr { mutable, inner } => MirTy::RawPtr {
                mutable,
                inner: Box::new(self.mir_ty(inner)),
            },
            SemaTy::Adt(adt, args) => {
                let rendered_args: Vec<MirTy> = args.iter().map(|arg| self.mir_ty(*arg)).collect();
                let name = self.checker.adt_name(adt).to_string();
                MirTy::Adt {
                    id: adt,
                    name,
                    args: rendered_args,
                }
            }
            SemaTy::Fn(params, ret) => {
                let rendered_params: Vec<MirTy> =
                    params.iter().map(|param| self.mir_ty(*param)).collect();
                MirTy::Fn(rendered_params, Box::new(self.mir_ty(ret)))
            }
            SemaTy::Dyn(trait_id, args) => MirTy::Dyn {
                trait_id,
                name: self.checker.trait_name(trait_id).to_string(),
                args: args.iter().map(|arg| self.mir_ty(*arg)).collect(),
            },
            // Handled by the subst lookup above.
            SemaTy::Param(_) => MirTy::Error,
        }
    }

    /// Resolve a type annotation that appears inside the body of the
    /// function currently being lowered. [`resolve_ty`] looks type
    /// parameter names up in `checker.type_param_scope`, which sema
    /// leaves at whatever it last checked; resolving `let x:
    /// Option<Entry<K, V>>` in a generic impl method would otherwise
    /// turn `K`/`V` into `Error` (MIR carries `Option<Entry<_, _>>`
    /// into codegen while the signature is concrete). Set the
    /// enclosing function's scope (owner impl params then its own)
    /// for the call and restore it afterwards.
    fn resolve_body_ty(&mut self, module: ModuleId, node: NodeId) -> TyId {
        let scope = self
            .current_fn
            .map(|fn_id| self.checker.fn_scope_names(fn_id))
            .unwrap_or_default();
        let saved = std::mem::replace(&mut self.checker.type_param_scope, scope);
        let ty = self.checker.resolve_ty(module, node, false);
        self.checker.type_param_scope = saved;
        ty
    }

    fn symbol_for(&self, fn_id: usize) -> String {
        let def = &self.checker.fns[fn_id];
        // A foreign declaration links under its plain C name.
        if def.is_extern {
            return def.name.clone();
        }
        // The entry wrapper (`zyl_main`, generated by codegen) calls this
        // symbol; it is never `zyl_main` itself.
        let mut parts = vec!["crate".to_string()];
        parts.extend(self.graph.module(def.module).path.iter().cloned());
        if let Some(adt) = def.self_adt {
            parts.push(self.checker.adt_name(adt).to_string());
        }
        parts.push(def.name.clone());
        let mut symbol = parts.join(".");
        if !self.subst.is_empty() {
            // Deterministic instantiation suffix: distinct tuples get
            // distinct symbols, identical tuples share one.
            let args: Vec<String> = self
                .subst
                .iter()
                .map(|ty| mangle_type(&ty.to_string()))
                .collect();
            symbol.push_str("__");
            symbol.push_str(&args.join("_"));
        }
        symbol
    }

    fn lower_function_instance(&mut self, fn_id: usize, subst: &[MirTy]) -> Function {
        let saved = std::mem::replace(&mut self.subst, subst.to_vec());
        let function = self.lower_function_body(fn_id);
        self.subst = saved;
        function
    }

    /// Whether `fn_id`'s body is in the incremental clean set.
    fn is_cached_body(&self, fn_id: usize) -> bool {
        let Some(filter) = &self.body_filter else {
            return false;
        };
        let def = &self.checker.fns[fn_id];
        zyl_parser::fn_body_pair(
            self.checker.tree_of(def.module),
            self.checker.source_of(def.module),
            def.node,
        )
        .is_some_and(|pair| filter.contains(&pair))
    }

    /// Signature-only MIR for a body the previous clean check verified.
    /// The check path only borrow-checks mismatching bodies, so a stub
    /// is never code-generated; it exists so call sites keep valid
    /// function indices.
    fn lower_cached_stub(&mut self, fn_id: usize, subst: &[MirTy]) -> Function {
        let saved = std::mem::replace(&mut self.subst, subst.to_vec());
        let (module, self_adt, name_span) = {
            let def = &self.checker.fns[fn_id];
            (def.module, def.self_adt, def.name_span)
        };
        let sig = self.checker.fns[fn_id].sig.clone();
        let ret = self.mir_ty(sig.ret);
        let mut params = Vec::new();
        for param in &sig.params {
            let ty = self.mir_ty(param.ty);
            let kind = match param.kind {
                zyl_sema::check::ParamKind::Normal => ParamKind::Normal,
                zyl_sema::check::ParamKind::SelfValue => ParamKind::SelfValue,
                zyl_sema::check::ParamKind::SelfRef => ParamKind::SelfRef,
                zyl_sema::check::ParamKind::SelfMutRef => ParamKind::SelfMutRef,
            };
            params.push(Param {
                local: LocalId(0),
                name: param.name.clone(),
                ty,
                kind,
            });
        }
        let _ = module;
        let function = Function {
            name: self.checker.fns[fn_id].name.clone(),
            symbol: self.symbol_for(fn_id),
            params,
            ret,
            locals: Vec::new(),
            blocks: Vec::new(),
            entry: BlockId(0),
            self_adt,
            span: name_span,
            is_extern: false,
        };
        self.subst = saved;
        function
    }

    /// Lambda-lift a closure literal: build a synthetic function with
    /// captured bindings as leading parameters, queue it, and emit a
    /// `MakeClosure` producing the heap closure object.
    fn lower_closure_expr(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        expected: Option<MirTy>,
        span: Span,
    ) -> LocalId {
        let tree = self.tree(module);
        let source = self.source(module);
        let expected_fn = match &expected {
            Some(MirTy::Fn(params, ret)) => Some((params.clone(), (**ret).clone())),
            _ => None,
        };
        // Sema recorded the inferred signature for this literal.
        let sig_fn = self.checker.closure_tys.get(&node).map(|ty_id| {
            match self.checker.interner.get(*ty_id).clone() {
                zyl_sema::ty::Ty::Fn(params, ret) => (
                    params
                        .iter()
                        .map(|p| self.mir_ty_template(*p))
                        .collect::<Vec<_>>(),
                    self.mir_ty_template(ret),
                ),
                _ => (Vec::new(), MirTy::Error),
            }
        });
        // Parameters: name / pattern / annotation per Param node.
        let mut param_infos: Vec<(String, MirTy, Option<NodeId>)> = Vec::new();
        let mut bound_here: std::collections::HashSet<String> = std::collections::HashSet::new();
        if let Some(list) = syntax::first_child_of_kind(tree, node, NodeKind::ParamList) {
            for (index, param) in syntax::child_nodes_of_kind(tree, list, NodeKind::Param)
                .into_iter()
                .enumerate()
            {
                let mut annotation: Option<MirTy> = None;
                let mut pattern: Option<NodeId> = None;
                let mut after_colon = false;
                for element in syntax::sig_children(tree, param) {
                    match element {
                        Element::Token(t) if tree.token(t).kind == TokenKind::Colon => {
                            after_colon = true;
                        }
                        Element::Node(child) => {
                            if after_colon && zyl_sema::check::is_type_kind(tree.kind(child)) {
                                self.checker.current_module = module;
                                let ty_id = self.resolve_body_ty(module, child);
                                self.checker.current_module = self.graph.root;
                                annotation = Some(self.mir_ty(ty_id));
                            } else if pattern.is_none() {
                                pattern = Some(child);
                            }
                        }
                        _ => {}
                    }
                }
                let expected_param = sig_fn
                    .as_ref()
                    .and_then(|(params, _)| params.get(index).cloned())
                    .or_else(|| {
                        expected_fn
                            .as_ref()
                            .and_then(|(params, _)| params.get(index).cloned())
                    });
                let ty = annotation.or(expected_param).unwrap_or(MirTy::Error);
                // Simple binding pattern (`x`) becomes a named param;
                // anything richer stays a pattern parameter.
                let simple_name = pattern.and_then(|p| {
                    if tree.kind(p) == NodeKind::BindingPattern
                        && syntax::child_nodes(tree, p).is_empty()
                    {
                        first_ident_token(tree, source, p).map(|(name, _)| name)
                    } else {
                        None
                    }
                });
                if let Some(name) = &simple_name {
                    bound_here.insert(name.clone());
                    param_infos.push((name.clone(), ty, None));
                } else {
                    // Record pattern-bound names so captures skip them.
                    if let Some(p) = pattern {
                        collect_pattern_bindings(self, module, p, &mut bound_here);
                    }
                    param_infos.push((String::new(), ty, pattern));
                }
            }
        }
        let ret = sig_fn
            .as_ref()
            .map(|(_, ret)| ret.clone())
            .or_else(|| expected_fn.as_ref().map(|(_, ret)| ret.clone()))
            .unwrap_or(MirTy::Error);
        // Names bound anywhere inside the closure shadow captures.
        collect_bound_names(self, module, node, &mut bound_here);
        // Free variables, in first-use order.
        let mut uses: Vec<String> = Vec::new();
        collect_path_uses(self, module, node, &mut uses);
        let mut captures: Vec<(String, MirTy)> = Vec::new();
        let mut capture_locals: Vec<LocalId> = Vec::new();
        let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
        for name in uses {
            if bound_here.contains(&name) || !seen.insert(name.clone()) {
                continue;
            }
            if let Some(binding) = builder.lookup(&name) {
                // Mutable captures of plain values go by `&mut` so
                // writes in the body reach the caller.
                if binding.mutable && !matches!(binding.ty, MirTy::Ref { .. }) {
                    let ref_ty = MirTy::Ref {
                        mutable: true,
                        inner: Box::new(binding.ty.clone()),
                    };
                    let temp = builder.assign_new(
                        ref_ty.clone(),
                        Rvalue::Ref {
                            place: Place::Local(binding.local),
                            mutable: true,
                        },
                        tree.span(node),
                    );
                    captures.push((name, ref_ty));
                    capture_locals.push(temp);
                } else {
                    captures.push((name, binding.ty.clone()));
                    capture_locals.push(binding.local);
                }
            }
        }
        let parent_symbol = self
            .current_fn
            .map(|id| self.symbol_for(id))
            .unwrap_or_else(|| "crate".to_string());
        let slot_hint = self.functions.len();
        let symbol = format!("{parent_symbol}.$closure{slot_hint}");
        let all_tys: Vec<MirTy> = param_infos.iter().map(|(_, ty, _)| ty.clone()).collect();
        self.last_closure_captures = captures.iter().map(|(_, ty)| ty.clone()).collect();
        let info = ClosureInfo {
            node,
            module,
            name: format!("closure{slot_hint}"),
            symbol,
            captures,
            params: param_infos,
            ret: ret.clone(),
        };
        let slot = self.instance_for_closure(info);
        builder.assign_new(
            MirTy::Fn(all_tys, Box::new(ret)),
            Rvalue::MakeClosure {
                func: slot,
                captures: capture_locals,
            },
            span,
        )
    }

    fn lower_closure_instance(&mut self, info: &ClosureInfo) -> Function {
        let saved = std::mem::take(&mut self.subst);
        let function = self.lower_closure_body(info);
        self.subst = saved;
        function
    }

    fn lower_closure_body(&mut self, info: &ClosureInfo) -> Function {
        let module = info.module;
        self.checker.current_module = module;
        let tree = self.checker.tree_of(module);
        let mut builder = Builder::new(self.force_unchecked);
        builder.ret = info.ret.clone();
        let saved_refs = std::mem::take(&mut self.capture_refs);
        for (name, ty) in &info.captures {
            if matches!(ty, MirTy::Ref { mutable: true, .. }) {
                self.capture_refs.insert(name.clone());
            }
        }
        // Hidden first parameter: the closure object `{fnptr, caps...}`.
        // Captures are extracted from it into named locals.
        let obj_ty = MirTy::RawPtr {
            mutable: false,
            inner: Box::new(MirTy::Unit),
        };
        let obj_local = builder.new_local("$closure", obj_ty.clone(), false, tree.span(info.node));
        let mut params = vec![Param {
            local: obj_local,
            name: "$closure".to_string(),
            ty: obj_ty.clone(),
            kind: ParamKind::Normal,
        }];
        let mut capture_locals: Vec<LocalId> = Vec::new();
        for (index, (name, ty)) in info.captures.iter().enumerate() {
            let mutable = matches!(ty, MirTy::Ref { mutable: true, .. });
            let mut fields = vec![MirTy::Fn(
                std::iter::once(obj_ty.clone())
                    .chain(info.params.iter().map(|(_, param_ty, _)| param_ty.clone()))
                    .collect(),
                Box::new(info.ret.clone()),
            )];
            fields.extend(info.captures.iter().map(|(_, cap_ty)| cap_ty.clone()));
            let local = builder.assign_new(
                ty.clone(),
                Rvalue::ClosureCap {
                    obj: obj_local,
                    index: index + 1,
                    fields,
                },
                tree.span(info.node),
            );
            builder.bind(name, local, ty.clone(), mutable);
            capture_locals.push(local);
        }
        // Capture locals alias the closure environment's fields; the
        // environment owns them, so they must not drop at closure exit
        // (dropping an alias releases the captured value a second time
        // when the environment itself is dropped).
        builder.scope_locals[0].retain(|local| !capture_locals.contains(local));
        let mut pattern_params: Vec<(NodeId, LocalId, MirTy)> = Vec::new();
        for (name, ty, pattern) in &info.params {
            let local = builder.new_local(name, ty.clone(), false, tree.span(info.node));
            if let Some(pattern_node) = pattern {
                pattern_params.push((*pattern_node, local, ty.clone()));
            } else {
                builder.bind(name, local, ty.clone(), false);
            }
            params.push(Param {
                local,
                name: name.clone(),
                ty: ty.clone(),
                kind: ParamKind::Normal,
            });
        }
        for (pattern_node, local, ty) in pattern_params {
            self.bind_pattern(
                module,
                &mut builder,
                pattern_node,
                Place::Local(local),
                ty,
                false,
                false,
            );
        }
        let body_node = syntax::child_nodes(tree, info.node)
            .into_iter()
            .rev()
            .find(|child| tree.kind(*child) != NodeKind::ParamList)
            .expect("closure has a body");
        let tail = if tree.kind(body_node) == NodeKind::Block {
            self.lower_block(module, &mut builder, body_node, Some(info.ret.clone()))
        } else {
            self.lower_expr(module, &mut builder, body_node, Some(info.ret.clone()))
        };
        self.capture_refs = saved_refs;
        if !builder.terminated() {
            // Same fallthrough scope-exit drops as function bodies:
            // closure parameters live in the outermost scope.
            builder.emit_all_scope_drops();
            builder.terminate(Terminator::Return(Some(tail)));
        }
        Function {
            name: info.name.clone(),
            symbol: info.symbol.clone(),
            params,
            ret: info.ret.clone(),
            locals: builder.locals,
            blocks: builder.blocks,
            entry: BlockId(0),
            self_adt: None,
            span: tree.span(info.node),
            is_extern: false,
        }
    }

    fn lower_function_body(&mut self, fn_id: usize) -> Function {
        self.current_fn = Some(fn_id);
        let (module, node, self_adt) = {
            let def = &self.checker.fns[fn_id];
            (def.module, def.node, def.self_adt)
        };
        self.checker.current_module = module;
        let sig = self.checker.fns[fn_id].sig.clone();
        let ret = self.mir_ty(sig.ret);
        let mut builder = Builder::new(self.force_unchecked);
        builder.ret = ret.clone();
        builder.self_adt = self_adt;
        let mut params = Vec::new();
        for param in &sig.params {
            let ty = self.mir_ty(param.ty);
            let local = builder.new_local(&param.name, ty.clone(), false, param.span);
            let kind = match param.kind {
                zyl_sema::check::ParamKind::Normal => ParamKind::Normal,
                zyl_sema::check::ParamKind::SelfValue => ParamKind::SelfValue,
                zyl_sema::check::ParamKind::SelfRef => ParamKind::SelfRef,
                zyl_sema::check::ParamKind::SelfMutRef => ParamKind::SelfMutRef,
            };
            let mutable = param.kind == zyl_sema::check::ParamKind::SelfMutRef;
            if mutable {
                builder.locals[local.0 as usize].mutable = true;
            }
            builder.bind(&param.name, local, ty.clone(), mutable);
            params.push(Param {
                local,
                name: param.name.clone(),
                ty,
                kind,
            });
        }
        if self.checker.fns[fn_id].is_extern {
            return Function {
                name: self.checker.fns[fn_id].name.clone(),
                symbol: self.symbol_for(fn_id),
                params,
                ret,
                locals: builder.locals,
                blocks: Vec::new(),
                entry: BlockId(0),
                self_adt,
                span: self.checker.fns[fn_id].name_span,
                is_extern: true,
            };
        }
        let tree = self.checker.tree_of(module);
        let body =
            syntax::first_child_of_kind(tree, node, NodeKind::Block).expect("function has a body");
        // `requires` clauses become runtime checks at entry (`check`
        // level; `strict` also checks call sites and `prove` discharges
        // statically — both later slices).
        self.emit_contract_checks(module, &mut builder, node, false, None, &ret);
        let tail = self.lower_block(module, &mut builder, body, Some(ret.clone()));
        // The fallthrough return is only for a reachable body-end block.
        // When the body ends in an explicit `return`, the current block
        // is the dead block started after that terminator (holding a
        // unit placeholder); returning it from a non-unit function is
        // invalid MIR. Reachable merge blocks (early return on one
        // branch only) still get their typed fallthrough return.
        if !builder.terminated() && builder.reachable_from_entry(builder.current) {
            self.emit_contract_checks(module, &mut builder, node, true, Some(tail), &ret);
            // The body block's own scope already dropped; the outermost
            // scope (parameters) only drops on the explicit-return path
            // above. Emit it here too, or a by-value parameter that was
            // never moved leaks on fallthrough.
            builder.emit_all_scope_drops();
            builder.terminate(Terminator::Return(Some(tail)));
        }
        Function {
            name: self.checker.fns[fn_id].name.clone(),
            symbol: self.symbol_for(fn_id),
            params,
            ret,
            locals: builder.locals,
            blocks: builder.blocks,
            entry: BlockId(0),
            self_adt,
            span: self.checker.fns[fn_id].name_span,
            is_extern: false,
        }
    }
}

impl<'g> Lowerer<'g> {
    fn tree(&self, module: ModuleId) -> &'g zyl_parser::Tree {
        self.checker.tree_of(module)
    }

    fn source(&self, module: ModuleId) -> &'g str {
        self.checker.source_of(module)
    }

    fn adt_fields_of(&self, ty: &MirTy) -> Option<(AdtId, Vec<MirTy>, Vec<MirTy>)> {
        let (adt, args) = ty.adt()?;
        let def = self.checker.adts.get(adt.0 as usize)?;
        let args: Vec<MirTy> = args.to_vec();
        let rendered: Vec<MirTy> = def
            .fields
            .iter()
            .map(|field| match &field.payload {
                Some(SemaPayload::Generic(index)) => {
                    args.get(*index).cloned().unwrap_or(MirTy::Error)
                }
                Some(SemaPayload::Concrete(concrete)) => {
                    self.mir_ty_template(*concrete).substitute(&args)
                }
                None => self.mir_ty_template(field.ty).substitute(&args),
            })
            .collect();
        Some((adt, args, rendered))
    }

    /// Match a MIR type template against a concrete type, recording
    /// parameter bindings by index.
    fn match_mir_params(template: &MirTy, concrete: &MirTy, seed: &mut Vec<MirTy>) -> bool {
        match template {
            MirTy::Param(index) => {
                if seed.len() <= *index as usize {
                    seed.resize(*index as usize + 1, MirTy::Error);
                }
                seed[*index as usize] = concrete.clone();
                true
            }
            MirTy::Ref { mutable, inner } => match concrete {
                MirTy::Ref {
                    mutable: other,
                    inner: other_inner,
                } => mutable == other && Self::match_mir_params(inner, other_inner, seed),
                _ => false,
            },
            MirTy::Adt { id, args, .. } => match concrete {
                MirTy::Adt {
                    id: other_id,
                    args: other_args,
                    ..
                } => {
                    id == other_id
                        && args.len() == other_args.len()
                        && args
                            .iter()
                            .zip(other_args)
                            .all(|(a, b)| Self::match_mir_params(a, b, seed))
                }
                _ => false,
            },
            MirTy::Tuple(elems) => match concrete {
                MirTy::Tuple(other) => {
                    elems.len() == other.len()
                        && elems
                            .iter()
                            .zip(other)
                            .all(|(a, b)| Self::match_mir_params(a, b, seed))
                }
                _ => false,
            },
            MirTy::Array(elem, count) => match concrete {
                MirTy::Array(other_elem, other_count) => {
                    count == other_count && Self::match_mir_params(elem, other_elem, seed)
                }
                _ => false,
            },
            _ => template == concrete,
        }
    }

    /// Resolve `MirTy::Projection`s whose base is concrete, through
    /// the registered trait impls (matching at the MIR level).
    fn resolve_mir_projection(&self, ty: &MirTy) -> MirTy {
        match ty {
            MirTy::Projection {
                base,
                trait_id,
                assoc,
            } => {
                let base = self.resolve_mir_projection(base);
                if base.has_param() {
                    return MirTy::Projection {
                        base: Box::new(base),
                        trait_id: *trait_id,
                        assoc: assoc.clone(),
                    };
                }
                for imp in &self.checker.trait_impls {
                    if imp.trait_id != *trait_id {
                        continue;
                    }
                    let template = self.mir_ty_template(imp.self_ty);
                    let mut seed: Vec<MirTy> = Vec::new();
                    if !Self::match_mir_params(&template, &base, &mut seed) {
                        continue;
                    }
                    if let Some(target) = imp.assoc_types.get(assoc) {
                        let resolved = self.mir_ty_template(*target).substitute(&seed);
                        return self.resolve_mir_projection(&resolved);
                    }
                    if let Some(default_ty) = self.checker.traits[trait_id.0 as usize]
                        .assoc_types
                        .iter()
                        .find(|def| &def.name == assoc)
                        .and_then(|def| def.default_ty)
                    {
                        // Trait scope: Self is 0, trait parameters follow.
                        let mut trait_seed: Vec<MirTy> = vec![base.clone()];
                        for arg in &imp.trait_args {
                            trait_seed.push(self.mir_ty_template(*arg).substitute(&seed));
                        }
                        let resolved = self.mir_ty_template(default_ty).substitute(&trait_seed);
                        return self.resolve_mir_projection(&resolved);
                    }
                }
                MirTy::Error
            }
            MirTy::Tuple(elems) => MirTy::Tuple(
                elems
                    .iter()
                    .map(|elem| self.resolve_mir_projection(elem))
                    .collect(),
            ),
            MirTy::Array(elem, count) => {
                MirTy::Array(Box::new(self.resolve_mir_projection(elem)), *count)
            }
            MirTy::Slice(elem) => MirTy::Slice(Box::new(self.resolve_mir_projection(elem))),
            MirTy::Ref { mutable, inner } => MirTy::Ref {
                mutable: *mutable,
                inner: Box::new(self.resolve_mir_projection(inner)),
            },
            MirTy::RawPtr { mutable, inner } => MirTy::RawPtr {
                mutable: *mutable,
                inner: Box::new(self.resolve_mir_projection(inner)),
            },
            MirTy::Adt { id, name, args } => MirTy::Adt {
                id: *id,
                name: name.clone(),
                args: args
                    .iter()
                    .map(|arg| self.resolve_mir_projection(arg))
                    .collect(),
            },
            MirTy::Fn(params, ret) => MirTy::Fn(
                params
                    .iter()
                    .map(|param| self.resolve_mir_projection(param))
                    .collect(),
                Box::new(self.resolve_mir_projection(ret)),
            ),
            MirTy::Dyn {
                trait_id,
                name,
                args,
            } => MirTy::Dyn {
                trait_id: *trait_id,
                name: name.clone(),
                args: args
                    .iter()
                    .map(|arg| self.resolve_mir_projection(arg))
                    .collect(),
            },
            other => other.clone(),
        }
    }

    /// Convert a sema type into a MIR type, leaving type parameters as
    /// `MirTy::Param` (used to infer a call's instantiation).
    fn mir_ty_template(&self, id: TyId) -> MirTy {
        match self.checker.interner.get(id) {
            SemaTy::Param(index) => MirTy::Param(*index),
            SemaTy::Bool => MirTy::Bool,
            SemaTy::Int => MirTy::Int,
            SemaTy::I8 => MirTy::I8,
            SemaTy::I16 => MirTy::I16,
            SemaTy::I32 => MirTy::I32,
            SemaTy::I128 => MirTy::I128,
            SemaTy::U8 => MirTy::U8,
            SemaTy::U16 => MirTy::U16,
            SemaTy::U32 => MirTy::U32,
            SemaTy::U64 => MirTy::U64,
            SemaTy::U128 => MirTy::U128,
            SemaTy::Float => MirTy::Float,
            SemaTy::F32 => MirTy::F32,
            SemaTy::Char => MirTy::Char,
            SemaTy::Str => MirTy::Str,
            SemaTy::String => MirTy::String,
            SemaTy::Unit => MirTy::Unit,
            SemaTy::Never => MirTy::Never,
            SemaTy::Error => MirTy::Error,
            SemaTy::Projection {
                base,
                trait_id,
                assoc,
            } => {
                let projection = MirTy::Projection {
                    base: Box::new(self.mir_ty_template(*base)),
                    trait_id: *trait_id,
                    assoc: assoc.clone(),
                };
                self.resolve_mir_projection(&projection)
            }
            SemaTy::Tuple(elems) => MirTy::Tuple(
                elems
                    .iter()
                    .map(|elem| self.mir_ty_template(*elem))
                    .collect(),
            ),
            SemaTy::Array(elem, count) => {
                MirTy::Array(Box::new(self.mir_ty_template(*elem)), *count)
            }
            SemaTy::Slice(elem) => MirTy::Slice(Box::new(self.mir_ty_template(*elem))),
            SemaTy::Ref { mutable, inner } => {
                let inner_ty = self.mir_ty_template(*inner);
                if matches!(inner_ty, MirTy::Dyn { .. }) {
                    inner_ty
                } else {
                    MirTy::Ref {
                        mutable: *mutable,
                        inner: Box::new(inner_ty),
                    }
                }
            }
            SemaTy::RawPtr { mutable, inner } => MirTy::RawPtr {
                mutable: *mutable,
                inner: Box::new(self.mir_ty_template(*inner)),
            },
            SemaTy::Adt(adt, args) => MirTy::Adt {
                id: *adt,
                name: self.checker.adt_name(*adt).to_string(),
                args: args.iter().map(|arg| self.mir_ty_template(*arg)).collect(),
            },
            SemaTy::Fn(params, ret) => MirTy::Fn(
                params
                    .iter()
                    .map(|param| self.mir_ty_template(*param))
                    .collect(),
                Box::new(self.mir_ty_template(*ret)),
            ),
            SemaTy::Dyn(trait_id, args) => MirTy::Dyn {
                trait_id: *trait_id,
                name: self.checker.trait_name(*trait_id).to_string(),
                args: args.iter().map(|arg| self.mir_ty_template(*arg)).collect(),
            },
        }
    }

    fn mir_ty_clone(&self, id: TyId) -> MirTy {
        // Read-only conversion for place typing (no checker mutation).
        if let SemaTy::Param(index) = self.checker.interner.get(id) {
            return self
                .subst
                .get(*index as usize)
                .cloned()
                .unwrap_or(MirTy::Error);
        }
        match self.checker.interner.get(id) {
            SemaTy::Bool => MirTy::Bool,
            SemaTy::Int => MirTy::Int,
            SemaTy::I8 => MirTy::I8,
            SemaTy::I16 => MirTy::I16,
            SemaTy::I32 => MirTy::I32,
            SemaTy::I128 => MirTy::I128,
            SemaTy::U8 => MirTy::U8,
            SemaTy::U16 => MirTy::U16,
            SemaTy::U32 => MirTy::U32,
            SemaTy::U64 => MirTy::U64,
            SemaTy::U128 => MirTy::U128,
            SemaTy::Float => MirTy::Float,
            SemaTy::F32 => MirTy::F32,
            SemaTy::Char => MirTy::Char,
            SemaTy::Str => MirTy::Str,
            SemaTy::String => MirTy::String,
            SemaTy::Unit => MirTy::Unit,
            SemaTy::Never => MirTy::Never,
            SemaTy::Error => MirTy::Error,
            SemaTy::Projection {
                base,
                trait_id,
                assoc,
            } => {
                let projection = MirTy::Projection {
                    base: Box::new(self.mir_ty_clone(*base)),
                    trait_id: *trait_id,
                    assoc: assoc.clone(),
                };
                self.resolve_mir_projection(&projection)
            }
            SemaTy::Tuple(elems) => {
                MirTy::Tuple(elems.iter().map(|elem| self.mir_ty_clone(*elem)).collect())
            }
            SemaTy::Array(elem, count) => MirTy::Array(Box::new(self.mir_ty_clone(*elem)), *count),
            SemaTy::Slice(elem) => MirTy::Slice(Box::new(self.mir_ty_clone(*elem))),
            SemaTy::Ref { mutable, inner } => {
                let inner_ty = self.mir_ty_clone(*inner);
                if matches!(inner_ty, MirTy::Dyn { .. }) {
                    inner_ty
                } else {
                    MirTy::Ref {
                        mutable: *mutable,
                        inner: Box::new(inner_ty),
                    }
                }
            }
            SemaTy::RawPtr { mutable, inner } => MirTy::RawPtr {
                mutable: *mutable,
                inner: Box::new(self.mir_ty_clone(*inner)),
            },
            SemaTy::Adt(adt, args) => MirTy::Adt {
                id: *adt,
                name: self.checker.adt_name(*adt).to_string(),
                args: args.iter().map(|arg| self.mir_ty_clone(*arg)).collect(),
            },
            SemaTy::Fn(params, ret) => MirTy::Fn(
                params
                    .iter()
                    .map(|param| self.mir_ty_clone(*param))
                    .collect(),
                Box::new(self.mir_ty_clone(*ret)),
            ),
            SemaTy::Dyn(trait_id, args) => MirTy::Dyn {
                trait_id: *trait_id,
                name: self.checker.trait_name(*trait_id).to_string(),
                args: args.iter().map(|arg| self.mir_ty_clone(*arg)).collect(),
            },
            // Handled by the subst lookup above.
            SemaTy::Param(_) => MirTy::Error,
        }
    }

    fn variant_field_tys(&self, adt: AdtId, args: &[MirTy], variant: usize) -> Vec<MirTy> {
        let Some(def) = self.checker.adts.get(adt.0 as usize) else {
            return Vec::new();
        };
        let Some(variant_def) = def.variants.get(variant) else {
            return Vec::new();
        };
        variant_def
            .fields
            .iter()
            .map(|field| match &field.payload {
                Some(SemaPayload::Generic(index)) => {
                    args.get(*index).cloned().unwrap_or(MirTy::Error)
                }
                Some(SemaPayload::Concrete(concrete)) => {
                    self.mir_ty_template(*concrete).substitute(args)
                }
                None => self.mir_ty_template(field.ty).substitute(args),
            })
            .collect()
    }

    fn place_ty(&self, builder: &Builder, place: &Place) -> MirTy {
        match place {
            Place::Local(id) => builder.local_ty(*id),
            Place::Deref(base) => {
                let base_ty = self.place_ty(builder, base);
                match &base_ty {
                    // `Place::Deref` over a `Box<Concrete>` reads the pointee.
                    MirTy::Adt { name, args, .. } if name == "Box" && args.len() == 1 => {
                        args[0].clone()
                    }
                    _ => base_ty.deref_ref().clone(),
                }
            }
            Place::Index(base, _) => {
                let base_ty = self.place_ty(builder, base);
                // `deref_ref` unwraps raw pointers, so test that first:
                // `ptr[i]` has the pointee type, not `Error` (an
                // `Error` element type would type `ptr[i] = 0` as
                // `int` and store 8 bytes into a byte slot).
                if let MirTy::RawPtr { inner, .. } = &base_ty {
                    return (**inner).clone();
                }
                match base_ty.deref_ref() {
                    MirTy::Slice(elem) => (**elem).clone(),
                    MirTy::RawPtr { inner, .. } => (**inner).clone(),
                    MirTy::Array(elem, _) => (**elem).clone(),
                    MirTy::String => MirTy::U8,
                    MirTy::Adt { name, args, .. } if name == "Vec" => {
                        args.first().cloned().unwrap_or(MirTy::Error)
                    }
                    _ => MirTy::Error,
                }
            }
            Place::EnumPayload(base, variant, index) => {
                let base_ty = self.place_ty(builder, base);
                match base_ty.deref_ref().clone() {
                    MirTy::Adt { id, args, .. } => {
                        let def = &self.checker.adts[id.0 as usize];
                        def.variants
                            .get(*variant)
                            .and_then(|v| v.fields.get(*index))
                            .map(|field| match &field.payload {
                                Some(SemaPayload::Generic(gi)) => {
                                    args.get(*gi).cloned().unwrap_or(MirTy::Error)
                                }
                                Some(SemaPayload::Concrete(t)) => {
                                    self.mir_ty_template(*t).substitute(&args)
                                }
                                None => self.mir_ty_template(field.ty).substitute(&args),
                            })
                            .unwrap_or(MirTy::Error)
                    }
                    _ => MirTy::Error,
                }
            }
            Place::Field(base, index) => {
                let base_ty = self.place_ty(builder, base);
                match base_ty.deref_ref().clone() {
                    MirTy::Tuple(elems) => elems.get(*index).cloned().unwrap_or(MirTy::Error),
                    MirTy::Adt { id, args, .. } => {
                        let def_fields = self.adt_fields_of(&MirTy::Adt {
                            id,
                            name: String::new(),
                            args: args.clone(),
                        });
                        def_fields
                            .and_then(|(_, _, tys)| tys.get(*index).cloned())
                            .unwrap_or(MirTy::Error)
                    }
                    _ => MirTy::Error,
                }
            }
        }
    }

    fn copy_place(&self, builder: &mut Builder, place: &Place, ty: MirTy, span: Span) -> LocalId {
        // A by-value read of a non-Copy place moves it out for
        // drop-on-assign purposes (conservative: recursive base copies
        // for payload reads record the base too).
        if !mir_is_copy(&ty) {
            builder.moved_places.push(place.clone());
        }
        if let Place::Local(id) = place {
            let copy = builder.temp(ty, span);
            builder.emit(Place::Local(copy), Rvalue::Use(*id), span);
            return copy;
        }
        let value = match place {
            Place::Local(id) => Rvalue::Use(*id),
            Place::EnumPayload(base, variant, index) => {
                let base_ty = self.place_ty(builder, base);
                let base_local = self.copy_place(builder, base, base_ty, span);
                Rvalue::EnumPayload {
                    value: base_local,
                    variant: *variant,
                    index: *index,
                }
            }
            Place::Field(base, index) => Rvalue::Field {
                place: (**base).clone(),
                index: *index,
            },
            Place::Index(base, index) => Rvalue::Index {
                place: (**base).clone(),
                index: *index,
            },
            Place::Deref(base) => Rvalue::Deref((**base).clone()),
        };
        builder.assign_new(ty, value, span)
    }

    fn const_local(
        &self,
        builder: &mut Builder,
        constant: Constant,
        ty: MirTy,
        span: Span,
    ) -> LocalId {
        builder.assign_new(ty, Rvalue::Const(constant), span)
    }

    fn unit_local(&self, builder: &mut Builder, span: Span) -> LocalId {
        self.const_local(builder, Constant::Unit, MirTy::Unit, span)
    }

    fn bool_const(&self, builder: &mut Builder, value: bool, span: Span) -> LocalId {
        self.const_local(builder, Constant::Bool(value), MirTy::Bool, span)
    }

    fn int_const(&self, builder: &mut Builder, value: u128, ty: MirTy, span: Span) -> LocalId {
        self.const_local(
            builder,
            Constant::Int {
                value: mask_int(value, &ty),
                ty: ty.clone(),
            },
            ty,
            span,
        )
    }
}

/// Turn a rendered type into a symbol-safe fragment.
fn mangle_type(rendered: &str) -> String {
    let mut out = String::with_capacity(rendered.len());
    for ch in rendered.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    out
}

/// Unify a parameter template (`MirTy::Param`) against a concrete type,
/// recording bindings. Structural mismatch is ignored: semantics already
/// reported it.
fn unify_mir(formal: &MirTy, actual: &MirTy, subs: &mut HashMap<u32, MirTy>) {
    match (formal, actual) {
        (MirTy::Param(index), _) => {
            if !actual.is_error() {
                subs.entry(*index).or_insert_with(|| actual.clone());
            }
        }
        (MirTy::Tuple(formals), MirTy::Tuple(actuals)) => {
            for (formal, actual) in formals.iter().zip(actuals) {
                unify_mir(formal, actual, subs);
            }
        }
        (MirTy::Array(formal, _), MirTy::Array(actual, _))
        | (MirTy::Slice(formal), MirTy::Slice(actual)) => unify_mir(formal, actual, subs),
        (MirTy::Ref { inner: formal, .. }, MirTy::Ref { inner: actual, .. })
        | (MirTy::RawPtr { inner: formal, .. }, MirTy::RawPtr { inner: actual, .. }) => {
            unify_mir(formal, actual, subs);
        }
        (
            MirTy::Adt {
                id: formal_id,
                args: formals,
                ..
            },
            MirTy::Adt {
                id: actual_id,
                args: actuals,
                ..
            },
        ) if formal_id == actual_id => {
            for (formal, actual) in formals.iter().zip(actuals) {
                unify_mir(formal, actual, subs);
            }
        }
        (MirTy::Fn(formals, formal_ret), MirTy::Fn(actuals, actual_ret)) => {
            for (formal, actual) in formals.iter().zip(actuals) {
                unify_mir(formal, actual, subs);
            }
            unify_mir(formal_ret, actual_ret, subs);
        }
        _ => {}
    }
}

fn mask_int(value: u128, ty: &MirTy) -> u128 {
    let bits = ty.bits();
    if bits == 0 || bits >= 128 {
        value
    } else {
        value & ((1u128 << bits) - 1)
    }
}

impl<'g> Lowerer<'g> {
    fn lower_block(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        block: NodeId,
        expected: Option<MirTy>,
    ) -> LocalId {
        let tree = self.tree(module);
        builder.push_scope();
        let statements = syntax::child_nodes(tree, block);
        let mut result: Option<LocalId> = None;
        let last = statements.len().saturating_sub(1);
        for (index, stmt) in statements.iter().enumerate() {
            match tree.kind(*stmt) {
                NodeKind::LetStmt => self.lower_let(module, builder, *stmt),
                NodeKind::ExprStmt => {
                    let inner = syntax::child_nodes(tree, *stmt);
                    let has_semi = syntax::has_direct_token(tree, *stmt, TokenKind::Semi);
                    if let Some(expr) = inner.first().copied() {
                        if index == last && !has_semi {
                            result = Some(self.lower_expr(module, builder, expr, expected.clone()));
                        } else {
                            self.lower_expr(module, builder, expr, None);
                        }
                    }
                }
                NodeKind::Contract => {
                    // Loop `invariant`: a runtime check at this statement
                    // point, so it runs on every iteration (including the
                    // first) at the default level.
                    if let Some((word, expr)) = clause_parts(self, module, *stmt) {
                        let fn_name = self
                            .current_fn
                            .map(|id| self.checker.fns[id].name.clone())
                            .unwrap_or_default();
                        let source = self.source(module);
                        let text = syntax::node_text_owned(tree, source, expr);
                        let message = format!("contract violated: {word} {text} in `{fn_name}`");
                        let span = tree.span(expr);
                        let cond = self.lower_expr(module, builder, expr, Some(MirTy::Bool));
                        let discharged = self
                            .checker
                            .proved_sites
                            .contains(&zyl_sema::prove::span_key(span));
                        if !builder.terminated() {
                            // Discharged clauses emit `Assume` instead
                            // of nothing: no runtime check, but the
                            // range analysis still refines from the
                            // proved fact.
                            let stmt = if discharged {
                                Stmt::Assume { cond, span }
                            } else {
                                Stmt::ContractCheck {
                                    cond,
                                    message,
                                    span,
                                }
                            };
                            builder.blocks[builder.current.0 as usize].stmts.push(stmt);
                        }
                    }
                }
                _ => {}
            }
        }
        builder.emit_scope_drops();
        builder.pop_scope();
        match result {
            Some(local) => local,
            None => self.unit_local(builder, tree.span(block)),
        }
    }

    fn lower_let(&mut self, module: ModuleId, builder: &mut Builder, node: NodeId) {
        let tree = self.tree(module);
        let mutable = syntax::has_direct_kw(tree, node, Keyword::Mut);
        let mut pattern: Option<NodeId> = None;
        let mut annotation: Option<MirTy> = None;
        let mut init: Option<NodeId> = None;
        let mut after_colon = false;
        let mut after_eq = false;
        for element in syntax::sig_children(tree, node) {
            match element {
                Element::Token(t) => match tree.token(t).kind {
                    TokenKind::Colon => after_colon = true,
                    TokenKind::Eq => after_eq = true,
                    _ => {}
                },
                Element::Node(child) => {
                    if after_colon
                        && annotation.is_none()
                        && zyl_sema::check::is_type_kind(tree.kind(child))
                    {
                        self.checker.current_module = module;
                        let ty_id = self.resolve_body_ty(module, child);
                        annotation = Some(self.mir_ty(ty_id));
                    } else if after_eq && init.is_none() {
                        init = Some(child);
                    } else if pattern.is_none() {
                        pattern = Some(child);
                    }
                }
            }
        }
        let Some(init_node) = init else { return };
        let local = self.lower_expr(module, builder, init_node, annotation.clone());
        // The initializer temp owns the value until a binding pattern
        // claims it. Tracking it drops untouched parts of destructured
        // tuples/arrays (direct bindings also add the same local, which
        // `track_owned_temp` deduplicates).
        builder.track_owned_temp(local);
        let ty = annotation.unwrap_or_else(|| builder.local_ty(local));
        let Some(pattern_node) = pattern else { return };
        self.bind_pattern(
            module,
            builder,
            pattern_node,
            Place::Local(local),
            ty,
            mutable,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_pattern(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        pattern: NodeId,
        place: Place,
        ty: MirTy,
        mutable: bool,
        by_ref: bool,
    ) {
        let tree = self.tree(module);
        let source = self.source(module);
        match tree.kind(pattern) {
            NodeKind::BindingPattern => {
                let mut name: Option<String> = None;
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
                                name = Some(token.text(source).to_string());
                            }
                        }
                        Element::Node(child) => subpattern = Some(child),
                    }
                }
                if let Some(sub) = subpattern {
                    self.bind_pattern(
                        module,
                        builder,
                        sub,
                        place.clone(),
                        ty.clone(),
                        mutable,
                        by_ref,
                    );
                }
                if let Some(name) = name {
                    if by_ref
                        && !matches!(place, Place::Local(_))
                        && !matches!(ty, MirTy::Ref { .. })
                    {
                        // Ergonomic ref binding: bind a reference to the
                        // payload/field place (borrow-checked as a loan
                        // from the scrutinee root).
                        let ref_ty = MirTy::Ref {
                            mutable,
                            inner: Box::new(ty.clone()),
                        };
                        let local = builder.assign_new(
                            ref_ty.clone(),
                            Rvalue::Ref {
                                place: place.clone(),
                                mutable,
                            },
                            tree.span(pattern),
                        );
                        builder.bind(&name, local, ref_ty, mutable);
                    } else {
                        let local = match &place {
                            Place::Local(id) => *id,
                            _ => self.copy_place(builder, &place, ty.clone(), tree.span(pattern)),
                        };
                        builder.bind(&name, local, ty, mutable);
                    }
                }
            }
            NodeKind::WildcardPattern => {
                // `_` still owns the value it matched. A local payload
                // temp is already uniquely owned (track it); a projected
                // or scrutinee place moves its value into a fresh temp so
                // scope/arm exit drops it without touching siblings.
                if !by_ref && !mir_is_copy(&ty) {
                    if let Place::Local(id) = place {
                        builder.track_owned_temp(id);
                    } else {
                        let temp = self.copy_place(builder, &place, ty, tree.span(pattern));
                        builder.track_owned_temp(temp);
                    }
                }
            }
            NodeKind::TuplePattern => {
                let children = syntax::child_nodes(tree, pattern);
                let elem_tys: Vec<MirTy> = match ty.deref_ref().clone() {
                    MirTy::Tuple(elems) => elems,
                    MirTy::Array(elem, _) | MirTy::Slice(elem) => {
                        vec![(*elem).clone(); children.len()]
                    }
                    _ => vec![MirTy::Error; children.len()],
                };
                for (index, child) in children.iter().enumerate() {
                    let child_ty = elem_tys.get(index).cloned().unwrap_or(MirTy::Error);
                    self.bind_pattern(
                        module,
                        builder,
                        *child,
                        Place::Field(Box::new(place.clone()), index),
                        child_ty,
                        false,
                        by_ref,
                    );
                }
            }
            NodeKind::Pattern | NodeKind::PathExpr => {
                self.bind_path_pattern(module, builder, pattern, place, ty, by_ref);
            }
            NodeKind::OrPattern => {
                if let Some(first) = syntax::child_nodes(tree, pattern).first().copied() {
                    self.bind_pattern(module, builder, first, place, ty, mutable, by_ref);
                }
            }
            _ => {}
        }
    }

    fn bind_path_pattern(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        pattern: NodeId,
        place: Place,
        ty: MirTy,
        by_ref: bool,
    ) {
        let tree = self.tree(module);
        let source = self.source(module);
        // An explicit `&` pattern binds by value (deref copy), even
        // under an ergonomic scrutinee.
        let by_ref = by_ref && !syntax::has_direct_token(tree, pattern, TokenKind::Amp);
        let path_node = if tree.kind(pattern) == NodeKind::Pattern {
            syntax::first_child_of_kind(tree, pattern, NodeKind::PathExpr).unwrap_or(pattern)
        } else {
            pattern
        };
        let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, path_node)
            .into_iter()
            .map(|(text, span, _)| (text, span))
            .collect();
        if segments.is_empty() {
            return;
        }
        self.checker.current_module = module;
        let resolved = self.checker.resolve_path(module, &segments, false);
        let payload_nodes: Vec<NodeId> = if tree.kind(pattern) == NodeKind::Pattern {
            syntax::child_nodes(tree, pattern)
                .into_iter()
                .filter(|child| *child != path_node)
                .collect()
        } else {
            Vec::new()
        };
        match resolved {
            Some(Resolved::Variant { adt, index }) => {
                let args = whole_args(&ty, adt);
                let field_tys = self.variant_field_tys(adt, &args, index);
                let named = payload_nodes
                    .iter()
                    .any(|node| tree.kind(*node) == NodeKind::FieldInit);
                if named {
                    if let Some(def) = self.checker.adts.get(adt.0 as usize) {
                        let fields = def.variants[index].fields.clone();
                        for field_node in &payload_nodes {
                            self.bind_named_field(
                                module,
                                builder,
                                *field_node,
                                &fields,
                                &field_tys,
                                place.clone(),
                                true,
                                adt,
                                index,
                                by_ref,
                            );
                        }
                    }
                } else {
                    for (payload_index, payload_node) in payload_nodes.iter().enumerate() {
                        let payload_ty = field_tys
                            .get(payload_index)
                            .cloned()
                            .unwrap_or(MirTy::Error);
                        if by_ref {
                            self.bind_pattern(
                                module,
                                builder,
                                *payload_node,
                                Place::EnumPayload(Box::new(place.clone()), index, payload_index),
                                payload_ty,
                                false,
                                true,
                            );
                            continue;
                        }
                        let root = place.root();
                        let payload = builder.assign_new(
                            payload_ty.clone(),
                            Rvalue::EnumPayload {
                                value: root,
                                variant: index,
                                index: payload_index,
                            },
                            tree.span(*payload_node),
                        );
                        if !mir_is_copy(&payload_ty) {
                            // The payload moved out of `place` (the root
                            // enum); any root drop must not drop it again.
                            builder.moved_places.push(Place::EnumPayload(
                                Box::new(place.clone()),
                                index,
                                payload_index,
                            ));
                            builder.track_owned_temp(payload);
                        }
                        self.bind_pattern(
                            module,
                            builder,
                            *payload_node,
                            Place::Local(payload),
                            payload_ty,
                            false,
                            false,
                        );
                    }
                }
            }
            Some(Resolved::Adt(adt)) => {
                let args = whole_args(&ty, adt);
                let (_, _, field_tys) = self
                    .adt_fields_of(&MirTy::Adt {
                        id: adt,
                        name: String::new(),
                        args: args.clone(),
                    })
                    .unwrap_or((adt, args, Vec::new()));
                let fields = self
                    .checker
                    .adts
                    .get(adt.0 as usize)
                    .map(|def| def.fields.clone())
                    .unwrap_or_default();
                for field_node in &payload_nodes {
                    self.bind_named_field(
                        module,
                        builder,
                        *field_node,
                        &fields,
                        &field_tys,
                        place.clone(),
                        false,
                        adt,
                        0,
                        by_ref,
                    );
                }
            }
            _ => {}
        }
        self.checker.current_module = self.graph.root;
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_named_field(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        field_node: NodeId,
        fields: &[zyl_sema::check::FieldDef],
        field_tys: &[MirTy],
        place: Place,
        is_variant: bool,
        adt: AdtId,
        variant: usize,
        by_ref: bool,
    ) {
        let tree = self.tree(module);
        let source = self.source(module);
        let Some((name, _)) = first_ident_token(tree, source, field_node) else {
            return;
        };
        let Some(field_index) = fields.iter().position(|field| field.name == name) else {
            return;
        };
        let field_ty = field_tys.get(field_index).cloned().unwrap_or(MirTy::Error);
        let subpatterns = syntax::child_nodes(tree, field_node);
        let field_place = if is_variant {
            if by_ref {
                Place::EnumPayload(Box::new(place.clone()), variant, field_index)
            } else {
                let root = place.root();
                let payload = builder.assign_new(
                    field_ty.clone(),
                    Rvalue::EnumPayload {
                        value: root,
                        variant,
                        index: field_index,
                    },
                    tree.span(field_node),
                );
                if !mir_is_copy(&field_ty) {
                    builder.moved_places.push(Place::EnumPayload(
                        Box::new(place.clone()),
                        variant,
                        field_index,
                    ));
                    builder.track_owned_temp(payload);
                }
                let _ = adt;
                Place::Local(payload)
            }
        } else {
            Place::Field(Box::new(place), field_index)
        };
        if let Some(sub) = subpatterns.first() {
            self.bind_pattern(module, builder, *sub, field_place, field_ty, false, by_ref);
        } else if by_ref
            && !matches!(field_place, Place::Local(_))
            && !matches!(field_ty, MirTy::Ref { .. })
        {
            let ref_ty = MirTy::Ref {
                mutable: false,
                inner: Box::new(field_ty.clone()),
            };
            let local = builder.assign_new(
                ref_ty.clone(),
                Rvalue::Ref {
                    place: field_place,
                    mutable: false,
                },
                tree.span(field_node),
            );
            builder.bind(&name, local, ref_ty, false);
        } else {
            let local = match &field_place {
                Place::Local(id) => *id,
                _ => self.copy_place(
                    builder,
                    &field_place,
                    field_ty.clone(),
                    tree.span(field_node),
                ),
            };
            builder.bind(&name, local, field_ty, false);
        }
    }

    /// Wrap a place in `Deref` when it holds a `Box<Concrete>`, so field,
    /// index and method access autoderef to the pointee (codegen reads
    /// the box's single pointer field, exactly like a reference deref).
    fn unboxed_place(&self, builder: &Builder, place: Place) -> Place {
        match self.place_ty(builder, &place) {
            MirTy::Adt { name, args, .. }
                if name == "Box"
                    && matches!(args.first(), Some(inner) if !matches!(inner, MirTy::Dyn { .. })) =>
            {
                Place::Deref(Box::new(place))
            }
            _ => place,
        }
    }

    /// The autoderef target of a receiver type: peel one `&` layer
    /// (via `deref_ref`) and one `Box<Concrete>` layer.
    fn peel_box_ty(ty: &MirTy) -> MirTy {
        match ty.deref_ref() {
            MirTy::Adt { name, args, .. }
                if name == "Box"
                    && matches!(args.first(), Some(inner) if !matches!(inner, MirTy::Dyn { .. })) =>
            {
                args[0].clone()
            }
            other => other.clone(),
        }
    }

    fn lower_place(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
    ) -> Option<Place> {
        let tree = self.tree(module);
        let source = self.source(module);
        match tree.kind(node) {
            NodeKind::PathExpr => {
                let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, node)
                    .into_iter()
                    .map(|(text, span, _)| (text, span))
                    .collect();
                if segments.len() == 1
                    && let Some(binding) = builder.lookup(&segments[0].0)
                {
                    if self.capture_refs.contains(&segments[0].0) {
                        return Some(Place::Deref(Box::new(Place::Local(binding.local))));
                    }
                    return Some(Place::Local(binding.local));
                }
                None
            }
            NodeKind::FieldExpr => {
                let base_node = syntax::child_nodes(tree, node).first().copied()?;
                // Lower the base first so its type is known even when it is
                // not itself a place (e.g. `wrapper.get().field`).
                let base_place = match self.lower_place(module, builder, base_node) {
                    Some(place) => place,
                    None => {
                        let local = self.lower_expr(module, builder, base_node, None);
                        Place::Local(local)
                    }
                };
                // `Box<Concrete>` receivers autoderef to the pointee.
                let base_place = self.unboxed_place(builder, base_place);
                let base_ty = self.place_ty(builder, &base_place);
                let (field_name, _) = field_token(tree, source, node)?;
                let index = match base_ty.deref_ref().clone() {
                    MirTy::Tuple(_) => field_name.parse::<usize>().ok()?,
                    MirTy::Adt { id, args, .. } => {
                        let def = self.checker.adts.get(id.0 as usize)?;
                        let _ = args;
                        def.fields
                            .iter()
                            .position(|field| field.name == field_name)?
                    }
                    _ => return None,
                };
                Some(Place::Field(Box::new(base_place), index))
            }
            NodeKind::Index => {
                let children = syntax::child_nodes(tree, node);
                let base_node = *children.first()?;
                let index_node = *children.get(1)?;
                let index = self.lower_expr(module, builder, index_node, Some(MirTy::Int));
                let base_place = self.lower_place(module, builder, base_node).or_else(|| {
                    let local = self.lower_expr(module, builder, base_node, None);
                    Some(Place::Local(local))
                })?;
                // `Box<Concrete>` receivers autoderef to the pointee.
                let base_place = self.unboxed_place(builder, base_place);
                // Trait indexing on ADT bases: call `Index` (or `IndexMut`
                // when only that exists); the place is the dereference of
                // the returned reference.
                let base_ty = self.place_ty(builder, &base_place);
                let base_deref = base_ty.deref_ref().clone();
                if base_deref.adt().is_some() {
                    let span = tree.span(node);
                    let resolved = self
                        .resolve_operator(&base_deref, "Index", "index")
                        .map(|(fn_id, imp)| (fn_id, imp, "index", false))
                        .or_else(|| {
                            self.resolve_operator(&base_deref, "IndexMut", "index_mut")
                                .map(|(fn_id, imp)| (fn_id, imp, "index_mut", true))
                        });
                    if let Some((fn_id, trait_impl, method, mutable)) = resolved {
                        let sig = self.checker.fns[fn_id].sig.clone();
                        let self_kind = sig
                            .params
                            .first()
                            .map(|param| param.kind)
                            .unwrap_or(zyl_sema::check::ParamKind::SelfRef);
                        let recv_arg = if matches!(base_ty, MirTy::Ref { .. })
                            || self_kind == zyl_sema::check::ParamKind::SelfValue
                        {
                            self.copy_place(builder, &base_place, base_ty.clone(), span)
                        } else {
                            let ty = MirTy::Ref {
                                mutable,
                                inner: Box::new(base_ty.clone()),
                            };
                            builder.assign_new(
                                ty,
                                Rvalue::Ref {
                                    place: base_place.clone(),
                                    mutable,
                                },
                                span,
                            )
                        };
                        // Element type: trait argument of the impl.
                        let elem_ty = trait_impl
                            .and_then(|imp_index| {
                                let imp = self.checker.trait_impls[imp_index].clone();
                                let subst = self.impl_bindings(&imp, &base_deref)?;
                                imp.trait_args
                                    .first()
                                    .map(|arg| self.mir_ty_template(*arg).substitute(&subst))
                            })
                            .unwrap_or(MirTy::Error);
                        let ret_ty = MirTy::Ref {
                            mutable,
                            inner: Box::new(elem_ty),
                        };
                        let call = self.call_operator(
                            builder,
                            fn_id,
                            trait_impl,
                            method,
                            recv_arg,
                            vec![index],
                            ret_ty,
                            span,
                        );
                        return Some(Place::Deref(Box::new(Place::Local(call))));
                    }
                }
                Some(Place::Index(Box::new(base_place), index))
            }
            NodeKind::Paren => {
                let inner = syntax::child_nodes(tree, node).first().copied()?;
                self.lower_place(module, builder, inner)
            }
            NodeKind::Unary => {
                let operand = syntax::child_nodes(tree, node).first().copied()?;
                let base = self.lower_place(module, builder, operand)?;
                Some(Place::Deref(Box::new(base)))
            }
            _ => None,
        }
    }

    fn place_ty_of_expr(&mut self, module: ModuleId, builder: &Builder, node: NodeId) -> MirTy {
        let tree = self.tree(module);
        if tree.kind(node) == NodeKind::Paren
            && let Some(inner) = syntax::child_nodes(tree, node).first().copied()
        {
            return self.place_ty_of_expr(module, builder, inner);
        }
        if tree.kind(node) == NodeKind::Binary
            && let Some(lhs) = syntax::child_nodes(tree, node).first().copied()
        {
            return self.place_ty_of_expr(module, builder, lhs);
        }
        if tree.kind(node) == NodeKind::Unary
            && let Some(inner) = syntax::child_nodes(tree, node).first().copied()
        {
            return self.place_ty_of_expr(module, builder, inner);
        }
        if tree.kind(node) == NodeKind::Literal
            && let Some((_, kind, _)) = syntax::first_significant_token(tree, node)
        {
            return match kind {
                TokenKind::Int => MirTy::Int,
                TokenKind::Float => MirTy::Float,
                TokenKind::Char => MirTy::Char,
                TokenKind::Str | TokenKind::RawStr => MirTy::String,
                TokenKind::Keyword(zyl_lexer::Keyword::True | zyl_lexer::Keyword::False) => {
                    MirTy::Bool
                }
                _ => MirTy::Error,
            };
        }
        if tree.kind(node) == NodeKind::FieldExpr {
            let source = self.source(module);
            if let Some(base_node) = syntax::child_nodes(tree, node).first().copied()
                && let Some((field_name, _)) = field_token(tree, source, node)
            {
                let base_ty = self.place_ty_of_expr(module, builder, base_node);
                return match base_ty.deref_ref().clone() {
                    // `.await` on a join handle yields the task result.
                    MirTy::Adt { name, args, .. }
                        if field_name == "await" && name == "JoinHandle" =>
                    {
                        args.first().cloned().unwrap_or(MirTy::Error)
                    }
                    MirTy::Tuple(elems) => field_name
                        .parse::<usize>()
                        .ok()
                        .and_then(|i| elems.get(i).cloned())
                        .unwrap_or(MirTy::Error),
                    MirTy::Adt { id, args, .. } => self
                        .checker
                        .adts
                        .get(id.0 as usize)
                        .and_then(|def| def.fields.iter().find(|f| f.name == field_name))
                        .map(|field| self.mir_ty_template(field.ty).substitute(&args))
                        .unwrap_or(MirTy::Error),
                    _ => MirTy::Error,
                };
            }
            return MirTy::Error;
        }
        // Method-call receivers that are themselves calls (`s.trim().len()`):
        // type by the callee's return type.
        if tree.kind(node) == NodeKind::Call
            && let Some(callee) = syntax::child_nodes(tree, node).first().copied()
        {
            let source = self.source(module);
            if tree.kind(callee) == NodeKind::FieldExpr {
                let recv_node = syntax::child_nodes(tree, callee).first().copied();
                let (name, _) = field_token(tree, source, callee).unwrap_or_default();
                // Intrinsic methods have concrete signatures.
                let intrinsic_ret = match name.as_str() {
                    "len" => Some(MirTy::Int),
                    "is_empty" => Some(MirTy::Bool),
                    "as_str" => Some(MirTy::Ref {
                        mutable: false,
                        inner: Box::new(MirTy::Str),
                    }),
                    // Wrapping/saturating arithmetic keeps the receiver's
                    // integral type, so a chain (`seed.wrapping_mul(a)
                    // .wrapping_add(b)`) types correctly at each step.
                    "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "wrapping_neg"
                    | "saturating_add" | "saturating_sub" | "saturating_mul" | "saturating_neg" => {
                        recv_node.map(|recv| self.place_ty_of_expr(module, builder, recv))
                    }
                    // Copy-out intrinsics return the pointee type.
                    "to_owned" | "into_owned" => recv_node.map(|recv| {
                        self.place_ty_of_expr(module, builder, recv)
                            .deref_ref()
                            .clone()
                    }),
                    "trim" => Some(MirTy::Ref {
                        mutable: false,
                        inner: Box::new(MirTy::Str),
                    }),
                    "find" => self
                        .checker
                        .prelude
                        .get("Option")
                        .copied()
                        .map(|id| MirTy::Adt {
                            id,
                            name: "Option".to_string(),
                            args: vec![MirTy::Int],
                        }),
                    "chars" => self
                        .checker
                        .prelude
                        .get("Vec")
                        .copied()
                        .map(|id| MirTy::Adt {
                            id,
                            name: "Vec".to_string(),
                            args: vec![MirTy::Char],
                        }),
                    "bytes" => Some(MirTy::Ref {
                        mutable: false,
                        inner: Box::new(MirTy::Slice(Box::new(MirTy::U8))),
                    }),
                    "split" => self
                        .checker
                        .prelude
                        .get("Vec")
                        .copied()
                        .map(|id| MirTy::Adt {
                            id,
                            name: "Vec".to_string(),
                            args: vec![MirTy::String],
                        }),
                    "replace" => Some(MirTy::String),
                    "to_string" => Some(MirTy::String),
                    _ => None,
                };
                if let Some(ret) = intrinsic_ret {
                    return ret;
                }
                if let Some(recv_node) = recv_node {
                    let recv_ty = self.place_ty_of_expr(module, builder, recv_node);
                    if let Some((fn_id, trait_impl)) =
                        self.resolve_call_method(&recv_ty.deref_ref().clone(), &name)
                    {
                        let ret = self.mir_ty_template(self.checker.fns[fn_id].sig.ret);
                        let ret = match trait_impl {
                            Some(imp) => self
                                .impl_bindings(
                                    &self.checker.trait_impls[imp].clone(),
                                    &recv_ty.deref_ref().clone(),
                                )
                                .map(|subs| ret.substitute(&subs))
                                .unwrap_or(ret),
                            None => {
                                // Inherent method: owner (ADT) parameters
                                // come from the receiver's type arguments.
                                let subs: Vec<MirTy> = match recv_ty.deref_ref() {
                                    MirTy::Adt { args, .. } => args.clone(),
                                    _ => Vec::new(),
                                };
                                if subs.is_empty() {
                                    ret
                                } else {
                                    ret.substitute(&subs)
                                }
                            }
                        };
                        if self.checker.is_async_fn(fn_id)
                            && self.checker.fns[fn_id].trait_id.is_none()
                        {
                            return self.join_handle_ty(ret);
                        }
                        return ret;
                    }
                }
            } else if tree.kind(callee) == NodeKind::PathExpr {
                let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, callee)
                    .into_iter()
                    .map(|(text, span, _)| (text, span))
                    .collect();
                if segments.len() == 1 {
                    self.checker.current_module = module;
                    let resolved = self.checker.resolve_path(module, &segments, false);
                    self.checker.current_module = self.graph.root;
                    if let Some(zyl_sema::resolve::Resolved::Fn(id)) = resolved {
                        let ret = self.mir_ty_template(self.checker.fns[id].sig.ret);
                        if self.checker.is_async_fn(id) && self.checker.fns[id].trait_id.is_none() {
                            return self.join_handle_ty(ret);
                        }
                        return ret;
                    }
                }
            }
            return MirTy::Error;
        }
        if tree.kind(node) == NodeKind::PathExpr {
            // Const paths (`BYTES.len()`, `Config::LIMIT - 1`): the value
            // is inlined at the use site, so type it from the declaration.
            let source = self.source(module);
            let segments: Vec<String> = syntax::path_segments(tree, source, node)
                .into_iter()
                .map(|(text, _, _)| text)
                .collect();
            if segments.len() == 1
                && let Some(def) = self
                    .checker
                    .consts
                    .iter()
                    .find(|def| def.module == module && def.name == segments[0])
                && let Some(ty) = def.ty
            {
                return self.mir_ty_clone(ty);
            }
        }
        if tree.kind(node) == NodeKind::Index {
            // Peek cannot build an index place (it needs a lowered
            // index local); type it from the base instead.
            let base = syntax::child_nodes(tree, node).first().copied();
            if let Some(base_node) = base {
                let base_ty = self.place_ty_of_expr(module, builder, base_node);
                return match base_ty.deref_ref() {
                    MirTy::Slice(elem) => (**elem).clone(),
                    MirTy::Array(elem, _) => (**elem).clone(),
                    MirTy::String => MirTy::U8,
                    MirTy::Adt { name, args, .. } if name == "Vec" => {
                        args.first().cloned().unwrap_or(MirTy::Error)
                    }
                    _ => MirTy::Error,
                };
            }
        }
        match self.lower_place_peek(module, builder, node) {
            Some(place) => self.place_ty(builder, &place),
            None => MirTy::Error,
        }
    }

    fn lower_place_peek(&self, module: ModuleId, builder: &Builder, node: NodeId) -> Option<Place> {
        // Read-only place resolution for typing: locals and fields only.
        let tree = self.tree(module);
        let source = self.source(module);
        match tree.kind(node) {
            NodeKind::PathExpr => {
                let segments: Vec<String> = syntax::path_segments(tree, source, node)
                    .into_iter()
                    .map(|(text, _, _)| text)
                    .collect();
                if segments.len() == 1 {
                    builder
                        .lookup(&segments[0])
                        .map(|binding| Place::Local(binding.local))
                } else {
                    None
                }
            }
            NodeKind::FieldExpr => {
                let base_node = syntax::child_nodes(tree, node).first().copied()?;
                let base_place = self.lower_place_peek(module, builder, base_node)?;
                let base_ty = self.place_ty(builder, &base_place);
                let (field_name, _) = field_token(tree, source, node)?;
                let index = match base_ty.deref_ref() {
                    MirTy::Tuple(_) => field_name.parse::<usize>().ok()?,
                    MirTy::Adt { id, .. } => self
                        .checker
                        .adts
                        .get(id.0 as usize)?
                        .fields
                        .iter()
                        .position(|field| field.name == field_name)?,
                    _ => return None,
                };
                Some(Place::Field(Box::new(base_place), index))
            }
            NodeKind::Paren => {
                let inner = syntax::child_nodes(tree, node).first().copied()?;
                self.lower_place_peek(module, builder, inner)
            }
            _ => None,
        }
    }
}

fn first_ident_token(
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

fn field_token(tree: &zyl_parser::Tree, source: &str, node: NodeId) -> Option<(String, Span)> {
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

fn whole_args(ty: &MirTy, adt: AdtId) -> Vec<MirTy> {
    match ty {
        MirTy::Adt { id, args, .. } if *id == adt => args.clone(),
        _ => Vec::new(),
    }
}

impl<'g> Lowerer<'g> {
    fn lower_expr(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        expected: Option<MirTy>,
    ) -> LocalId {
        let tree = self.tree(module);
        let span = tree.span(node);
        match tree.kind(node) {
            NodeKind::Literal => self.lower_literal(module, builder, node, expected),
            NodeKind::InterpolatedString => {
                self.lower_interpolated_string(module, builder, node, expected)
            }
            NodeKind::PathExpr => self.lower_path_value(module, builder, node, expected),
            NodeKind::Block => self.lower_block(module, builder, node, expected),
            NodeKind::Paren => {
                let inner = syntax::child_nodes(tree, node);
                match inner.first() {
                    Some(child) => self.lower_expr(module, builder, *child, expected),
                    None => self.unit_local(builder, span),
                }
            }
            NodeKind::Tuple => {
                let elems: Vec<LocalId> = syntax::child_nodes(tree, node)
                    .into_iter()
                    .map(|child| self.lower_expr(module, builder, child, None))
                    .collect();
                let ty = MirTy::Tuple(elems.iter().map(|local| builder.local_ty(*local)).collect());
                builder.assign_new(ty, Rvalue::Tuple(elems), span)
            }
            NodeKind::Array => self.lower_array(module, builder, node, expected),
            NodeKind::StructLiteral => self.lower_struct_literal(module, builder, node, expected),
            NodeKind::Call => self.lower_call(module, builder, node, expected),
            NodeKind::FieldExpr | NodeKind::Index => {
                // `.await` on a join handle joins the task. The base
                // may be a call result (`f(x).await`), not a place:
                // materialize it into a temp first.
                if tree.kind(node) == NodeKind::FieldExpr
                    && let Some(base_node) = syntax::child_nodes(tree, node).first().copied()
                    && let Some((field_name, _)) = field_token(tree, self.source(module), node)
                    && field_name == "await"
                    && let Some(place) =
                        self.lower_place(module, builder, base_node).or_else(|| {
                            let local = self.lower_expr(module, builder, base_node, None);
                            Some(Place::Local(local))
                        })
                    && matches!(self.place_ty(builder, &place).deref_ref(), MirTy::Adt { name, .. } if name == "JoinHandle")
                {
                    let elem_ty = match self.place_ty(builder, &place).deref_ref().clone() {
                        MirTy::Adt { args, .. } => args.first().cloned().unwrap_or(MirTy::Error),
                        _ => MirTy::Error,
                    };
                    return builder.assign_new(elem_ty, Rvalue::ThreadJoin { handle: place }, span);
                }
                match self.lower_place(module, builder, node) {
                    Some(place) => {
                        let ty = self.place_ty(builder, &place);
                        self.copy_place(builder, &place, ty, span)
                    }
                    None => builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span),
                }
            }
            NodeKind::Binary => self.lower_binary(module, builder, node, expected),
            NodeKind::Unary => self.lower_unary(module, builder, node, expected),
            NodeKind::Range => self.lower_range(module, builder, node, expected),
            NodeKind::If => self.lower_if(module, builder, node, expected),
            NodeKind::Match => self.lower_match(module, builder, node, expected),
            NodeKind::Loop => self.lower_loop(module, builder, node, expected),
            NodeKind::While => self.lower_while(module, builder, node),
            NodeKind::For => self.lower_for(module, builder, node),
            NodeKind::Return => {
                let children = syntax::child_nodes(tree, node);
                let ret = builder.ret.clone();
                let local = match children.first() {
                    Some(expr) => self.lower_expr(module, builder, *expr, Some(ret.clone())),
                    None => self.unit_local(builder, span),
                };
                // `ensures` checks run on the return value, before the
                // enclosing arenas are freed below.
                self.emit_contract_checks(module, builder, node, true, Some(local), &ret);
                // Scope-exit drops for every enclosing scope (locals
                // still live at the return), innermost first — they
                // must run while arena values they may read are alive.
                builder.emit_all_scope_drops();
                // Free enclosing arenas on the return path too; returning
                // an arena value itself is E4007 in the borrow checker.
                for (_, handle) in self.arenas.clone() {
                    builder.blocks[builder.current.0 as usize]
                        .stmts
                        .push(Stmt::FreeArena {
                            local: handle,
                            span,
                        });
                }
                builder.terminate(Terminator::Return(Some(local)));
                self.unit_local(builder, span)
            }
            NodeKind::Break => self.lower_break(module, builder, node),
            NodeKind::Continue => {
                let tree = self.tree(module);
                let label = label_token(tree, self.source(module), node);
                let frame = find_loop(builder, label.as_deref())
                    .map(|frame| (frame.header, frame.arena_depth));
                match frame {
                    Some((header, arena_depth)) => {
                        self.free_arenas_since(builder, arena_depth, span);
                        builder.goto(header);
                    }
                    None => builder.goto(BlockId(0)),
                }
                self.unit_local(builder, span)
            }
            NodeKind::Closure => self.lower_closure_expr(module, builder, node, expected, span),
            NodeKind::UnsafeBlock => match block_child(tree, node) {
                Some(block) => self.lower_block(module, builder, block, expected),
                None => self.unit_local(builder, span),
            },
            NodeKind::ArenaBlock => {
                // `arena name { ... }`: create the arena, lower the block
                // with the name bound, then free everything wholesale.
                let handle_ty = MirTy::RawPtr {
                    mutable: true,
                    inner: Box::new(MirTy::U8),
                };
                let handle = builder.assign_new(handle_ty, Rvalue::ArenaNew, span);
                let name = arena_local_name(self, module, node);
                self.arenas.push((name, handle));
                let result = match block_child(tree, node) {
                    Some(block) => self.lower_block(module, builder, block, expected),
                    None => self.unit_local(builder, span),
                };
                self.arenas.pop();
                if !builder.terminated() {
                    builder.blocks[builder.current.0 as usize]
                        .stmts
                        .push(Stmt::FreeArena {
                            local: handle,
                            span,
                        });
                }
                result
            }
            NodeKind::UncheckedBlock => {
                let previous = builder.unchecked;
                builder.unchecked = true;
                let result = match block_child(tree, node) {
                    Some(block) => self.lower_block(module, builder, block, expected),
                    None => self.unit_local(builder, span),
                };
                builder.unchecked = previous;
                result
            }
            _ => builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span),
        }
    }

    /// `"...${expr}..."` desugars to concatenation: literal chunks and
    /// `to_string()` of each interpolated expression, appended with
    /// `StrPushStr` in source order (DESIGN §3).
    fn lower_interpolated_string(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        expected: Option<MirTy>,
    ) -> LocalId {
        let tree = self.tree(module);
        let source = self.source(module);
        let span = tree.span(node);
        let elements: Vec<Element> = tree.children(node).to_vec();
        let mut result: Option<LocalId> = None;
        for element in elements {
            match element {
                Element::Token(token_id) => {
                    let token = tree.token(token_id);
                    if token.kind != TokenKind::Str {
                        continue;
                    }
                    let text = decode_interp_chunk(token.text(source));
                    let part =
                        self.const_local(builder, Constant::Str(text), MirTy::String, token.span);
                    result = Some(match result {
                        None => part,
                        Some(acc) => builder.assign_new(
                            MirTy::String,
                            Rvalue::StrPushStr {
                                string: Place::Local(acc),
                                src: part,
                            },
                            token.span,
                        ),
                    });
                }
                Element::Node(child) => {
                    let local = self.lower_expr(module, builder, child, None);
                    let ty = builder.local_ty(local).clone();
                    let part = match &ty {
                        MirTy::String | MirTy::Str => local,
                        MirTy::Ref { inner, .. } if matches!(&**inner, MirTy::Str) => local,
                        MirTy::Ref { inner, .. } if matches!(&**inner, MirTy::String) => {
                            let ref_str = MirTy::Ref {
                                mutable: false,
                                inner: Box::new(MirTy::Str),
                            };
                            builder.assign_new(
                                ref_str,
                                Rvalue::StrAsStr {
                                    string: Place::Local(local),
                                },
                                span,
                            )
                        }
                        _ => builder.assign_new(
                            MirTy::String,
                            Rvalue::ToString { value: local },
                            span,
                        ),
                    };
                    let acc = match result {
                        Some(acc) => acc,
                        None => self.const_local(
                            builder,
                            Constant::Str(String::new()),
                            MirTy::String,
                            span,
                        ),
                    };
                    result = Some(builder.assign_new(
                        MirTy::String,
                        Rvalue::StrPushStr {
                            string: Place::Local(acc),
                            src: part,
                        },
                        span,
                    ));
                }
            }
        }
        let result = match result {
            Some(local) => local,
            None => {
                return self.const_local(
                    builder,
                    Constant::Str(String::new()),
                    MirTy::String,
                    span,
                );
            }
        };
        // A `&str` context takes the fat view of the owned result.
        match &expected {
            Some(MirTy::Ref { inner, .. }) if matches!(&**inner, MirTy::Str) => {
                let ty = expected.clone().unwrap();
                builder.assign_new(
                    ty,
                    Rvalue::StrAsStr {
                        string: Place::Local(result),
                    },
                    span,
                )
            }
            Some(MirTy::Ref { mutable, .. }) => {
                let ty = expected.clone().unwrap();
                builder.assign_new(
                    ty,
                    Rvalue::Ref {
                        place: Place::Local(result),
                        mutable: *mutable,
                    },
                    span,
                )
            }
            _ => result,
        }
    }

    fn lower_literal(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        expected: Option<MirTy>,
    ) -> LocalId {
        let tree = self.tree(module);
        let source = self.source(module);
        let span = tree.span(node);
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
            return self.unit_local(builder, span);
        };
        match token.kind {
            TokenKind::Int => {
                let ty = expected.filter(|ty| ty.is_integral()).unwrap_or(MirTy::Int);
                let value = zyl_lexer::literal::parse_int(token.text(source)).unwrap_or(0);
                self.int_const(builder, value, ty, token.span)
            }
            TokenKind::Float => {
                let ty = expected.filter(|ty| ty.is_float()).unwrap_or(MirTy::Float);
                let value = zyl_lexer::literal::parse_float(token.text(source)).unwrap_or(0.0);
                self.const_local(builder, Constant::Float(value), ty, token.span)
            }
            TokenKind::Char => {
                let body = &token.text(source)[1..token.text(source).len() - 1];
                let ch = zyl_lexer::literal::char_value(body).unwrap_or('\0');
                self.const_local(builder, Constant::Char(ch), MirTy::Char, token.span)
            }
            TokenKind::Str | TokenKind::RawStr | TokenKind::ByteStr => {
                let text = decode_string_token(token.text(source), token.kind);
                // `&str` parameters take a pointer to a fat temp.
                if matches!(expected.as_ref(), Some(MirTy::Ref { inner, .. }) if matches!(inner.as_ref(), MirTy::Str))
                {
                    let fat =
                        self.const_local(builder, Constant::Str(text), MirTy::Str, token.span);
                    let ty = expected.clone().unwrap();
                    return builder.assign_new(
                        ty,
                        Rvalue::Ref {
                            place: Place::Local(fat),
                            mutable: false,
                        },
                        token.span,
                    );
                }
                let ty = expected
                    .filter(|ty| matches!(ty, MirTy::String | MirTy::Str))
                    .unwrap_or(MirTy::String);
                self.const_local(builder, Constant::Str(text), ty, token.span)
            }
            TokenKind::Keyword(Keyword::True) => self.bool_const(builder, true, token.span),
            TokenKind::Keyword(Keyword::False) => self.bool_const(builder, false, token.span),
            _ => self.unit_local(builder, token.span),
        }
    }

    /// A free function used as a value (`let g = inc;`,
    /// `apply(inc, x)`): materialize it as a zero-capture closure
    /// object so `Callee::Local` calls work uniformly. Generic
    /// parameters bind from the expected `fn(...)` type when
    /// present (the `Vec::new()` annotation convention); extern
    /// and intrinsic items keep the old unit fallback (they have
    /// no synthetic body to call through an object).
    fn make_fn_value(
        &mut self,
        builder: &mut Builder,
        fn_id: usize,
        expected: Option<MirTy>,
        span: Span,
    ) -> Option<LocalId> {
        let def = &self.checker.fns[fn_id];
        if def.is_extern || def.intrinsic || def.is_method {
            return None;
        }
        let sig = def.sig.clone();
        let mut bindings: HashMap<u32, MirTy> = HashMap::new();
        if let Some(MirTy::Fn(exp_params, exp_ret)) = &expected {
            for (param, actual) in sig.params.iter().zip(exp_params.iter()) {
                let formal = self.mir_ty_template(param.ty);
                unify_mir(&formal, actual, &mut bindings);
            }
            let formal_ret = self.mir_ty_template(sig.ret);
            unify_mir(&formal_ret, exp_ret, &mut bindings);
        }
        let count = self.checker.fn_scope_names(fn_id).len();
        let subst: Vec<MirTy> = (0..count)
            .map(|index| {
                bindings
                    .get(&(index as u32))
                    .cloned()
                    .unwrap_or(MirTy::Error)
            })
            .collect();
        let target_slot = self.instance_for(fn_id, subst.clone());
        let slot = self.instance_for_thunk(target_slot);
        let fn_ty = MirTy::Fn(
            sig.params
                .iter()
                .map(|param| self.mir_ty_template(param.ty).substitute(&subst))
                .collect(),
            Box::new(self.mir_ty_template(sig.ret).substitute(&subst)),
        );
        Some(builder.assign_new(
            fn_ty,
            Rvalue::MakeClosure {
                func: slot,
                captures: Vec::new(),
            },
            span,
        ))
    }

    fn lower_path_value(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        expected: Option<MirTy>,
    ) -> LocalId {
        let tree = self.tree(module);
        let source = self.source(module);
        let span = tree.span(node);
        let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, node)
            .into_iter()
            .map(|(text, span, _)| (text, span))
            .collect();
        if segments.is_empty() {
            return self.unit_local(builder, span);
        }
        if segments.len() == 1 {
            let (name, name_span) = &segments[0];
            if let Some(binding) = builder.lookup(name) {
                let local = binding.local;
                // Captured `&mut` values read through the reference
                // unless the expected type is the reference itself.
                if self.capture_refs.contains(name.as_str())
                    && let MirTy::Ref { inner, .. } = &binding.ty
                    && expected.as_ref() != Some(&binding.ty)
                {
                    let inner = (**inner).clone();
                    return builder.assign_new(
                        inner.clone(),
                        Rvalue::Deref(Place::Local(local)),
                        *name_span,
                    );
                }
                let is_copy = mir_is_copy(&binding.ty);
                if !is_copy {
                    builder.moved.insert(local);
                }
                return self.copy_place(builder, &Place::Local(local), binding.ty, *name_span);
            }
            if self
                .checker
                .consts
                .iter()
                .any(|def| def.module == module && def.name == *name)
                && let Some(local) = self.lower_const_init(module, builder, name, span)
            {
                return local;
            }
            if let Some((adt, index)) = self.checker.resolve_bare_variant(module, name) {
                return self.variant_no_payload(module, builder, adt, index, expected, span);
            }
            self.checker.current_module = module;
            let resolved = self.checker.resolve_path(module, &segments, false);
            self.checker.current_module = self.graph.root;
            if let Some(Resolved::Fn(fn_id)) = resolved
                && let Some(local) = self.make_fn_value(builder, fn_id, expected, span)
            {
                return local;
            }
            return builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span);
        }
        if segments[0].0 == "Self"
            && let Some(adt) = builder.self_adt
            && segments.len() == 2
            && let Some(index) = self
                .checker
                .adts
                .get(adt.0 as usize)
                .and_then(|def| variant_index_of(def, &segments[1].0))
        {
            return self.variant_no_payload(module, builder, adt, index, expected, span);
        }
        self.checker.current_module = module;
        let resolved = self.checker.resolve_path(module, &segments, false);
        self.checker.current_module = self.graph.root;
        match resolved {
            Some(Resolved::Variant { adt, index }) => {
                self.variant_no_payload(module, builder, adt, index, expected, span)
            }
            Some(Resolved::Const(id)) => {
                let (def_module, name) = (
                    self.checker.consts[id].module,
                    self.checker.consts[id].name.clone(),
                );
                self.lower_const_init(def_module, builder, &name, span)
                    .unwrap_or_else(|| {
                        builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span)
                    })
            }
            Some(Resolved::Fn(fn_id)) => match self.make_fn_value(builder, fn_id, expected, span) {
                Some(local) => local,
                None => builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span),
            },
            _ => builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span),
        }
    }

    fn variant_no_payload(
        &self,
        _module: ModuleId,
        builder: &mut Builder,
        adt: AdtId,
        variant: usize,
        expected: Option<MirTy>,
        span: Span,
    ) -> LocalId {
        let whole = expected
            .filter(|ty| matches!(ty, MirTy::Adt { id, .. } if *id == adt))
            .unwrap_or_else(|| MirTy::Adt {
                id: adt,
                name: self.checker.adt_name(adt).to_string(),
                args: Vec::new(),
            });
        builder.assign_new(
            whole.clone(),
            Rvalue::Variant {
                adt,
                variant,
                ty: whole,
                fields: Vec::new(),
            },
            span,
        )
    }

    fn lower_const_init(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        name: &str,
        span: Span,
    ) -> Option<LocalId> {
        let id = self
            .checker
            .consts
            .iter()
            .position(|def| def.module == module && def.name == name)?;
        let node = self.checker.consts[id].node;
        let tree = self.tree(module);
        let mut after_eq = false;
        let mut init = None;
        for element in syntax::sig_children(tree, node) {
            match element {
                Element::Token(t) if tree.token(t).kind == TokenKind::Eq => after_eq = true,
                Element::Node(child) if after_eq && init.is_none() => init = Some(child),
                _ => {}
            }
        }
        let init = init?;
        let ty = self
            .checker
            .consts
            .get(id)
            .and_then(|def| def.ty)
            .map(|ty| self.mir_ty_clone(ty));
        let _ = span;
        Some(self.lower_expr(module, builder, init, ty))
    }

    fn lower_array(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        expected: Option<MirTy>,
    ) -> LocalId {
        let tree = self.tree(module);
        let children = syntax::child_nodes(tree, node);
        let span = tree.span(node);
        if syntax::has_direct_token(tree, node, TokenKind::Semi) {
            let (Some(value_node), Some(count_node)) =
                (children.first().copied(), children.get(1).copied())
            else {
                return self.unit_local(builder, span);
            };
            let elem_ty = match &expected {
                Some(MirTy::Array(elem, _)) => Some((**elem).clone()),
                _ => None,
            };
            let value = self.lower_expr(module, builder, value_node, elem_ty.clone());
            let count_text = literal_int_text(self.tree(module), self.source(module), count_node);
            let count: u64 = count_text
                .and_then(|text| zyl_lexer::literal::parse_int(&text))
                .filter(|value| *value <= u64::MAX as u128)
                .map(|value| value as u64)
                .unwrap_or(0);
            let elem_ty = elem_ty.unwrap_or_else(|| builder.local_ty(value));
            let elems = vec![value; count as usize];
            let ty = MirTy::Array(Box::new(elem_ty), count);
            return builder.assign_new(ty, Rvalue::Array(elems), span);
        }
        let expected_elem = match &expected {
            Some(MirTy::Array(elem, _)) => Some((**elem).clone()),
            _ => None,
        };
        let mut elems = Vec::new();
        let mut elem_ty = expected_elem;
        for child in &children {
            let local = self.lower_expr(module, builder, *child, elem_ty.clone());
            if elem_ty.is_none() {
                elem_ty = Some(builder.local_ty(local));
            }
            elems.push(local);
        }
        let ty = MirTy::Array(
            Box::new(elem_ty.unwrap_or(MirTy::Error)),
            elems.len() as u64,
        );
        builder.assign_new(ty, Rvalue::Array(elems), span)
    }

    fn lower_range(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        expected: Option<MirTy>,
    ) -> LocalId {
        let tree = self.tree(module);
        let children = syntax::child_nodes(tree, node);
        let span = tree.span(node);
        let inclusive = syntax::has_direct_token(tree, node, TokenKind::DotDotEq);
        let elem_from_expected = match &expected {
            Some(MirTy::Adt { args, .. }) => args.first().cloned(),
            _ => None,
        };
        let start = match children.first() {
            Some(child) => self.lower_expr(module, builder, *child, elem_from_expected.clone()),
            None => {
                let ty = elem_from_expected.clone().unwrap_or(MirTy::Int);
                self.int_const(builder, 0, ty, span)
            }
        };
        let elem_ty = elem_from_expected.unwrap_or_else(|| builder.local_ty(start));
        let end = match children.get(1) {
            Some(child) => self.lower_expr(module, builder, *child, Some(elem_ty.clone())),
            None => {
                let max = elem_ty.int_range().map(|(_, max)| max).unwrap_or(0);
                self.int_const(builder, max, elem_ty.clone(), span)
            }
        };
        let range_id = self.checker.prelude_id("Range").unwrap_or(AdtId(u32::MAX));
        let ty = MirTy::Adt {
            id: range_id,
            name: "Range".to_string(),
            args: vec![elem_ty.clone()],
        };
        builder.assign_new(
            ty,
            Rvalue::Range {
                start,
                end,
                inclusive,
                elem: elem_ty,
            },
            span,
        )
    }
}

/// Names bound by a pattern (binding patterns and destructuring).
fn collect_pattern_bindings(
    lowerer: &Lowerer,
    module: ModuleId,
    pattern: NodeId,
    out: &mut std::collections::HashSet<String>,
) {
    let tree = lowerer.checker.tree_of(module);
    let source = lowerer.checker.source_of(module);
    let mut stack = vec![pattern];
    while let Some(node) = stack.pop() {
        match tree.kind(node) {
            NodeKind::BindingPattern => {
                if let Some((name, _)) = first_ident_token(tree, source, node) {
                    out.insert(name);
                }
            }
            _ => stack.extend(syntax::child_nodes(tree, node)),
        }
    }
}

/// Every name bound inside `root` (lets, loop variables, match
/// bindings, nested closure params): these shadow captures.
fn collect_bound_names(
    lowerer: &Lowerer,
    module: ModuleId,
    root: NodeId,
    out: &mut std::collections::HashSet<String>,
) {
    let tree = lowerer.checker.tree_of(module);
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match tree.kind(node) {
            NodeKind::LetStmt => {
                // Pattern is the first non-type child before `=`.
                let mut after_colon = false;
                for element in syntax::sig_children(tree, node) {
                    match element {
                        Element::Token(t) if tree.token(t).kind == TokenKind::Colon => {
                            after_colon = true;
                        }
                        Element::Node(child) => {
                            if after_colon && zyl_sema::check::is_type_kind(tree.kind(child)) {
                                continue;
                            }
                            collect_pattern_bindings(lowerer, module, child, out);
                            break;
                        }
                        _ => {}
                    }
                }
            }
            NodeKind::MatchArm => {
                if let Some(pattern) = syntax::child_nodes(tree, node).first().copied() {
                    // Skip guard/body: only the pattern binds.
                    collect_pattern_bindings(lowerer, module, pattern, out);
                }
            }
            NodeKind::Closure => {
                // Nested closure params bind inside it; its body is
                // walked for lets like any other block. Its own
                // captures are handled when it is lifted.
                if let Some(list) = syntax::first_child_of_kind(tree, node, NodeKind::ParamList) {
                    for param in syntax::child_nodes_of_kind(tree, list, NodeKind::Param) {
                        let mut after_colon = false;
                        for element in syntax::sig_children(tree, param) {
                            match element {
                                Element::Token(t) if tree.token(t).kind == TokenKind::Colon => {
                                    after_colon = true;
                                }
                                Element::Node(child) if !after_colon => {
                                    collect_pattern_bindings(lowerer, module, child, out);
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            NodeKind::For => {
                if let Some(pattern) = syntax::child_nodes(tree, node).first().copied() {
                    collect_pattern_bindings(lowerer, module, pattern, out);
                }
            }
            _ => {}
        }
        stack.extend(syntax::child_nodes(tree, node));
    }
}

/// Single-segment path uses in first-use order.
fn collect_path_uses(lowerer: &Lowerer, module: ModuleId, root: NodeId, out: &mut Vec<String>) {
    let tree = lowerer.checker.tree_of(module);
    let source = lowerer.checker.source_of(module);
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if tree.kind(node) == NodeKind::PathExpr {
            let segments = syntax::path_segments(tree, source, node);
            if segments.len() == 1 {
                out.push(segments[0].0.clone());
                continue;
            }
        }
        let children = syntax::child_nodes(tree, node);
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
}

fn block_child(tree: &zyl_parser::Tree, node: NodeId) -> Option<NodeId> {
    syntax::child_nodes(tree, node)
        .into_iter()
        .find(|child| tree.kind(*child) == NodeKind::Block)
}

/// The name in `arena name { ... }` (first identifier child), for MIR
/// lookup of `new_in(&name, ...)`.
fn arena_local_name(lowerer: &Lowerer, module: ModuleId, node: NodeId) -> String {
    let tree = lowerer.checker.tree_of(module);
    let source = lowerer.checker.source_of(module);
    for element in syntax::sig_children(tree, node) {
        if let Element::Token(t) = element {
            let token = tree.token(t);
            if token.kind == TokenKind::Ident {
                return token.text(source).to_string();
            }
        }
    }
    String::new()
}

/// First identifier token in a subtree (for `new_in(&arena, ...)`).
fn first_ident_in(lowerer: &Lowerer, module: ModuleId, node: NodeId) -> Option<String> {
    let tree = lowerer.checker.tree_of(module);
    let source = lowerer.checker.source_of(module);
    for element in syntax::sig_children(tree, node) {
        match element {
            Element::Token(t) => {
                let token = tree.token(t);
                if token.kind == TokenKind::Ident {
                    return Some(token.text(source).to_string());
                }
            }
            Element::Node(child) => {
                if let Some(found) = first_ident_in(lowerer, module, child) {
                    return Some(found);
                }
            }
        }
    }
    None
}

/// Parse a `Contract` node into `(word, expr)`: word is the first
/// significant token (`requires`/`ensures`/`invariant`), expr its first
/// child expression.
fn clause_parts(lowerer: &Lowerer, module: ModuleId, node: NodeId) -> Option<(String, NodeId)> {
    let tree = lowerer.checker.tree_of(module);
    let source = lowerer.checker.source_of(module);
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
    match (word, expr) {
        (Some(word), Some(expr)) => Some((word, expr)),
        _ => None,
    }
}

fn label_token(tree: &zyl_parser::Tree, source: &str, node: NodeId) -> Option<String> {
    for element in syntax::sig_children(tree, node) {
        if let Element::Token(t) = element {
            let token = tree.token(t);
            if token.kind == TokenKind::Label {
                return Some(token.text(source).trim_start_matches('\'').to_string());
            }
        }
    }
    None
}

fn find_loop<'a>(builder: &'a Builder, label: Option<&str>) -> Option<&'a LoopFrame> {
    builder.loops.iter().rev().find(|frame| match label {
        Some(label) => frame.label.as_deref() == Some(label),
        None => true,
    })
}

fn literal_int_text(tree: &zyl_parser::Tree, source: &str, node: NodeId) -> Option<String> {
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

fn decode_string_token(text: &str, kind: TokenKind) -> String {
    if kind == TokenKind::RawStr
        || (text.starts_with('r') || text.starts_with("br")) && text.contains('"')
    {
        // Raw forms: strip prefix up to the first quote and the closing
        // quote plus hashes at the end.
        if let Some(first) = text.find('"')
            && let Some(last) = text.rfind('"')
            && last > first
        {
            return text[first + 1..last].to_string();
        }
    }
    if text.starts_with('b') && text.len() >= 2 && text.as_bytes()[1] == b'"' {
        return decode_escapes(&text[2..text.len() - 1]);
    }
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        return decode_escapes(&text[1..text.len() - 1]);
    }
    text.to_string()
}

impl<'g> Lowerer<'g> {
    /// Resolve an operator-trait method for a concrete receiver type:
    /// `(fn_id, trait_impl)` only when the method comes from the named
    /// prelude trait's impl (never an inherent method).
    fn resolve_operator(
        &mut self,
        recv_ty: &MirTy,
        trait_name: &str,
        method: &str,
    ) -> Option<(usize, Option<usize>)> {
        let trait_id = self.checker.prelude_traits.get(trait_name).copied()?;
        let (fn_id, trait_impl) = self.resolve_call_method(recv_ty, method)?;
        if self.checker.fns[fn_id].trait_id == Some(trait_id) {
            Some((fn_id, trait_impl))
        } else {
            None
        }
    }

    /// Receiver argument for an operator call: by-value is the value
    /// itself; `&self`/`&mut self` reborrows the receiver place (or passes
    /// an existing reference through).
    fn operator_receiver_arg(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        recv_node: Option<NodeId>,
        recv_local: LocalId,
        kind: zyl_sema::check::ParamKind,
        span: Span,
    ) -> LocalId {
        let mutable = kind == zyl_sema::check::ParamKind::SelfMutRef;
        if kind == zyl_sema::check::ParamKind::Normal {
            return recv_local;
        }
        if kind == zyl_sema::check::ParamKind::SelfValue {
            return recv_local;
        }
        if matches!(builder.local_ty(recv_local), MirTy::Ref { .. }) {
            return recv_local;
        }
        if let Some(node) = recv_node
            && let Some(place) = self.lower_place(module, builder, node)
        {
            let inner = self.place_ty(builder, &place);
            if !matches!(inner, MirTy::Ref { .. }) {
                // `lower_binary` already materialized the receiver
                // value into `recv_local` (a `Use` copy for variable
                // receivers). Borrowing the place makes that copy
                // dead — and worse, it reads as a move of the
                // receiver to the borrow checker and interpreter.
                // Retract it when it is still the last statement.
                let block = &mut builder.blocks[builder.current.0 as usize];
                if matches!(
                    block.stmts.last(),
                    Some(Stmt::Assign {
                        place: Place::Local(id),
                        value: Rvalue::Use(src),
                        ..
                    }) if *id == recv_local && *src != recv_local
                ) {
                    block.stmts.pop();
                }
                let ty = MirTy::Ref {
                    mutable,
                    inner: Box::new(inner),
                };
                return builder.assign_new(ty, Rvalue::Ref { place, mutable }, span);
            }
        }
        recv_local
    }

    /// Argument for a `&T`/`&mut T` normal parameter (operator rhs):
    /// reborrow the argument place when possible.
    fn operator_ref_arg(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        mutable: bool,
        span: Span,
    ) -> LocalId {
        if let Some(place) = self.lower_place(module, builder, node) {
            let inner = self.place_ty(builder, &place);
            if !matches!(inner, MirTy::Ref { .. }) {
                let ty = MirTy::Ref {
                    mutable,
                    inner: Box::new(inner),
                };
                return builder.assign_new(ty, Rvalue::Ref { place, mutable }, span);
            }
            // Place already holds a reference: load and pass it through.
            let local = self.lower_expr(module, builder, node, None);
            return local;
        }
        self.lower_expr(module, builder, node, None)
    }

    /// Emit a direct call to an operator impl method.
    #[allow(clippy::too_many_arguments)]
    fn call_operator(
        &mut self,
        builder: &mut Builder,
        fn_id: usize,
        trait_impl: Option<usize>,
        method_name: &str,
        recv_arg: LocalId,
        args: Vec<LocalId>,
        result_ty: MirTy,
        span: Span,
    ) -> LocalId {
        let concrete = builder.local_ty(recv_arg).deref_ref().clone();
        let slot = self
            .slot_for_method(fn_id, trait_impl, &concrete, method_name)
            .unwrap_or(0);
        let mut all_args = vec![recv_arg];
        all_args.extend(args);
        builder.assign_new(
            result_ty.clone(),
            Rvalue::Call {
                callee: Callee::Fn(slot),
                args: all_args,
                ty: result_ty,
            },
            span,
        )
    }

    fn lower_binary(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        expected: Option<MirTy>,
    ) -> LocalId {
        let tree = self.tree(module);
        let _source = self.source(module);
        let span = tree.span(node);
        let children = syntax::child_nodes(tree, node);
        let (Some(lhs_node), Some(rhs_node)) =
            (children.first().copied(), children.get(1).copied())
        else {
            return self.unit_local(builder, span);
        };
        let op_token = syntax::sig_children(tree, node)
            .into_iter()
            .find_map(|element| {
                if let Element::Token(t) = element {
                    let token = tree.token(t);
                    if zyl_parser::prec::infix_binding(token.kind).is_some() {
                        return Some(token);
                    }
                }
                None
            });
        let Some(op_token) = op_token else {
            return self.unit_local(builder, span);
        };

        if op_token.kind == TokenKind::Keyword(Keyword::As) {
            let from = self.lower_expr(module, builder, lhs_node, None);
            self.checker.current_module = module;
            let ty_id = self.resolve_body_ty(module, rhs_node);
            self.checker.current_module = self.graph.root;
            let ty = self.mir_ty(ty_id);
            // Boxing cast: heap-allocate the concrete value.
            if let MirTy::Adt { name, args, .. } = &ty
                && name == "Box"
                && args.len() == 1
            {
                let from_ty = builder.local_ty(from);
                let vtable = match &args[0] {
                    MirTy::Dyn { trait_id, .. } => Some(self.vtable_for(*trait_id, &from_ty)),
                    _ => None,
                };
                return builder.assign_new(
                    ty.clone(),
                    Rvalue::BoxCast {
                        operand: from,
                        vtable,
                        self_ty: from_ty,
                        ty: ty.clone(),
                    },
                    span,
                );
            }
            // Unsizing cast to `dyn`: build the fat pointer (data + vtable).
            let target_is_dyn = matches!(ty, MirTy::Dyn { .. });
            if target_is_dyn {
                let MirTy::Dyn { trait_id, .. } = &ty else {
                    unreachable!()
                };
                let trait_id = *trait_id;
                let from_ty = builder.local_ty(from);
                let concrete = from_ty.deref_ref().clone();
                let vtable = self.vtable_for(trait_id, &concrete);
                return builder.assign_new(
                    ty.clone(),
                    Rvalue::DynCast {
                        operand: from,
                        vtable,
                    },
                    span,
                );
            }
            return builder.assign_new(ty.clone(), Rvalue::Cast { operand: from, ty }, span);
        }

        if zyl_parser::prec::is_assignment(op_token.kind) {
            return self.lower_assignment(
                module,
                builder,
                node,
                lhs_node,
                rhs_node,
                op_token.kind,
                span,
            );
        }

        if matches!(op_token.kind, TokenKind::AmpAmp | TokenKind::PipePipe) {
            return self.lower_logic(
                module,
                builder,
                lhs_node,
                rhs_node,
                op_token.kind == TokenKind::AmpAmp,
                span,
            );
        }

        let lhs = self.lower_expr(module, builder, lhs_node, expected.clone());
        let lhs_ty = builder.local_ty(lhs);
        // Operator traits: dispatch to the prelude trait impl when the
        // receiver is a user (ADT) type implementing it.
        let operator_spec: Option<(&str, &str)> = match op_token.kind {
            TokenKind::Plus => Some(("Add", "add")),
            TokenKind::Minus => Some(("Sub", "sub")),
            TokenKind::Star => Some(("Mul", "mul")),
            TokenKind::Slash => Some(("Div", "div")),
            TokenKind::Percent => Some(("Rem", "rem")),
            TokenKind::EqEq | TokenKind::BangEq => Some(("Eq", "eq")),
            TokenKind::Lt | TokenKind::LtEq | TokenKind::Gt | TokenKind::GtEq => {
                Some(("Ord", "cmp"))
            }
            _ => None,
        };
        if let Some((trait_name, method)) = operator_spec {
            let recv_deref = lhs_ty.deref_ref().clone();
            if recv_deref.adt().is_some()
                && let Some((fn_id, trait_impl)) =
                    self.resolve_operator(&recv_deref, trait_name, method)
            {
                let sig = self.checker.fns[fn_id].sig.clone();
                let self_kind = sig
                    .params
                    .first()
                    .map(|param| param.kind)
                    .unwrap_or(zyl_sema::check::ParamKind::Normal);
                let recv_arg = self.operator_receiver_arg(
                    module,
                    builder,
                    Some(lhs_node),
                    lhs,
                    self_kind,
                    span,
                );
                let rhs_param_ty = sig.params.get(1).map(|param| self.mir_ty_clone(param.ty));
                let rhs_arg = match rhs_param_ty {
                    Some(MirTy::Ref { mutable, .. }) => {
                        self.operator_ref_arg(module, builder, rhs_node, mutable, span)
                    }
                    Some(ty) => self.lower_expr(module, builder, rhs_node, Some(ty)),
                    None => self.lower_expr(module, builder, rhs_node, None),
                };
                return match op_token.kind {
                    TokenKind::EqEq => self.call_operator(
                        builder,
                        fn_id,
                        trait_impl,
                        method,
                        recv_arg,
                        vec![rhs_arg],
                        MirTy::Bool,
                        span,
                    ),
                    TokenKind::BangEq => {
                        let eq = self.call_operator(
                            builder,
                            fn_id,
                            trait_impl,
                            method,
                            recv_arg,
                            vec![rhs_arg],
                            MirTy::Bool,
                            span,
                        );
                        builder.assign_new(
                            MirTy::Bool,
                            Rvalue::Unary {
                                op: UnOp::Not,
                                operand: eq,
                                ty: MirTy::Bool,
                            },
                            span,
                        )
                    }
                    TokenKind::Lt | TokenKind::LtEq | TokenKind::Gt | TokenKind::GtEq => {
                        let cmp = self.call_operator(
                            builder,
                            fn_id,
                            trait_impl,
                            method,
                            recv_arg,
                            vec![rhs_arg],
                            MirTy::Int,
                            span,
                        );
                        let zero = self.int_const(builder, 0, MirTy::Int, span);
                        builder.assign_new(
                            MirTy::Bool,
                            Rvalue::Binary {
                                op: binop_of(op_token.kind).unwrap_or(BinOp::Lt),
                                lhs: cmp,
                                rhs: zero,
                                checked: false,
                                ty: MirTy::Int,
                            },
                            span,
                        )
                    }
                    _ => self.call_operator(
                        builder,
                        fn_id,
                        trait_impl,
                        method,
                        recv_arg,
                        vec![rhs_arg],
                        lhs_ty.clone(),
                        span,
                    ),
                };
            }
        }
        let rhs_expected = if (op_token.kind == TokenKind::EqEq
            || op_token.kind == TokenKind::BangEq)
            && matches!(lhs_ty, MirTy::RawPtr { .. })
        {
            // `p != 0`: the zero literal stays an integer here; it is
            // cast to the pointer type below.
            None
        } else {
            Some(lhs_ty.clone())
        };
        let rhs = self.lower_expr(module, builder, rhs_node, rhs_expected);
        let (lhs, rhs, lhs_ty) = if matches!(op_token.kind, TokenKind::EqEq | TokenKind::BangEq) {
            let rhs_ty = builder.local_ty(rhs);
            if matches!(lhs_ty, MirTy::RawPtr { .. }) && rhs_ty.is_integral() {
                let casted = builder.assign_new(
                    lhs_ty.clone(),
                    Rvalue::Cast {
                        operand: rhs,
                        ty: lhs_ty.clone(),
                    },
                    span,
                );
                (lhs, casted, lhs_ty.clone())
            } else if matches!(rhs_ty, MirTy::RawPtr { .. }) && lhs_ty.is_integral() {
                let casted = builder.assign_new(
                    rhs_ty.clone(),
                    Rvalue::Cast {
                        operand: lhs,
                        ty: rhs_ty.clone(),
                    },
                    span,
                );
                (casted, rhs, rhs_ty)
            } else {
                (lhs, rhs, lhs_ty.clone())
            }
        } else {
            (lhs, rhs, lhs_ty.clone())
        };
        let op = binop_of(op_token.kind).unwrap_or(BinOp::Add);
        // `p - q` over raw pointers is an `int` element distance,
        // not a pointer (sema types it so; MIR must agree).
        let ptr_diff = matches!(op, BinOp::Sub)
            && matches!(lhs_ty, MirTy::RawPtr { .. })
            && matches!(builder.local_ty(rhs), MirTy::RawPtr { .. });
        let result_ty = if op.is_comparison() {
            MirTy::Bool
        } else if ptr_diff {
            MirTy::Int
        } else {
            lhs_ty.clone()
        };
        builder.assign_new(
            result_ty,
            Rvalue::Binary {
                op,
                lhs,
                rhs,
                checked: !builder.unchecked,
                ty: if ptr_diff { MirTy::Int } else { lhs_ty },
            },
            span,
        )
    }

    fn lower_logic(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        lhs_node: NodeId,
        rhs_node: NodeId,
        is_and: bool,
        span: Span,
    ) -> LocalId {
        let result = builder.temp(MirTy::Bool, span);
        let lhs = self.lower_expr(module, builder, lhs_node, Some(MirTy::Bool));
        let rhs_block = builder.new_block();
        let short_block = builder.new_block();
        let merge = builder.new_block();
        if is_and {
            builder.emit(
                Place::Local(result),
                Rvalue::Const(Constant::Bool(false)),
                span,
            );
            builder.terminate(Terminator::Switch {
                value: lhs,
                cases: vec![(1, rhs_block)],
                default: short_block,
            });
        } else {
            builder.emit(
                Place::Local(result),
                Rvalue::Const(Constant::Bool(true)),
                span,
            );
            builder.terminate(Terminator::Switch {
                value: lhs,
                cases: vec![(1, short_block)],
                default: rhs_block,
            });
        }
        builder.set_current(rhs_block);
        let rhs = self.lower_expr(module, builder, rhs_node, Some(MirTy::Bool));
        if !builder.terminated() {
            builder.emit(Place::Local(result), Rvalue::Use(rhs), span);
            builder.goto(merge);
        }
        builder.set_current(short_block);
        builder.goto(merge);
        builder.set_current(merge);
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_assignment(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        _node: NodeId,
        lhs_node: NodeId,
        rhs_node: NodeId,
        op_kind: TokenKind,
        span: Span,
    ) -> LocalId {
        let Some(place) = self.lower_place(module, builder, lhs_node) else {
            self.lower_expr(module, builder, rhs_node, None);
            return self.unit_local(builder, span);
        };
        let target_ty = self.place_ty(builder, &place);
        if op_kind == TokenKind::Eq {
            let value = self.lower_expr(module, builder, rhs_node, Some(target_ty.clone()));
            // Drop-on-assign (DESIGN "Assignment: overwriting a
            // binding"): the replaced value drops before the store.
            // RHS lowers first, so self-assignment and
            // move-then-reassign land the target in the flow-insensitive
            // moved tracking and are skipped — leaking beats
            // double-dropping. Partially moved tuples drop only their
            // live fields. Compound assignment keeps its copy-out
            // semantics for now.
            builder.emit_drop_place_if_live(&place, &target_ty, span);
            builder.clear_moved_under(&place);
            builder.emit(place, Rvalue::Use(value), span);
            return self.unit_local(builder, span);
        }
        let current = self.copy_place(builder, &place, target_ty.clone(), span);
        let rhs = self.lower_expr(module, builder, rhs_node, Some(target_ty.clone()));
        // Compound assignment through an operator trait (`v += w`).
        let compound_spec: Option<(&str, &str)> = match op_kind {
            TokenKind::PlusEq => Some(("Add", "add")),
            TokenKind::MinusEq => Some(("Sub", "sub")),
            TokenKind::StarEq => Some(("Mul", "mul")),
            TokenKind::SlashEq => Some(("Div", "div")),
            TokenKind::PercentEq => Some(("Rem", "rem")),
            _ => None,
        };
        if let Some((trait_name, method)) = compound_spec
            && target_ty.deref_ref().adt().is_some()
            && let Some((fn_id, trait_impl)) =
                self.resolve_operator(&target_ty.deref_ref().clone(), trait_name, method)
        {
            let computed = self.call_operator(
                builder,
                fn_id,
                trait_impl,
                method,
                current,
                vec![rhs],
                target_ty.clone(),
                span,
            );
            builder.clear_moved_under(&place);
            builder.emit(place, Rvalue::Use(computed), span);
            return self.unit_local(builder, span);
        }
        let op = compound_base(op_kind).unwrap_or(BinOp::Add);
        let computed = builder.assign_new(
            target_ty.clone(),
            Rvalue::Binary {
                op,
                lhs: current,
                rhs,
                checked: !builder.unchecked,
                ty: target_ty,
            },
            span,
        );
        builder.clear_moved_under(&place);
        builder.emit(place, Rvalue::Use(computed), span);
        self.unit_local(builder, span)
    }

    fn lower_unary(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        expected: Option<MirTy>,
    ) -> LocalId {
        let tree = self.tree(module);
        let span = tree.span(node);
        let elements = syntax::sig_children(tree, node);
        let operand_node = syntax::child_nodes(tree, node).first().copied();
        let Some(operand_node) = operand_node else {
            return self.unit_local(builder, span);
        };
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
                        | TokenKind::Question
                ) {
                    return Some(token);
                }
            }
            None
        });
        let Some(op_token) = op_token else {
            return self.lower_expr(module, builder, operand_node, expected);
        };
        match op_token.kind {
            TokenKind::Question => {
                let operand = self.lower_expr(module, builder, operand_node, None);
                self.lower_try(module, builder, operand, span)
            }
            TokenKind::Amp => {
                let mutable = syntax::has_direct_kw(tree, node, Keyword::Mut);
                let Some(place) = self.lower_place(module, builder, operand_node) else {
                    let value = self.lower_expr(module, builder, operand_node, None);
                    let ty = MirTy::Ref {
                        mutable,
                        inner: Box::new(builder.local_ty(value)),
                    };
                    return builder.assign_new(
                        ty,
                        Rvalue::Ref {
                            place: Place::Local(value),
                            mutable,
                        },
                        span,
                    );
                };
                let inner = self.place_ty(builder, &place);
                // Unsizing: `&string` where `&str` is expected takes the
                // fat view (the `StrAsStr` value already is the `&str`).
                if inner == MirTy::String
                    && matches!(&expected, Some(MirTy::Ref { inner: expected_inner, .. }) if matches!(&**expected_inner, MirTy::Str))
                {
                    let ty = expected.clone().unwrap();
                    return builder.assign_new(
                        ty,
                        Rvalue::StrAsStr {
                            string: place.clone(),
                        },
                        span,
                    );
                }
                // Unsizing: `&array` where `&[T]` is expected materializes
                // a slice struct, then references it.
                let slice_elem = match &expected {
                    Some(MirTy::Ref {
                        inner: expected_inner,
                        ..
                    }) => match &**expected_inner {
                        MirTy::Slice(elem) => Some((**elem).clone()),
                        _ => None,
                    },
                    _ => None,
                };
                if let Some(elem) = slice_elem
                    && matches!(&inner, MirTy::Array(array_elem, _) if **array_elem == elem)
                {
                    let slice_ty = MirTy::Slice(Box::new(elem.clone()));
                    let slice_local = builder.assign_new(
                        slice_ty.clone(),
                        Rvalue::MakeSlice {
                            place: place.clone(),
                            elem: elem.clone(),
                        },
                        span,
                    );
                    let ty = MirTy::Ref {
                        mutable,
                        inner: Box::new(slice_ty),
                    };
                    return builder.assign_new(
                        ty,
                        Rvalue::Ref {
                            place: Place::Local(slice_local),
                            mutable,
                        },
                        span,
                    );
                }
                let ty = MirTy::Ref {
                    mutable,
                    inner: Box::new(inner),
                };
                builder.assign_new(ty, Rvalue::Ref { place, mutable }, span)
            }
            TokenKind::Star => match self.lower_place(module, builder, operand_node) {
                Some(place) => {
                    let inner = self.place_ty(builder, &place).deref_ref().clone();
                    let deref_place = Place::Deref(Box::new(place));
                    self.copy_place(builder, &deref_place, inner, span)
                }
                None => {
                    let value = self.lower_expr(module, builder, operand_node, None);
                    let inner = builder.local_ty(value).deref_ref().clone();
                    builder.assign_new(inner.clone(), Rvalue::Deref(Place::Local(value)), span)
                }
            },
            TokenKind::Minus | TokenKind::Bang | TokenKind::Tilde => {
                let operand = self.lower_expr(module, builder, operand_node, expected.clone());
                let ty = builder.local_ty(operand);
                if op_token.kind == TokenKind::Minus
                    && ty.deref_ref().adt().is_some()
                    && let Some((fn_id, trait_impl)) =
                        self.resolve_operator(&ty.deref_ref().clone(), "Neg", "neg")
                {
                    let sig = self.checker.fns[fn_id].sig.clone();
                    let self_kind = sig
                        .params
                        .first()
                        .map(|param| param.kind)
                        .unwrap_or(zyl_sema::check::ParamKind::Normal);
                    let recv_arg = self.operator_receiver_arg(
                        module,
                        builder,
                        Some(operand_node),
                        operand,
                        self_kind,
                        span,
                    );
                    return self.call_operator(
                        builder,
                        fn_id,
                        trait_impl,
                        "neg",
                        recv_arg,
                        Vec::new(),
                        ty.clone(),
                        span,
                    );
                }
                // `~x` on integers is `!x` bitwise; MIR spells it Not and
                // codegen interprets by operand type.
                let uop = if op_token.kind == TokenKind::Minus {
                    UnOp::Neg
                } else {
                    UnOp::Not
                };
                builder.assign_new(
                    ty.clone(),
                    Rvalue::Unary {
                        op: uop,
                        operand,
                        ty,
                    },
                    span,
                )
            }
            _ => self.lower_expr(module, builder, operand_node, expected),
        }
    }

    fn lower_try(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        operand: LocalId,
        span: Span,
    ) -> LocalId {
        let _ = module;
        let operand_ty = builder.local_ty(operand);
        let (adt, args) = match operand_ty.adt() {
            Some(pair) => pair,
            None => return builder.temp(MirTy::Error, span),
        };
        let adt_name = self.checker.adt_name(adt).to_string();
        let tag = builder.assign_new(MirTy::U8, Rvalue::EnumTag(operand), span);
        let ok_block = builder.new_block();
        let err_block = builder.new_block();
        let payload_ty = args.first().cloned().unwrap_or(MirTy::Error);
        let payload = builder.assign_new(
            payload_ty.clone(),
            Rvalue::EnumPayload {
                value: operand,
                variant: 0,
                index: 0,
            },
            span,
        );
        let _ = (ok_block, err_block);
        builder.terminate(Terminator::Switch {
            value: tag,
            cases: vec![(0, ok_block)],
            default: err_block,
        });
        // Error path: return the Err/None construction from this function.
        builder.set_current(err_block);
        let error_local = if adt_name == "Option" {
            let none_variant = self
                .checker
                .adts
                .get(adt.0 as usize)
                .and_then(|def| variant_index_of(def, "None"))
                .unwrap_or(1);
            builder.assign_new(
                builder.ret.clone(),
                Rvalue::Variant {
                    adt,
                    variant: none_variant,
                    ty: builder.ret.clone(),
                    fields: Vec::new(),
                },
                span,
            )
        } else {
            let err_variant = self
                .checker
                .adts
                .get(adt.0 as usize)
                .and_then(|def| variant_index_of(def, "Err"))
                .unwrap_or(1);
            // The Err payload has the *error* type (args[1]), not the
            // Ok payload extracted above for the success path.
            let err_ty = args.get(1).cloned().unwrap_or(MirTy::Error);
            let err_payload = builder.assign_new(
                err_ty,
                Rvalue::EnumPayload {
                    value: operand,
                    variant: err_variant,
                    index: 0,
                },
                span,
            );
            builder.assign_new(
                builder.ret.clone(),
                Rvalue::Variant {
                    adt,
                    variant: err_variant,
                    ty: builder.ret.clone(),
                    fields: vec![err_payload],
                },
                span,
            )
        };
        builder.terminate(Terminator::Return(Some(error_local)));
        builder.set_current(ok_block);
        payload
    }

    fn lower_call(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        expected: Option<MirTy>,
    ) -> LocalId {
        let tree = self.tree(module);
        let source = self.source(module);
        let span = tree.span(node);
        let children = syntax::child_nodes(tree, node);
        let Some((callee, args)) = children.split_first() else {
            return self.unit_local(builder, span);
        };
        if tree.kind(*callee) == NodeKind::FieldExpr {
            return self.lower_method_call(module, builder, node, *callee, args, span);
        }
        if tree.kind(*callee) == NodeKind::PathExpr {
            let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, *callee)
                .into_iter()
                .map(|(text, span, _)| (text, span))
                .collect();
            // `std::mem::size_of::<T>()` / `align_of::<T>()`.
            {
                let names: Vec<&str> = segments.iter().map(|(name, _)| name.as_str()).collect();
                let mem_name = match names.as_slice() {
                    ["std", "mem", name] | ["crate", "std", "mem", name] => Some(*name),
                    _ => None,
                };
                if matches!(mem_name, Some("size_of" | "align_of"))
                    && let Some(ga) =
                        syntax::first_child_of_kind(tree, *callee, NodeKind::GenericArgs)
                    && let Some(type_node) = syntax::child_nodes(tree, ga).first().copied()
                {
                    self.checker.current_module = module;
                    let ty_id = self.resolve_body_ty(module, type_node);
                    self.checker.current_module = self.graph.root;
                    let ty = self.mir_ty(ty_id);
                    return if mem_name == Some("size_of") {
                        builder.assign_new(MirTy::Int, Rvalue::SizeOf { ty }, span)
                    } else {
                        builder.assign_new(MirTy::Int, Rvalue::AlignOf { ty }, span)
                    };
                }
            }
            if segments.len() == 1 {
                if let Some(binding) = builder.lookup(&segments[0].0) {
                    let arg_locals: Vec<LocalId> = args
                        .iter()
                        .map(|arg| self.lower_expr(module, builder, *arg, None))
                        .collect();
                    let ty = match builder.local_ty(binding.local) {
                        MirTy::Fn(_, ret) => *ret,
                        _ => expected.unwrap_or(MirTy::Error),
                    };
                    return builder.assign_new(
                        ty.clone(),
                        Rvalue::Call {
                            callee: Callee::Local(binding.local),
                            args: arg_locals,
                            ty,
                        },
                        span,
                    );
                }
                if is_builtin_name(&segments[0].0)
                    && self.checker.lookup_item(module, &segments[0].0).is_none()
                {
                    return self.lower_builtin(module, builder, &segments[0].0, args, span);
                }
                if let Some((adt, index)) =
                    self.checker.resolve_bare_variant(module, &segments[0].0)
                {
                    return self
                        .lower_variant_call(module, builder, adt, index, args, expected, span);
                }
            }
            if segments.len() == 2
                && segments[0].0 == "Self"
                && let Some(adt) = builder.self_adt
                && let Some(index) = self
                    .checker
                    .adts
                    .get(adt.0 as usize)
                    .and_then(|def| variant_index_of(def, &segments[1].0))
            {
                return self.lower_variant_call(module, builder, adt, index, args, expected, span);
            }
            self.checker.current_module = module;
            let resolved = self.checker.resolve_path(module, &segments, false);
            self.checker.current_module = self.graph.root;
            match resolved {
                Some(Resolved::Fn(id)) => {
                    let sig = self.checker.fns[id].sig.clone();
                    let owns_body = {
                        let tree = self.checker.tree_of(self.checker.fns[id].module);
                        syntax::first_child_of_kind(
                            tree,
                            self.checker.fns[id].node,
                            NodeKind::Block,
                        )
                        .is_some()
                    };
                    let generic = self.checker.fn_is_generic(id);
                    let param_tys: Vec<MirTy> = sig
                        .params
                        .iter()
                        .filter(|param| param.kind == zyl_sema::check::ParamKind::Normal)
                        .map(|param| self.mir_ty_clone(param.ty))
                        .collect();
                    let mut ret_ty = self.mir_ty_clone(sig.ret);
                    // Sync/thread/rc intrinsics: associated constructors
                    // (`Mutex::new`, `Nursery::new`, `Sender::channel`)
                    // and the free `channel`/`spawn` intrinsics.
                    if self.checker.fns[id].intrinsic {
                        let fn_name = self.checker.fns[id].name.clone();
                        let adt_name = self.checker.fns[id]
                            .self_adt
                            .map(|adt| self.checker.adts[adt.0 as usize].name.clone())
                            .unwrap_or_default();
                        let module_path: Vec<String> = self
                            .graph
                            .modules
                            .get(self.checker.fns[id].module.0 as usize)
                            .map(|module| module.path.clone())
                            .unwrap_or_default();
                        let expected_args: Vec<MirTy> = match &expected {
                            Some(MirTy::Adt { args, .. }) => args.clone(),
                            _ => Vec::new(),
                        };
                        let turbo: Vec<MirTy> =
                            match syntax::first_child_of_kind(tree, *callee, NodeKind::GenericArgs)
                            {
                                Some(ga) => syntax::child_nodes(tree, ga)
                                    .iter()
                                    .map(|type_node| {
                                        self.checker.current_module = module;
                                        let ty_id = self.resolve_body_ty(module, *type_node);
                                        self.checker.current_module = self.graph.root;
                                        self.mir_ty(ty_id)
                                    })
                                    .collect(),
                                None => Vec::new(),
                            };
                        let instantiate = |template: &MirTy, elem: &MirTy| -> MirTy {
                            match template {
                                MirTy::Adt { id, name, .. } => MirTy::Adt {
                                    id: *id,
                                    name: name.clone(),
                                    args: vec![elem.clone()],
                                },
                                other => other.clone(),
                            }
                        };
                        match (adt_name.as_str(), fn_name.as_str()) {
                            ("Mutex", "new") | ("RwLock", "new") | ("Rc", "new") => {
                                let value = match args.first() {
                                    Some(arg) => self.lower_expr(
                                        module,
                                        builder,
                                        *arg,
                                        expected_args.first().cloned(),
                                    ),
                                    None => self.unit_local(builder, span),
                                };
                                let elem = expected_args
                                    .first()
                                    .cloned()
                                    .unwrap_or_else(|| builder.local_ty(value));
                                let ret_ty = expected
                                    .clone()
                                    .unwrap_or_else(|| instantiate(&ret_ty, &elem));
                                let rvalue = if adt_name == "Rc" {
                                    Rvalue::RcNew { value }
                                } else {
                                    Rvalue::SyncNew { value }
                                };
                                return builder.assign_new(ret_ty, rvalue, span);
                            }
                            ("AtomicInt", "new") | ("AtomicBool", "new") => {
                                let value = match args.first() {
                                    Some(arg) => self.lower_expr(module, builder, *arg, None),
                                    None => self.unit_local(builder, span),
                                };
                                let ret_ty = expected.clone().unwrap_or_else(|| ret_ty.clone());
                                return builder.assign_new(
                                    ret_ty,
                                    Rvalue::AtomicNew { value },
                                    span,
                                );
                            }
                            ("Nursery", "new") => {
                                let elem = expected_args.first().cloned().unwrap_or(MirTy::Error);
                                let ret_ty = expected
                                    .clone()
                                    .unwrap_or_else(|| instantiate(&ret_ty, &elem));
                                return builder.assign_new(
                                    ret_ty,
                                    Rvalue::NurseryNew { elem },
                                    span,
                                );
                            }
                            ("Sender", "channel") => {
                                let elem = match &expected {
                                    Some(MirTy::Tuple(elems)) => elems
                                        .first()
                                        .and_then(|first| match first {
                                            MirTy::Adt { args, .. } => args.first().cloned(),
                                            _ => None,
                                        })
                                        .unwrap_or_else(|| {
                                            turbo.first().cloned().unwrap_or(MirTy::Error)
                                        }),
                                    _ => turbo.first().cloned().unwrap_or(MirTy::Error),
                                };
                                let capacity = match args.first() {
                                    Some(arg) => {
                                        self.lower_expr(module, builder, *arg, Some(MirTy::Int))
                                    }
                                    None => self.unit_local(builder, span),
                                };
                                let ret_ty = expected.clone().unwrap_or_else(|| match &ret_ty {
                                    MirTy::Tuple(elems) => MirTy::Tuple(
                                        elems
                                            .iter()
                                            .map(|elem_ty| instantiate(elem_ty, &elem))
                                            .collect(),
                                    ),
                                    other => other.clone(),
                                });
                                return builder.assign_new(
                                    ret_ty,
                                    Rvalue::ChanNew { elem, capacity },
                                    span,
                                );
                            }
                            _ => {}
                        }
                        if fn_name == "channel"
                            && module_path.iter().map(String::as_str).collect::<Vec<_>>()
                                == ["std", "sync"]
                        {
                            let elem = match &expected {
                                Some(MirTy::Tuple(elems)) => elems
                                    .first()
                                    .and_then(|first| match first {
                                        MirTy::Adt { args, .. } => args.first().cloned(),
                                        _ => None,
                                    })
                                    .unwrap_or_else(|| {
                                        turbo.first().cloned().unwrap_or(MirTy::Error)
                                    }),
                                _ => turbo.first().cloned().unwrap_or(MirTy::Error),
                            };
                            let capacity = match args.first() {
                                Some(arg) => {
                                    self.lower_expr(module, builder, *arg, Some(MirTy::Int))
                                }
                                None => self.unit_local(builder, span),
                            };
                            let ret_ty = expected.clone().unwrap_or_else(|| match &ret_ty {
                                MirTy::Tuple(elems) => MirTy::Tuple(
                                    elems
                                        .iter()
                                        .map(|elem_ty| instantiate(elem_ty, &elem))
                                        .collect(),
                                ),
                                other => other.clone(),
                            });
                            return builder.assign_new(
                                ret_ty,
                                Rvalue::ChanNew { elem, capacity },
                                span,
                            );
                        }
                        if fn_name == "spawn"
                            && module_path.iter().map(String::as_str).collect::<Vec<_>>()
                                == ["std", "thread"]
                        {
                            let closure = match args.first() {
                                Some(arg) => {
                                    let local = self.lower_expr(module, builder, *arg, None);
                                    self.check_closure_send(*arg, module, span);
                                    local
                                }
                                None => self.unit_local(builder, span),
                            };
                            let elem = match builder.local_ty(closure) {
                                MirTy::Fn(_, ret) => *ret,
                                _ => MirTy::Error,
                            };
                            let ret_ty = expected
                                .clone()
                                .unwrap_or_else(|| instantiate(&ret_ty, &elem));
                            let env_drop = self.claim_spawn_env(builder, closure);
                            return builder.assign_new(
                                ret_ty,
                                Rvalue::ThreadSpawn { closure, env_drop },
                                span,
                            );
                        }
                        if fn_name == "sleep_ms"
                            && module_path.iter().map(String::as_str).collect::<Vec<_>>()
                                == ["std", "thread"]
                        {
                            let ms = match args.first() {
                                Some(arg) => {
                                    self.lower_expr(module, builder, *arg, Some(MirTy::Int))
                                }
                                None => self.unit_local(builder, span),
                            };
                            return builder.assign_new(MirTy::Unit, Rvalue::SleepMs { ms }, span);
                        }
                    }
                    // Intrinsic `ArenaVec::new_in(&arena)`: resolve the
                    // arena handle by name from the builder's arena stack
                    // (the argument is `&<name>`, validated in sema).
                    if self.checker.fns[id].intrinsic && self.checker.fns[id].name == "new_in" {
                        let adt_name = self.checker.fns[id]
                            .self_adt
                            .map(|adt| self.checker.adts[adt.0 as usize].name.clone())
                            .unwrap_or_default();
                        if adt_name == "ArenaVec" {
                            let arena_local = args.first().and_then(|arg| {
                                let tree = self.tree(module);
                                let source = self.source(module);
                                let inner = syntax::child_nodes(tree, *arg)
                                    .first()
                                    .copied()
                                    .unwrap_or(*arg);
                                let name = syntax::path_segments(tree, source, inner)
                                    .first()
                                    .map(|(text, _, _)| text.clone())?;
                                self.arenas
                                    .iter()
                                    .find(|(n, _)| *n == name)
                                    .map(|(_, handle)| *handle)
                            });
                            let whole = match &expected {
                                Some(MirTy::Adt { args, .. }) if !args.is_empty() => {
                                    expected.clone().unwrap()
                                }
                                _ => ret_ty.clone(),
                            };
                            let elem = match &whole {
                                MirTy::Adt { args, .. } => {
                                    args.first().cloned().unwrap_or(MirTy::Error)
                                }
                                _ => MirTy::Error,
                            };
                            if let Some(arena) = arena_local {
                                return builder.assign_new(
                                    whole,
                                    Rvalue::ArenaVecNew { arena, elem },
                                    span,
                                );
                            }
                        }
                    }
                    // Intrinsic `Vec::new()`: no body to instantiate; the
                    // element type comes from the expected type (the
                    // annotation), falling back to the signature.
                    if self.checker.fns[id].intrinsic && self.checker.fns[id].name == "new" {
                        let adt_name = self.checker.fns[id]
                            .self_adt
                            .map(|adt| self.checker.adts[adt.0 as usize].name.clone())
                            .unwrap_or_default();
                        let whole = match &expected {
                            Some(MirTy::Adt { args, .. }) if !args.is_empty() => {
                                expected.clone().unwrap()
                            }
                            _ => ret_ty.clone(),
                        };
                        let _ = &mut ret_ty;
                        if adt_name == "Map" {
                            let (key_ty, val_ty) = match &whole {
                                MirTy::Adt { args, .. } if args.len() >= 2 => {
                                    (args[0].clone(), args[1].clone())
                                }
                                _ => (MirTy::Error, MirTy::Error),
                            };
                            return builder.assign_new(
                                whole,
                                Rvalue::MapNew {
                                    key: key_ty,
                                    val: val_ty,
                                },
                                span,
                            );
                        }
                        let elem = match &whole {
                            MirTy::Adt { args, .. } => {
                                args.first().cloned().unwrap_or(MirTy::Error)
                            }
                            _ => MirTy::Error,
                        };
                        let _ = &mut ret_ty;
                        return builder.assign_new(whole, Rvalue::VecNew { elem }, span);
                    }
                    let arg_locals = lower_arg_locals(self, module, builder, args, &param_tys);
                    let mir_index = if generic {
                        if !owns_body {
                            None
                        } else {
                            let mut arg_tys: Vec<MirTy> = Vec::new();
                            for local in &arg_locals {
                                arg_tys.push(builder.local_ty(*local));
                            }
                            let templates: Vec<(zyl_sema::check::ParamKind, TyId)> = sig
                                .params
                                .iter()
                                .map(|param| (param.kind, param.ty))
                                .collect();
                            self.instantiate_call(
                                id,
                                &templates,
                                sig.ret,
                                &arg_tys,
                                None,
                                false,
                                expected.as_ref(),
                            )
                            .map(|(slot, instantiated)| {
                                ret_ty = instantiated;
                                slot
                            })
                        }
                    } else {
                        self.fn_map.get(&id).copied()
                    };
                    // Async call (stage 1): spawn the body as a closure
                    // instance capturing the arguments; the result is a
                    // join handle `.await` collects.
                    if self.checker.is_async_fn(id) && self.checker.fns[id].trait_id.is_none() {
                        self.emit_caller_requires(builder, id, &arg_locals, span);
                        return self.spawn_async_call(
                            builder,
                            id,
                            ret_ty.clone(),
                            arg_locals,
                            span,
                        );
                    }
                    if mir_index.is_some() {
                        self.emit_caller_requires(builder, id, &arg_locals, span);
                    }
                    return match mir_index {
                        Some(index) => builder.assign_new(
                            ret_ty.clone(),
                            Rvalue::Call {
                                callee: Callee::Fn(index),
                                args: arg_locals,
                                ty: ret_ty,
                            },
                            span,
                        ),
                        None => {
                            builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span)
                        }
                    };
                }
                Some(Resolved::Variant { adt, index }) => {
                    return self
                        .lower_variant_call(module, builder, adt, index, args, expected, span);
                }
                Some(Resolved::Alias(id)) => {
                    let target = self.checker.alias_resolved(id);
                    let target_ty = self.mir_ty(target);
                    if let MirTy::Adt { id: adt_id, .. } = target_ty {
                        let first_arg = args.first().copied();
                        let value = match first_arg {
                            Some(arg) => self.lower_expr(module, builder, arg, None),
                            None => self.unit_local(builder, span),
                        };
                        // Refinement constructor: range-check the inner
                        // value (literals were checked in sema; at
                        // `prove` a discharged site emits `Assume`
                        // bounds instead of runtime checks).
                        let refinement_discharged = self
                            .checker
                            .proved_sites
                            .contains(&zyl_sema::prove::span_key(span));
                        if let Some((lo, hi)) = self.checker.refinements.get(&adt_id).copied() {
                            let name = self
                                .checker
                                .adts
                                .get(adt_id.0 as usize)
                                .map(|def| def.name.clone())
                                .unwrap_or_default();
                            let message = format!(
                                "refinement violated: value outside `{lo}..={hi}` in `{name}`"
                            );
                            let lo_local = self.int_const(
                                builder,
                                lo.clamp(i64::MIN as i128, i64::MAX as i128) as u128,
                                MirTy::Int,
                                span,
                            );
                            let below = builder.assign_new(
                                MirTy::Bool,
                                Rvalue::Binary {
                                    op: BinOp::Lt,
                                    lhs: value,
                                    rhs: lo_local,
                                    checked: false,
                                    ty: MirTy::Int,
                                },
                                span,
                            );
                            let lo_ok = builder.assign_new(
                                MirTy::Bool,
                                Rvalue::Unary {
                                    op: UnOp::Not,
                                    operand: below,
                                    ty: MirTy::Bool,
                                },
                                span,
                            );
                            let lo_stmt = if refinement_discharged {
                                Stmt::Assume { cond: lo_ok, span }
                            } else {
                                Stmt::ContractCheck {
                                    cond: lo_ok,
                                    message: message.clone(),
                                    span,
                                }
                            };
                            builder.blocks[builder.current.0 as usize]
                                .stmts
                                .push(lo_stmt);
                            let hi_local = self.int_const(
                                builder,
                                hi.clamp(i64::MIN as i128, i64::MAX as i128) as u128,
                                MirTy::Int,
                                span,
                            );
                            let hi_ok = builder.assign_new(
                                MirTy::Bool,
                                Rvalue::Binary {
                                    op: BinOp::Le,
                                    lhs: value,
                                    rhs: hi_local,
                                    checked: false,
                                    ty: MirTy::Int,
                                },
                                span,
                            );
                            let hi_stmt = if refinement_discharged {
                                Stmt::Assume { cond: hi_ok, span }
                            } else {
                                Stmt::ContractCheck {
                                    cond: hi_ok,
                                    message,
                                    span,
                                }
                            };
                            builder.blocks[builder.current.0 as usize]
                                .stmts
                                .push(hi_stmt);
                        }
                        let kind = self
                            .checker
                            .adts
                            .get(adt_id.0 as usize)
                            .map(|def| def.kind.clone());
                        return match kind {
                            Some(SemaAdtKind::Enum) => {
                                let variant = 0;
                                builder.assign_new(
                                    target_ty.clone(),
                                    Rvalue::Variant {
                                        adt: adt_id,
                                        variant,
                                        ty: target_ty.clone(),
                                        fields: vec![value],
                                    },
                                    span,
                                )
                            }
                            _ => builder.assign_new(
                                target_ty.clone(),
                                Rvalue::Struct {
                                    adt: adt_id,
                                    ty: target_ty.clone(),
                                    fields: vec![value],
                                },
                                span,
                            ),
                        };
                    }
                    return self.unit_local(builder, span);
                }
                _ => {
                    for arg in args {
                        self.lower_expr(module, builder, *arg, None);
                    }
                    return builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span);
                }
            }
        }
        let callee_local = self.lower_expr(module, builder, *callee, None);
        let arg_locals: Vec<LocalId> = args
            .iter()
            .map(|arg| self.lower_expr(module, builder, *arg, None))
            .collect();
        let ty = expected.unwrap_or(MirTy::Error);
        builder.assign_new(
            ty.clone(),
            Rvalue::Call {
                callee: Callee::Local(callee_local),
                args: arg_locals,
                ty,
            },
            span,
        )
    }

    /// `strict` (and `prove`, until discharge lands): check the callee's
    /// `requires` clauses at the call site, with callee parameters bound
    /// to the argument locals. Generic callees keep entry checks only.
    fn emit_caller_requires(
        &mut self,
        builder: &mut Builder,
        callee_id: usize,
        arg_locals: &[LocalId],
        call_span: Span,
    ) {
        let Some(caller_id) = self.current_fn else {
            return;
        };
        let discharged = self.checker.fns[caller_id].level == 2
            && self
                .checker
                .proved_sites
                .contains(&zyl_sema::prove::span_key(call_span));
        if self.checker.fns[caller_id].level < 1 || self.checker.fn_is_generic(callee_id) {
            return;
        }
        let (callee_module, callee_node, callee_name, params) = {
            let def = &self.checker.fns[callee_id];
            (
                def.module,
                def.node,
                def.name.clone(),
                def.sig.params.clone(),
            )
        };
        let tree = self.checker.tree_of(callee_module);
        let source = self.checker.source_of(callee_module);
        let clauses: Vec<NodeId> = syntax::child_nodes(tree, callee_node)
            .into_iter()
            .filter(|child| tree.kind(*child) == NodeKind::Contract)
            .filter(|child| {
                clause_parts(self, callee_module, *child).is_some_and(|(w, _)| w == "requires")
            })
            .collect();
        if clauses.is_empty() {
            return;
        }
        builder.push_scope();
        let bindings: Vec<(String, LocalId, MirTy, bool)> = params
            .iter()
            .zip(arg_locals.iter())
            .filter(|(param, _)| !param.name.is_empty() && param.name != "_")
            .map(|(param, local)| {
                (
                    param.name.clone(),
                    *local,
                    builder.local_ty(*local),
                    param.kind == zyl_sema::check::ParamKind::SelfMutRef,
                )
            })
            .collect();
        if let Some(scope) = builder.scopes.last_mut() {
            for (name, local, ty, mutable) in bindings {
                scope.insert(name, LocalBinding { local, ty, mutable });
            }
        }
        for clause in clauses {
            let Some((word, expr)) = clause_parts(self, callee_module, clause) else {
                continue;
            };
            let text = syntax::node_text_owned(tree, source, expr);
            let message = format!("contract violated: {word} {text} in `{callee_name}`");
            let span = tree.span(expr);
            let cond = self.lower_expr(callee_module, builder, expr, Some(MirTy::Bool));
            if !builder.terminated() {
                let stmt = if discharged {
                    Stmt::Assume { cond, span }
                } else {
                    Stmt::ContractCheck {
                        cond,
                        message,
                        span,
                    }
                };
                builder.blocks[builder.current.0 as usize].stmts.push(stmt);
            }
        }
        builder.pop_scope();
    }

    /// Emit runtime checks for one clause kind of the current function:
    /// `requires` at entry (`ensures = false`), `ensures` at each return
    /// with `result` bound to the return local.
    fn emit_contract_checks(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        _site: NodeId,
        ensures: bool,
        result: Option<LocalId>,
        ret: &MirTy,
    ) {
        let Some(fn_id) = self.current_fn else { return };
        let (fn_node, fn_name) = {
            let def = &self.checker.fns[fn_id];
            (def.node, def.name.clone())
        };
        let fn_module = self.checker.fns[fn_id].module;
        let tree = self.checker.tree_of(fn_module);
        let source = self.checker.source_of(fn_module);
        let clauses: Vec<(String, NodeId)> = syntax::child_nodes(tree, fn_node)
            .into_iter()
            .filter(|child| tree.kind(*child) == NodeKind::Contract)
            .filter_map(|child| {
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
                match (word, expr) {
                    (Some(word), Some(expr)) => Some((word, expr)),
                    _ => None,
                }
            })
            .collect();
        for (index, (word, expr)) in clauses.into_iter().enumerate() {
            let is_ensures = word == "ensures";
            if is_ensures != ensures {
                continue;
            }
            let discharged = self.checker.proved_clauses.contains(&(fn_id, index));
            let clause_text = syntax::node_text_owned(tree, source, expr);
            let message = format!("contract violated: {word} {clause_text} in `{fn_name}`");
            let span = tree.span(expr);
            if is_ensures {
                builder.push_scope();
                if let Some(local) = result
                    && let Some(scope) = builder.scopes.last_mut()
                {
                    // Direct insert: `result` must not join scope_locals
                    // (scope exit would drop the return value).
                    scope.insert(
                        "result".to_string(),
                        LocalBinding {
                            local,
                            ty: ret.clone(),
                            mutable: false,
                        },
                    );
                }
            }
            let cond = self.lower_expr(module, builder, expr, Some(MirTy::Bool));
            if is_ensures {
                builder.pop_scope();
            }
            if !builder.terminated() {
                // Proved clauses still emit `Assume` so the range
                // analysis refines from them (entry `requires`
                // bounds flow through the whole body).
                let stmt = if discharged {
                    Stmt::Assume { cond, span }
                } else {
                    Stmt::ContractCheck {
                        cond,
                        message,
                        span,
                    }
                };
                builder.blocks[builder.current.0 as usize].stmts.push(stmt);
            }
        }
    }

    fn lower_builtin(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        name: &str,
        args: &[NodeId],
        span: Span,
    ) -> LocalId {
        match name {
            "print" | "eprint" => {
                let arg = args.first().copied();
                let arg_local = match arg {
                    // Printing only observes its argument: pass a
                    // plain variable local through directly instead
                    // of materializing a `Use` copy, which the
                    // borrow checker (and interpreter) would read
                    // as moving the variable out.
                    Some(arg_node) => {
                        let simple_local = if self.tree(module).kind(arg_node) == NodeKind::PathExpr
                        {
                            match self.lower_place(module, builder, arg_node) {
                                Some(Place::Local(id)) => Some(id),
                                _ => None,
                            }
                        } else {
                            None
                        };
                        match simple_local {
                            Some(id) => id,
                            None => self.lower_expr(module, builder, arg_node, None),
                        }
                    }
                    None => self.unit_local(builder, span),
                };
                builder.assign_new(
                    MirTy::Unit,
                    Rvalue::Call {
                        callee: if name == "print" {
                            Callee::Print
                        } else {
                            Callee::Eprint
                        },
                        args: vec![arg_local],
                        ty: MirTy::Unit,
                    },
                    span,
                )
            }
            "env_args" => {
                let vec_ty = match self.checker.prelude.get("Vec").copied() {
                    Some(id) => MirTy::Adt {
                        id,
                        name: "Vec".to_string(),
                        args: vec![MirTy::String],
                    },
                    None => MirTy::Error,
                };
                builder.assign_new(vec_ty, Rvalue::EnvArgs, span)
            }
            "env_var" => {
                let name_local = match args.first() {
                    Some(arg_node) => self.lower_expr(
                        module,
                        builder,
                        *arg_node,
                        Some(MirTy::Ref {
                            mutable: false,
                            inner: Box::new(MirTy::Str),
                        }),
                    ),
                    None => self.unit_local(builder, span),
                };
                let option_ty = match self.checker.prelude.get("Option").copied() {
                    Some(id) => MirTy::Adt {
                        id,
                        name: "Option".to_string(),
                        args: vec![MirTy::String],
                    },
                    None => MirTy::Error,
                };
                builder.assign_new(option_ty, Rvalue::EnvVar { name: name_local }, span)
            }
            "from_bytes" => {
                let slice_ty = MirTy::Slice(Box::new(MirTy::U8));
                let src = match args.first() {
                    Some(arg_node) => self.lower_expr(
                        module,
                        builder,
                        *arg_node,
                        Some(MirTy::Ref {
                            mutable: false,
                            inner: Box::new(slice_ty),
                        }),
                    ),
                    None => self.unit_local(builder, span),
                };
                let option_ty = match self.checker.prelude.get("Option").copied() {
                    Some(id) => MirTy::Adt {
                        id,
                        name: "Option".to_string(),
                        args: vec![MirTy::String],
                    },
                    None => MirTy::Error,
                };
                builder.assign_new(option_ty, Rvalue::StrFromBytes { src }, span)
            }
            "read_line_raw" => {
                let option_ty = match self.checker.prelude.get("Option").copied() {
                    Some(id) => MirTy::Adt {
                        id,
                        name: "Option".to_string(),
                        args: vec![MirTy::String],
                    },
                    None => MirTy::Error,
                };
                builder.assign_new(
                    option_ty.clone(),
                    Rvalue::Call {
                        callee: Callee::ReadLine,
                        args: Vec::new(),
                        ty: option_ty,
                    },
                    span,
                )
            }
            "new_in" => {
                // `new_in(&arena, value)`: the first argument names the
                // arena (checked in sema); the value is copied in.
                let arena_name = args
                    .first()
                    .and_then(|arg| first_ident_in(self, module, *arg))
                    .unwrap_or_default();
                let handle = self
                    .arenas
                    .iter()
                    .rev()
                    .find(|(name, _)| *name == arena_name)
                    .map(|(_, local)| *local);
                let value = match args.get(1) {
                    Some(arg_node) => self.lower_expr(module, builder, *arg_node, None),
                    None => self.unit_local(builder, span),
                };
                match handle {
                    Some(arena) => {
                        let inner = builder.locals[value.0 as usize].ty.clone();
                        builder.assign_new(
                            MirTy::Ref {
                                mutable: true,
                                inner: Box::new(inner),
                            },
                            Rvalue::ArenaAlloc { arena, value },
                            span,
                        )
                    }
                    None => self.unit_local(builder, span),
                }
            }
            "read_ints" => {
                let elem = MirTy::Int;
                let ty = MirTy::Slice(Box::new(elem));
                builder.assign_new(
                    ty.clone(),
                    Rvalue::Call {
                        callee: Callee::ReadInts,
                        args: Vec::new(),
                        ty,
                    },
                    span,
                )
            }
            "read_bytes" => {
                let ty = MirTy::Slice(Box::new(MirTy::U8));
                builder.assign_new(
                    ty.clone(),
                    Rvalue::Call {
                        callee: Callee::ReadBytes,
                        args: Vec::new(),
                        ty,
                    },
                    span,
                )
            }
            "read_text" => builder.assign_new(
                MirTy::String,
                Rvalue::Call {
                    callee: Callee::ReadText,
                    args: Vec::new(),
                    ty: MirTy::String,
                },
                span,
            ),
            _ => self.unit_local(builder, span),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_variant_call(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        adt: AdtId,
        variant: usize,
        args: &[NodeId],
        expected: Option<MirTy>,
        span: Span,
    ) -> LocalId {
        let seed = expected
            .clone()
            .filter(|ty| matches!(ty, MirTy::Adt { id, .. } if *id == adt));
        let fields = self
            .checker
            .adts
            .get(adt.0 as usize)
            .and_then(|def| def.variants.get(variant))
            .map(|def| def.fields.clone())
            .unwrap_or_default();
        let templates: Vec<MirTy> = fields
            .iter()
            .map(|field| self.field_template(field))
            .collect();
        let seed_args = seed
            .map(|whole| whole_args(&whole, adt))
            .unwrap_or_default();
        let payload_tys: Vec<MirTy> = templates
            .iter()
            .map(|template| template.substitute(&seed_args))
            .collect();
        let arg_locals = lower_arg_locals(self, module, builder, args, &payload_tys);
        let pairs: Vec<(MirTy, MirTy)> = templates
            .iter()
            .zip(arg_locals.iter())
            .map(|(template, local)| (template.clone(), builder.local_ty(*local)))
            .collect();
        let whole = self.adt_whole_with_args(adt, expected.as_ref(), &pairs);
        builder.assign_new(
            whole.clone(),
            Rvalue::Variant {
                adt,
                variant,
                ty: whole,
                fields: arg_locals,
            },
            span,
        )
    }

    /// Desugar `Vec::windows(n)` / `Vec::chunks(n)` into index loops
    /// over the existing vec rvalues (no new MIR surface): windows
    /// step by 1 while `i + n <= len`, chunks step by the clamped
    /// chunk size while `i < len`. A zero size yields an empty
    /// result instead of Rust's panic — a documented deviation, as
    /// MIR has no panic statement to raise it with here.
    fn lower_vec_windows_chunks(
        &mut self,
        builder: &mut Builder,
        place: Place,
        size: LocalId,
        chunked: bool,
        span: Span,
    ) -> LocalId {
        let (vec_id, vec_name, elem_ty) = match self.place_ty(builder, &place).deref_ref().clone() {
            MirTy::Adt { id, name, args } => {
                (id, name, args.first().cloned().unwrap_or(MirTy::Error))
            }
            _ => {
                return builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span);
            }
        };
        let inner_ty = MirTy::Adt {
            id: vec_id,
            name: vec_name.clone(),
            args: vec![elem_ty.clone()],
        };
        let result_ty = MirTy::Adt {
            id: vec_id,
            name: vec_name,
            args: vec![inner_ty.clone()],
        };
        let result = builder.assign_new(
            result_ty,
            Rvalue::VecNew {
                elem: inner_ty.clone(),
            },
            span,
        );
        let len = builder.assign_new(MirTy::Int, Rvalue::Len(place.clone()), span);
        // Distinct constant locals: the loop-carried `i` is reassigned
        // in the body, so comparisons must not reference it as `0`.
        let zero = self.int_const(builder, 0, MirTy::Int, span);
        let one = self.int_const(builder, 1, MirTy::Int, span);
        let i_local = self.int_const(builder, 0, MirTy::Int, span);
        let header = builder.new_block();
        let head2 = builder.new_block();
        let body = builder.new_block();
        let exit = builder.new_block();
        builder.goto(header);
        builder.set_current(header);
        let size_ok = builder.assign_new(
            MirTy::Bool,
            Rvalue::Binary {
                op: BinOp::Gt,
                lhs: size,
                rhs: zero,
                checked: false,
                ty: MirTy::Int,
            },
            span,
        );
        builder.terminate(Terminator::Switch {
            value: size_ok,
            cases: vec![(1, head2)],
            default: exit,
        });
        builder.set_current(head2);
        let cond = if chunked {
            builder.assign_new(
                MirTy::Bool,
                Rvalue::Binary {
                    op: BinOp::Lt,
                    lhs: i_local,
                    rhs: len,
                    checked: false,
                    ty: MirTy::Int,
                },
                span,
            )
        } else {
            let end = builder.assign_new(
                MirTy::Int,
                Rvalue::Binary {
                    op: BinOp::Add,
                    lhs: i_local,
                    rhs: size,
                    checked: false,
                    ty: MirTy::Int,
                },
                span,
            );
            builder.assign_new(
                MirTy::Bool,
                Rvalue::Binary {
                    op: BinOp::Le,
                    lhs: end,
                    rhs: len,
                    checked: false,
                    ty: MirTy::Int,
                },
                span,
            )
        };
        builder.terminate(Terminator::Switch {
            value: cond,
            cases: vec![(1, body)],
            default: exit,
        });
        builder.set_current(body);
        let cur = if chunked {
            let cur_local = builder.temp(MirTy::Int, span);
            let rem = builder.assign_new(
                MirTy::Int,
                Rvalue::Binary {
                    op: BinOp::Sub,
                    lhs: len,
                    rhs: i_local,
                    checked: false,
                    ty: MirTy::Int,
                },
                span,
            );
            let cmp = builder.assign_new(
                MirTy::Bool,
                Rvalue::Binary {
                    op: BinOp::Lt,
                    lhs: rem,
                    rhs: size,
                    checked: false,
                    ty: MirTy::Int,
                },
                span,
            );
            let small = builder.new_block();
            let big = builder.new_block();
            let join = builder.new_block();
            builder.terminate(Terminator::Switch {
                value: cmp,
                cases: vec![(1, small)],
                default: big,
            });
            builder.set_current(small);
            builder.emit(Place::Local(cur_local), Rvalue::Use(rem), span);
            builder.goto(join);
            builder.set_current(big);
            builder.emit(Place::Local(cur_local), Rvalue::Use(size), span);
            builder.goto(join);
            builder.set_current(join);
            cur_local
        } else {
            size
        };
        let inner = builder.assign_new(
            inner_ty.clone(),
            Rvalue::VecNew {
                elem: elem_ty.clone(),
            },
            span,
        );
        let j_local = self.int_const(builder, 0, MirTy::Int, span);
        let inner_head = builder.new_block();
        let inner_body = builder.new_block();
        let inner_done = builder.new_block();
        builder.goto(inner_head);
        builder.set_current(inner_head);
        let j_cond = builder.assign_new(
            MirTy::Bool,
            Rvalue::Binary {
                op: BinOp::Lt,
                lhs: j_local,
                rhs: cur,
                checked: false,
                ty: MirTy::Int,
            },
            span,
        );
        builder.terminate(Terminator::Switch {
            value: j_cond,
            cases: vec![(1, inner_body)],
            default: inner_done,
        });
        builder.set_current(inner_body);
        let idx = builder.assign_new(
            MirTy::Int,
            Rvalue::Binary {
                op: BinOp::Add,
                lhs: i_local,
                rhs: j_local,
                checked: false,
                ty: MirTy::Int,
            },
            span,
        );
        let elem = builder.assign_new(
            elem_ty.clone(),
            Rvalue::Index {
                place: place.clone(),
                index: idx,
            },
            span,
        );
        builder.emit(
            Place::Local(inner),
            Rvalue::VecPush {
                vec: Place::Local(inner),
                value: elem,
            },
            span,
        );
        let j_next = builder.assign_new(
            MirTy::Int,
            Rvalue::Binary {
                op: BinOp::Add,
                lhs: j_local,
                rhs: one,
                checked: false,
                ty: MirTy::Int,
            },
            span,
        );
        builder.emit(Place::Local(j_local), Rvalue::Use(j_next), span);
        builder.goto(inner_head);
        builder.set_current(inner_done);
        builder.emit(
            Place::Local(result),
            Rvalue::VecPush {
                vec: Place::Local(result),
                value: inner,
            },
            span,
        );
        let step = if chunked { cur } else { one };
        let i_next = builder.assign_new(
            MirTy::Int,
            Rvalue::Binary {
                op: BinOp::Add,
                lhs: i_local,
                rhs: step,
                checked: false,
                ty: MirTy::Int,
            },
            span,
        );
        builder.emit(Place::Local(i_local), Rvalue::Use(i_next), span);
        builder.goto(header);
        builder.set_current(exit);
        result
    }

    /// Desugar `s.parse::<T>()` (int/float/bool) into a char loop
    /// over the existing string/vec rvalues. The result local
    /// defaults to `None`; malformed input leaves it there.
    /// Integers accumulate in i128 so overflow is detected by the
    /// final range check instead of panicking.
    fn lower_string_parse(
        &mut self,
        builder: &mut Builder,
        place: Place,
        target: MirTy,
        span: Span,
    ) -> LocalId {
        let Some(option_id) = self.checker.prelude.get("Option").copied() else {
            return self.unit_local(builder, span);
        };
        let option_ty = MirTy::Adt {
            id: option_id,
            name: "Option".to_string(),
            args: vec![target.clone()],
        };
        let result = builder.temp(option_ty.clone(), span);
        let none_local = builder.assign_new(
            option_ty.clone(),
            Rvalue::Variant {
                adt: option_id,
                variant: 1,
                ty: option_ty.clone(),
                fields: Vec::new(),
            },
            span,
        );
        builder.emit(Place::Local(result), Rvalue::Use(none_local), span);
        let exit = builder.new_block();
        let some_value = |builder: &mut Builder, value: LocalId| {
            builder.assign_new(
                option_ty.clone(),
                Rvalue::Variant {
                    adt: option_id,
                    variant: 0,
                    ty: option_ty.clone(),
                    fields: vec![value],
                },
                span,
            )
        };

        if target == MirTy::Bool {
            // Pack the chars as base-256 digits and compare against
            // the packed forms of "true"/"false" (lengths 4/5 cannot
            // collide: 5 chars max out far below i64 overflow, and
            // the length guard below rejects longer input anyway).
            let pack = |s: &str| s.bytes().fold(0i64, |acc, b| acc * 256 + i64::from(b));
            let vec_id = self
                .checker
                .prelude
                .get("Vec")
                .copied()
                .unwrap_or(option_id);
            let chars = builder.assign_new(
                MirTy::Adt {
                    id: vec_id,
                    name: "Vec".to_string(),
                    args: vec![MirTy::Char],
                },
                Rvalue::StrChars { string: place },
                span,
            );
            let len = builder.assign_new(MirTy::Int, Rvalue::Len(Place::Local(chars)), span);
            let code = self.int_const(builder, 0, MirTy::Int, span);
            let i_local = self.int_const(builder, 0, MirTy::Int, span);
            let one = self.int_const(builder, 1, MirTy::Int, span);
            let head = builder.new_block();
            let body = builder.new_block();
            let finish = builder.new_block();
            builder.goto(head);
            builder.set_current(head);
            let in_loop = builder.assign_new(
                MirTy::Bool,
                Rvalue::Binary {
                    op: BinOp::Lt,
                    lhs: i_local,
                    rhs: len,
                    checked: false,
                    ty: MirTy::Int,
                },
                span,
            );
            builder.terminate(Terminator::Switch {
                value: in_loop,
                cases: vec![(1, body)],
                default: finish,
            });
            builder.set_current(body);
            let c = builder.assign_new(
                MirTy::Char,
                Rvalue::Index {
                    place: Place::Local(chars),
                    index: i_local,
                },
                span,
            );
            let c_int = builder.assign_new(
                MirTy::Int,
                Rvalue::Cast {
                    operand: c,
                    ty: MirTy::Int,
                },
                span,
            );
            let big = self.int_const(builder, 256, MirTy::Int, span);
            let shifted = builder.assign_new(
                MirTy::Int,
                Rvalue::Binary {
                    op: BinOp::Mul,
                    lhs: code,
                    rhs: big,
                    checked: false,
                    ty: MirTy::Int,
                },
                span,
            );
            let code_next = builder.assign_new(
                MirTy::Int,
                Rvalue::Binary {
                    op: BinOp::Add,
                    lhs: shifted,
                    rhs: c_int,
                    checked: false,
                    ty: MirTy::Int,
                },
                span,
            );
            builder.emit(Place::Local(code), Rvalue::Use(code_next), span);
            let i_next = builder.assign_new(
                MirTy::Int,
                Rvalue::Binary {
                    op: BinOp::Add,
                    lhs: i_local,
                    rhs: one,
                    checked: false,
                    ty: MirTy::Int,
                },
                span,
            );
            builder.emit(Place::Local(i_local), Rvalue::Use(i_next), span);
            builder.goto(head);
            builder.set_current(finish);
            let five = self.int_const(builder, 5, MirTy::Int, span);
            let len_ok = builder.assign_new(
                MirTy::Bool,
                Rvalue::Binary {
                    op: BinOp::Le,
                    lhs: len,
                    rhs: five,
                    checked: false,
                    ty: MirTy::Int,
                },
                span,
            );
            let check = builder.new_block();
            builder.terminate(Terminator::Switch {
                value: len_ok,
                cases: vec![(1, check)],
                default: exit,
            });
            builder.set_current(check);
            let true_pack = self.int_const(builder, pack("true") as u128, MirTy::Int, span);
            let is_true = builder.assign_new(
                MirTy::Bool,
                Rvalue::Binary {
                    op: BinOp::Eq,
                    lhs: code,
                    rhs: true_pack,
                    checked: false,
                    ty: MirTy::Int,
                },
                span,
            );
            let true_block = builder.new_block();
            let false_check = builder.new_block();
            builder.terminate(Terminator::Switch {
                value: is_true,
                cases: vec![(1, true_block)],
                default: false_check,
            });
            builder.set_current(true_block);
            let tv = builder.assign_new(MirTy::Bool, Rvalue::Const(Constant::Bool(true)), span);
            let some_local = some_value(builder, tv);
            builder.emit(Place::Local(result), Rvalue::Use(some_local), span);
            builder.goto(exit);
            builder.set_current(false_check);
            let false_pack = self.int_const(builder, pack("false") as u128, MirTy::Int, span);
            let is_false = builder.assign_new(
                MirTy::Bool,
                Rvalue::Binary {
                    op: BinOp::Eq,
                    lhs: code,
                    rhs: false_pack,
                    checked: false,
                    ty: MirTy::Int,
                },
                span,
            );
            let false_block = builder.new_block();
            builder.terminate(Terminator::Switch {
                value: is_false,
                cases: vec![(1, false_block)],
                default: exit,
            });
            builder.set_current(false_block);
            let fv = builder.assign_new(MirTy::Bool, Rvalue::Const(Constant::Bool(false)), span);
            let some_local = some_value(builder, fv);
            builder.emit(Place::Local(result), Rvalue::Use(some_local), span);
            builder.goto(exit);
            builder.set_current(exit);
            return result;
        }

        let vec_id = self
            .checker
            .prelude
            .get("Vec")
            .copied()
            .unwrap_or(option_id);
        let chars_ty = MirTy::Adt {
            id: vec_id,
            name: "Vec".to_string(),
            args: vec![MirTy::Char],
        };
        let chars = builder.assign_new(chars_ty, Rvalue::StrChars { string: place }, span);
        let len = builder.assign_new(MirTy::Int, Rvalue::Len(Place::Local(chars)), span);
        let zero = self.int_const(builder, 0, MirTy::Int, span);
        let one = self.int_const(builder, 1, MirTy::Int, span);
        let i_local = self.int_const(builder, 0, MirTy::Int, span);
        let neg = builder.temp(MirTy::Bool, span);
        let f = builder.assign_new(MirTy::Bool, Rvalue::Const(Constant::Bool(false)), span);
        builder.emit(Place::Local(neg), Rvalue::Use(f), span);
        let valid = builder.temp(MirTy::Bool, span);
        let tru_init = builder.assign_new(MirTy::Bool, Rvalue::Const(Constant::Bool(true)), span);
        builder.emit(Place::Local(valid), Rvalue::Use(tru_init), span);
        let seen_dot = builder.temp(MirTy::Bool, span);
        builder.emit(Place::Local(seen_dot), Rvalue::Use(f), span);
        let acc = self.int_const(builder, 0, MirTy::I128, span);
        let facc = builder.temp(MirTy::Float, span);
        let f0 = builder.assign_new(MirTy::Float, Rvalue::Const(Constant::Float(0.0)), span);
        builder.emit(Place::Local(facc), Rvalue::Use(f0), span);
        let fdiv = builder.temp(MirTy::Float, span);
        let f1 = builder.assign_new(MirTy::Float, Rvalue::Const(Constant::Float(10.0)), span);
        builder.emit(Place::Local(fdiv), Rvalue::Use(f1), span);
        let digits = self.int_const(builder, 0, MirTy::Int, span);

        let tru = builder.assign_new(MirTy::Bool, Rvalue::Const(Constant::Bool(true)), span);
        let loop_head = builder.new_block();
        let finish = builder.new_block();
        // The optional leading '-' is handled inside the loop body
        // (single Index site for the chars vec).
        builder.goto(loop_head);

        builder.set_current(loop_head);
        let body = builder.new_block();
        let in_loop = builder.assign_new(
            MirTy::Bool,
            Rvalue::Binary {
                op: BinOp::Lt,
                lhs: i_local,
                rhs: len,
                checked: false,
                ty: MirTy::Int,
            },
            span,
        );
        builder.terminate(Terminator::Switch {
            value: in_loop,
            cases: vec![(1, body)],
            default: finish,
        });
        builder.set_current(body);
        let c = builder.assign_new(
            MirTy::Char,
            Rvalue::Index {
                place: Place::Local(chars),
                index: i_local,
            },
            span,
        );
        // Leading '-': only as the very first char.
        let next_block = builder.new_block();
        let digit_check = builder.new_block();
        let sign_check = builder.new_block();
        let set_neg_block = builder.new_block();
        let at_start = builder.assign_new(
            MirTy::Bool,
            Rvalue::Binary {
                op: BinOp::Eq,
                lhs: i_local,
                rhs: zero,
                checked: false,
                ty: MirTy::Int,
            },
            span,
        );
        builder.terminate(Terminator::Switch {
            value: at_start,
            cases: vec![(1, sign_check)],
            default: digit_check,
        });
        builder.set_current(sign_check);
        let minus = builder.assign_new(MirTy::Char, Rvalue::Const(Constant::Char('-')), span);
        let is_minus = builder.assign_new(
            MirTy::Bool,
            Rvalue::Binary {
                op: BinOp::Eq,
                lhs: c,
                rhs: minus,
                checked: false,
                ty: MirTy::Char,
            },
            span,
        );
        builder.terminate(Terminator::Switch {
            value: is_minus,
            cases: vec![(1, set_neg_block)],
            default: digit_check,
        });
        builder.set_current(set_neg_block);
        builder.emit(Place::Local(neg), Rvalue::Use(tru), span);
        builder.goto(next_block);
        builder.set_current(digit_check);
        let c_int = builder.assign_new(
            MirTy::Int,
            Rvalue::Cast {
                operand: c,
                ty: MirTy::Int,
            },
            span,
        );
        // Range-check the digit via two comparisons combined with
        // nested switches: digit_block / dot_block / invalid_block.
        // The lower bound is '0' (48) so '.' (46) reaches dot_block.
        let zero_c = self.int_const(builder, 48, MirTy::Int, span);
        let digit_block = builder.new_block();
        let dot_block = builder.new_block();
        let invalid_block = builder.new_block();
        let ge_zero = builder.assign_new(
            MirTy::Bool,
            Rvalue::Binary {
                op: BinOp::Ge,
                lhs: c_int,
                rhs: zero_c,
                checked: false,
                ty: MirTy::Int,
            },
            span,
        );
        builder.terminate(Terminator::Switch {
            value: ge_zero,
            cases: vec![(1, digit_block)],
            default: dot_block,
        });
        builder.set_current(digit_block);
        let nine = self.int_const(builder, 57, MirTy::Int, span); // '9'
        let le_nine = builder.assign_new(
            MirTy::Bool,
            Rvalue::Binary {
                op: BinOp::Le,
                lhs: c_int,
                rhs: nine,
                checked: false,
                ty: MirTy::Int,
            },
            span,
        );
        let digit_body = builder.new_block();
        builder.terminate(Terminator::Switch {
            value: le_nine,
            cases: vec![(1, digit_body)],
            default: invalid_block,
        });
        builder.set_current(digit_body);
        let forty_eight = self.int_const(builder, 48, MirTy::Int, span);
        let dv = builder.assign_new(
            MirTy::Int,
            Rvalue::Binary {
                op: BinOp::Sub,
                lhs: c_int,
                rhs: forty_eight,
                checked: false,
                ty: MirTy::Int,
            },
            span,
        );
        let dv128 = builder.assign_new(
            MirTy::I128,
            Rvalue::Cast {
                operand: dv,
                ty: MirTy::I128,
            },
            span,
        );
        let ten128 = self.int_const(builder, 10, MirTy::I128, span);
        let acc_mul = builder.assign_new(
            MirTy::I128,
            Rvalue::Binary {
                op: BinOp::Mul,
                lhs: acc,
                rhs: ten128,
                checked: false,
                ty: MirTy::I128,
            },
            span,
        );
        let acc_next = builder.assign_new(
            MirTy::I128,
            Rvalue::Binary {
                op: BinOp::Add,
                lhs: acc_mul,
                rhs: dv128,
                checked: false,
                ty: MirTy::I128,
            },
            span,
        );
        builder.emit(Place::Local(acc), Rvalue::Use(acc_next), span);
        let dv_f = builder.assign_new(
            MirTy::Float,
            Rvalue::Cast {
                operand: dv,
                ty: MirTy::Float,
            },
            span,
        );
        let ten_f = builder.assign_new(MirTy::Float, Rvalue::Const(Constant::Float(10.0)), span);
        let facc_mul = builder.assign_new(
            MirTy::Float,
            Rvalue::Binary {
                op: BinOp::Mul,
                lhs: facc,
                rhs: ten_f,
                checked: false,
                ty: MirTy::Float,
            },
            span,
        );
        let facc_next = builder.assign_new(
            MirTy::Float,
            Rvalue::Binary {
                op: BinOp::Add,
                lhs: facc_mul,
                rhs: dv_f,
                checked: false,
                ty: MirTy::Float,
            },
            span,
        );
        // Fractional digits contribute `dv / fdiv` instead of
        // shifting the accumulator (see the branch below).
        let frac_block = builder.new_block();
        let int_block = builder.new_block();
        let after_frac = builder.new_block();
        builder.terminate(Terminator::Switch {
            value: seen_dot,
            cases: vec![(1, frac_block)],
            default: int_block,
        });
        builder.set_current(frac_block);
        let frac_part = builder.assign_new(
            MirTy::Float,
            Rvalue::Binary {
                op: BinOp::Div,
                lhs: dv_f,
                rhs: fdiv,
                checked: false,
                ty: MirTy::Float,
            },
            span,
        );
        let facc_frac = builder.assign_new(
            MirTy::Float,
            Rvalue::Binary {
                op: BinOp::Add,
                lhs: facc,
                rhs: frac_part,
                checked: false,
                ty: MirTy::Float,
            },
            span,
        );
        builder.emit(Place::Local(facc), Rvalue::Use(facc_frac), span);
        let fdiv_next = builder.assign_new(
            MirTy::Float,
            Rvalue::Binary {
                op: BinOp::Mul,
                lhs: fdiv,
                rhs: ten_f,
                checked: false,
                ty: MirTy::Float,
            },
            span,
        );
        builder.emit(Place::Local(fdiv), Rvalue::Use(fdiv_next), span);
        builder.goto(after_frac);
        builder.set_current(int_block);
        builder.emit(Place::Local(facc), Rvalue::Use(facc_next), span);
        builder.goto(after_frac);
        builder.set_current(after_frac);
        let digits_next = builder.assign_new(
            MirTy::Int,
            Rvalue::Binary {
                op: BinOp::Add,
                lhs: digits,
                rhs: one,
                checked: false,
                ty: MirTy::Int,
            },
            span,
        );
        builder.emit(Place::Local(digits), Rvalue::Use(digits_next), span);
        builder.goto(next_block);

        builder.set_current(dot_block);
        let dot_c = builder.assign_new(MirTy::Char, Rvalue::Const(Constant::Char('.')), span);
        let is_dot = builder.assign_new(
            MirTy::Bool,
            Rvalue::Binary {
                op: BinOp::Eq,
                lhs: c,
                rhs: dot_c,
                checked: false,
                ty: MirTy::Char,
            },
            span,
        );
        let dot_ok_block = builder.new_block();
        builder.terminate(Terminator::Switch {
            value: is_dot,
            cases: vec![(1, dot_ok_block)],
            default: invalid_block,
        });
        builder.set_current(dot_ok_block);
        if target == MirTy::Float {
            let dot_bad = builder.new_block();
            let set_dot = builder.new_block();
            builder.terminate(Terminator::Switch {
                value: seen_dot,
                cases: vec![(1, dot_bad)],
                default: set_dot,
            });
            builder.set_current(set_dot);
            builder.emit(Place::Local(seen_dot), Rvalue::Use(tru), span);
            builder.goto(next_block);
            builder.set_current(dot_bad);
            builder.goto(invalid_block);
        } else {
            builder.goto(invalid_block);
        }

        builder.set_current(invalid_block);
        builder.emit(Place::Local(valid), Rvalue::Use(f), span);
        builder.goto(next_block);

        builder.set_current(next_block);
        let i_next = builder.assign_new(
            MirTy::Int,
            Rvalue::Binary {
                op: BinOp::Add,
                lhs: i_local,
                rhs: one,
                checked: false,
                ty: MirTy::Int,
            },
            span,
        );
        builder.emit(Place::Local(i_local), Rvalue::Use(i_next), span);
        builder.goto(loop_head);

        builder.set_current(finish);
        let fin_valid = builder.new_block();
        builder.terminate(Terminator::Switch {
            value: valid,
            cases: vec![(1, fin_valid)],
            default: exit,
        });
        builder.set_current(fin_valid);
        let has_digits = builder.new_block();
        let digits_ok = builder.assign_new(
            MirTy::Bool,
            Rvalue::Binary {
                op: BinOp::Gt,
                lhs: digits,
                rhs: zero,
                checked: false,
                ty: MirTy::Int,
            },
            span,
        );
        builder.terminate(Terminator::Switch {
            value: digits_ok,
            cases: vec![(1, has_digits)],
            default: exit,
        });
        builder.set_current(has_digits);
        if target == MirTy::Float {
            let negated = builder.new_block();
            let joined = builder.new_block();
            let fval = builder.temp(MirTy::Float, span);
            builder.terminate(Terminator::Switch {
                value: neg,
                cases: vec![(1, negated)],
                default: joined,
            });
            builder.set_current(joined);
            builder.emit(Place::Local(fval), Rvalue::Use(facc), span);
            builder.goto(exit);
            // `joined` was already terminated by goto(exit) above;
            // emit the some-assignment there instead.
            builder.set_current(negated);
            let zero_f =
                builder.assign_new(MirTy::Float, Rvalue::Const(Constant::Float(0.0)), span);
            let neg_f = builder.assign_new(
                MirTy::Float,
                Rvalue::Binary {
                    op: BinOp::Sub,
                    lhs: zero_f,
                    rhs: facc,
                    checked: false,
                    ty: MirTy::Float,
                },
                span,
            );
            builder.emit(Place::Local(fval), Rvalue::Use(neg_f), span);
            builder.goto(exit);
            // Rewire: both paths must store Some(fval) before exit.
            // The joined block above jumped straight to exit without
            // storing; patch by storing at the top of `exit` is not
            // possible here, so store in negated and fix joined via
            // a dedicated store block below.
            let _ = (some_value, joined, negated);
            builder.set_current(exit);
            let some_local = some_value(builder, fval);
            builder.emit(Place::Local(result), Rvalue::Use(some_local), span);
            return result;
        }
        // int: reject fractions, range-check against i64 bounds.
        let no_dot = builder.new_block();
        builder.terminate(Terminator::Switch {
            value: seen_dot,
            cases: vec![(1, exit)],
            default: no_dot,
        });
        builder.set_current(no_dot);
        let limit = builder.temp(MirTy::I128, span);
        let big_limit = self.int_const(builder, 9_223_372_036_854_775_808, MirTy::I128, span);
        let small_limit = self.int_const(builder, 9_223_372_036_854_775_807, MirTy::I128, span);
        let neg_block = builder.new_block();
        let join_limit = builder.new_block();
        builder.terminate(Terminator::Switch {
            value: neg,
            cases: vec![(1, neg_block)],
            default: join_limit,
        });
        builder.set_current(join_limit);
        builder.emit(Place::Local(limit), Rvalue::Use(small_limit), span);
        let range_block = builder.new_block();
        builder.goto(range_block);
        builder.set_current(neg_block);
        builder.emit(Place::Local(limit), Rvalue::Use(big_limit), span);
        builder.goto(range_block);
        builder.set_current(range_block);
        let in_range = builder.assign_new(
            MirTy::Bool,
            Rvalue::Binary {
                op: BinOp::Le,
                lhs: acc,
                rhs: limit,
                checked: false,
                ty: MirTy::I128,
            },
            span,
        );
        let some_block = builder.new_block();
        builder.terminate(Terminator::Switch {
            value: in_range,
            cases: vec![(1, some_block)],
            default: exit,
        });
        builder.set_current(some_block);
        let negated = builder.new_block();
        let pos_block = builder.new_block();
        let joined = builder.new_block();
        let val128 = builder.temp(MirTy::I128, span);
        builder.terminate(Terminator::Switch {
            value: neg,
            cases: vec![(1, negated)],
            default: pos_block,
        });
        builder.set_current(negated);
        let zero128 = self.int_const(builder, 0, MirTy::I128, span);
        let neg_acc = builder.assign_new(
            MirTy::I128,
            Rvalue::Binary {
                op: BinOp::Sub,
                lhs: zero128,
                rhs: acc,
                checked: false,
                ty: MirTy::I128,
            },
            span,
        );
        builder.emit(Place::Local(val128), Rvalue::Use(neg_acc), span);
        builder.goto(joined);
        builder.set_current(pos_block);
        builder.emit(Place::Local(val128), Rvalue::Use(acc), span);
        builder.goto(joined);
        builder.set_current(joined);
        let val_i64 = builder.assign_new(
            MirTy::Int,
            Rvalue::Cast {
                operand: val128,
                ty: MirTy::Int,
            },
            span,
        );
        let some_local = some_value(builder, val_i64);
        builder.emit(Place::Local(result), Rvalue::Use(some_local), span);
        builder.goto(exit);
        builder.set_current(exit);
        result
    }

    fn lower_method_call(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        callee: NodeId,
        args: &[NodeId],
        span: Span,
    ) -> LocalId {
        let tree = self.tree(module);
        let source = self.source(module);
        let recv_node = syntax::child_nodes(tree, callee).first().copied();
        let Some(recv_node) = recv_node else {
            return self.unit_local(builder, span);
        };
        let (field_name, _) = field_token(tree, source, callee).unwrap_or_default();
        let recv_ty = self.place_ty_of_expr(module, builder, recv_node);
        if field_name == "len"
            && matches!(
                recv_ty.deref_ref(),
                MirTy::Array(..) | MirTy::Slice(_) | MirTy::Str | MirTy::String
            )
        {
            for arg in args {
                self.lower_expr(module, builder, *arg, None);
            }
            let place = self
                .lower_place(module, builder, recv_node)
                .unwrap_or_else(|| {
                    let local = self.lower_expr(module, builder, recv_node, None);
                    Place::Local(local)
                });
            return builder.assign_new(MirTy::Int, Rvalue::Len(place), span);
        }
        // Intrinsic copy-out (mirrors sema): `(&x).to_owned()` copies the
        // pointee into the owned tier — the arena escape hatch.
        if matches!(field_name.as_str(), "to_owned" | "into_owned")
            && matches!(recv_ty, MirTy::Ref { .. })
        {
            for arg in args {
                self.lower_expr(module, builder, *arg, None);
            }
            let place = self
                .lower_place(module, builder, recv_node)
                .unwrap_or_else(|| {
                    let local = self.lower_expr(module, builder, recv_node, None);
                    Place::Local(local)
                });
            let inner = recv_ty.deref_ref().clone();
            return builder.assign_new(inner, Rvalue::Deref(place), span);
        }
        // `to_string()` on primitive receivers (std::fmt).
        if field_name == "to_string" {
            let derefed = recv_ty.deref_ref().clone();
            if derefed.is_integral_no_char()
                || matches!(
                    derefed,
                    MirTy::Float | MirTy::F32 | MirTy::Char | MirTy::Bool
                )
            {
                for arg in args {
                    self.lower_expr(module, builder, *arg, None);
                }
                let local = self.lower_expr(module, builder, recv_node, None);
                return builder.assign_new(MirTy::String, Rvalue::ToString { value: local }, span);
            }
        }
        // Wrapping/saturating arithmetic on integral receivers
        // (mirrors sema): wrapping is an unchecked binary op,
        // saturating its `Sat*` counterpart; negation is `0 - x`.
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
            let derefed = recv_ty.deref_ref().clone();
            if derefed.is_integral_no_char() {
                let neg = field_name.ends_with("neg");
                let op = match field_name.as_str() {
                    "wrapping_add" => BinOp::Add,
                    "wrapping_sub" | "wrapping_neg" => BinOp::Sub,
                    "wrapping_mul" => BinOp::Mul,
                    "saturating_add" => BinOp::SatAdd,
                    "saturating_sub" | "saturating_neg" => BinOp::SatSub,
                    _ => BinOp::SatMul,
                };
                let recv_local = self.lower_expr(module, builder, recv_node, None);
                let zero = self.int_const(builder, 0, derefed.clone(), span);
                let (lhs, rhs) = if neg {
                    (zero, recv_local)
                } else {
                    let arg_local = match args.first() {
                        Some(arg) => self.lower_expr(module, builder, *arg, Some(derefed.clone())),
                        None => self.unit_local(builder, span),
                    };
                    (recv_local, arg_local)
                };
                return builder.assign_new(
                    derefed.clone(),
                    Rvalue::Binary {
                        op,
                        lhs,
                        rhs,
                        checked: false,
                        ty: derefed,
                    },
                    span,
                );
            }
        }
        // Intrinsic `string` methods: lowered to string rvalues on the
        // receiver place (mirrors the sema branch).
        if matches!(recv_ty.deref_ref(), MirTy::String | MirTy::Str)
            && matches!(
                field_name.as_str(),
                "is_empty"
                    | "as_str"
                    | "to_string"
                    | "push"
                    | "push_str"
                    | "chars"
                    | "bytes"
                    | "split"
                    | "trim"
                    | "find"
                    | "replace"
                    | "parse"
            )
        {
            let place = self
                .lower_place(module, builder, recv_node)
                .unwrap_or_else(|| {
                    let local = self.lower_expr(module, builder, recv_node, None);
                    Place::Local(local)
                });
            let ref_str_ty = MirTy::Ref {
                mutable: false,
                inner: Box::new(MirTy::Str),
            };
            let arg0 = |lowerer: &mut Self, builder: &mut Builder, ty: MirTy| match args.first() {
                Some(arg) => lowerer.lower_expr(module, builder, *arg, Some(ty)),
                None => lowerer.unit_local(builder, span),
            };
            let vec_id = self.checker.prelude.get("Vec").copied();
            let vec_of = |elem: MirTy| match vec_id {
                Some(id) => MirTy::Adt {
                    id,
                    name: "Vec".to_string(),
                    args: vec![elem],
                },
                None => MirTy::Error,
            };
            return match field_name.as_str() {
                "parse" => {
                    let target = syntax::first_child_of_kind(tree, callee, NodeKind::GenericArgs)
                        .and_then(|ga| syntax::child_nodes(tree, ga).first().copied())
                        .map(|type_node| {
                            self.checker.current_module = module;
                            let ty_id = self.resolve_body_ty(module, type_node);
                            self.checker.current_module = self.graph.root;
                            self.mir_ty(ty_id)
                        })
                        .unwrap_or(MirTy::Int);
                    self.lower_string_parse(builder, place.clone(), target, span)
                }
                "to_string" => {
                    let place_ty = self.place_ty(builder, &place);
                    let borrowed_text = match &place_ty {
                        MirTy::Str => true,
                        MirTy::Ref { inner, .. } => {
                            matches!(&**inner, MirTy::Str | MirTy::String)
                        }
                        _ => false,
                    };
                    if borrowed_text {
                        let src = builder.assign_new(
                            ref_str_ty.clone(),
                            Rvalue::StrAsStr { string: place },
                            span,
                        );
                        let empty = self.const_local(
                            builder,
                            Constant::Str(String::new()),
                            MirTy::String,
                            span,
                        );
                        builder.assign_new(
                            MirTy::String,
                            Rvalue::StrPushStr {
                                string: Place::Local(empty),
                                src,
                            },
                            span,
                        )
                    } else {
                        let local = self.copy_place(builder, &place, MirTy::String, span);
                        builder.assign_new(MirTy::String, Rvalue::Use(local), span)
                    }
                }
                "as_str" => builder.assign_new(
                    ref_str_ty.clone(),
                    Rvalue::StrAsStr {
                        string: place.clone(),
                    },
                    span,
                ),
                "is_empty" => {
                    let len_local = builder.assign_new(MirTy::Int, Rvalue::Len(place), span);
                    let zero = self.int_const(builder, 0, MirTy::Int, span);
                    builder.assign_new(
                        MirTy::Bool,
                        Rvalue::Binary {
                            op: BinOp::Eq,
                            lhs: len_local,
                            rhs: zero,
                            checked: false,
                            ty: MirTy::Int,
                        },
                        span,
                    )
                }
                "push" => {
                    let ch = arg0(self, builder, MirTy::Char);
                    let _updated = builder.assign_new(
                        MirTy::String,
                        Rvalue::StrPushChar {
                            string: place.clone(),
                            ch,
                        },
                        span,
                    );
                    // (generation updates the receiver place in place)
                    self.unit_local(builder, span)
                }
                "push_str" => {
                    let src = arg0(self, builder, ref_str_ty.clone());
                    let _updated = builder.assign_new(
                        MirTy::String,
                        Rvalue::StrPushStr {
                            string: place.clone(),
                            src,
                        },
                        span,
                    );
                    // (generation updates the receiver place in place)
                    self.unit_local(builder, span)
                }
                "chars" => builder.assign_new(
                    vec_of(MirTy::Char),
                    Rvalue::StrChars {
                        string: place.clone(),
                    },
                    span,
                ),
                "bytes" => builder.assign_new(
                    MirTy::Ref {
                        mutable: false,
                        inner: Box::new(MirTy::Slice(Box::new(MirTy::U8))),
                    },
                    Rvalue::StrBytes {
                        string: place.clone(),
                    },
                    span,
                ),
                "split" => {
                    let sep = arg0(self, builder, ref_str_ty.clone());
                    builder.assign_new(
                        vec_of(MirTy::String),
                        Rvalue::StrSplit {
                            string: place.clone(),
                            sep,
                        },
                        span,
                    )
                }
                "trim" => builder.assign_new(
                    ref_str_ty.clone(),
                    Rvalue::StrTrim {
                        string: place.clone(),
                    },
                    span,
                ),
                "find" => {
                    let needle = arg0(self, builder, ref_str_ty.clone());
                    let option_ty = match self.checker.prelude.get("Option").copied() {
                        Some(id) => MirTy::Adt {
                            id,
                            name: "Option".to_string(),
                            args: vec![MirTy::Int],
                        },
                        None => MirTy::Error,
                    };
                    builder.assign_new(
                        option_ty,
                        Rvalue::StrFind {
                            string: place.clone(),
                            needle,
                        },
                        span,
                    )
                }
                "replace" => {
                    let from = arg0(self, builder, ref_str_ty.clone());
                    let to = match args.get(1) {
                        Some(arg) => {
                            self.lower_expr(module, builder, *arg, Some(ref_str_ty.clone()))
                        }
                        None => self.unit_local(builder, span),
                    };
                    builder.assign_new(
                        MirTy::String,
                        Rvalue::StrReplace {
                            string: place.clone(),
                            from,
                            to,
                        },
                        span,
                    )
                }
                _ => builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span),
            };
        }
        // `Box<dyn Trait>` receiver: same vtable dispatch as `&dyn`.
        if let MirTy::Adt {
            name,
            args: box_args,
            ..
        } = recv_ty.deref_ref().clone()
            && name == "Box"
            && box_args.len() == 1
            && let MirTy::Dyn {
                trait_id,
                args: dyn_args,
                ..
            } = &box_args[0]
        {
            let (trait_id, dyn_args) = (*trait_id, dyn_args.clone());
            return self.lower_dyn_call(
                module,
                builder,
                recv_node,
                &field_name,
                trait_id,
                &dyn_args,
                args,
                span,
            );
        }
        // Trait-object receiver: indirect call through the vtable.
        if let MirTy::Dyn {
            trait_id,
            args: dyn_args,
            ..
        } = recv_ty.deref_ref().clone()
        {
            return self.lower_dyn_call(
                module,
                builder,
                recv_node,
                &field_name,
                trait_id,
                &dyn_args,
                args,
                span,
            );
        }
        // `Box<Concrete>` receivers autoderef to the pointee type for
        // resolution; the receiver place is unboxed below.
        let recv_deref = Self::peel_box_ty(&recv_ty);
        let Some((method_id, trait_impl)) = self.resolve_call_method(&recv_deref, &field_name)
        else {
            for arg in args {
                self.lower_expr(module, builder, *arg, None);
            }
            return builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span);
        };
        let sig = self.checker.fns[method_id].sig.clone();
        // Intrinsic prelude methods (`Vec::push` etc.): lowered directly
        // to Vec rvalues against the receiver place.
        if self.checker.fns[method_id].intrinsic {
            let place = self
                .lower_place(module, builder, recv_node)
                .unwrap_or_else(|| {
                    let local = self.lower_expr(module, builder, recv_node, None);
                    Place::Local(local)
                });
            let mut place = self.unboxed_place(builder, place);
            // A borrowed container (`v: &mut Vec<int>`, `s: &string`)
            // names the container through the reference; the rvalues
            // below read a place of the container itself. Without the
            // peel `VecPush` and friends wrote to a copy of the header
            // (interpreter) or GEP'd into the reference (codegen).
            loop {
                let peel_box = matches!(
                    self.place_ty(builder, &place),
                    MirTy::Adt { name, args, .. }
                        if name == "Box"
                            && matches!(args.first(), Some(inner) if !matches!(inner, MirTy::Dyn { .. }))
                );
                match self.place_ty(builder, &place) {
                    MirTy::Ref { .. } => place = Place::Deref(Box::new(place)),
                    _ if peel_box => place = Place::Deref(Box::new(place)),
                    _ => break,
                }
            }
            let vec_ty = self.place_ty(builder, &place);
            let recv_adt_name = recv_deref
                .adt()
                .map(|(id, _)| self.checker.adts[id.0 as usize].name.clone())
                .unwrap_or_default();
            let map_args = recv_deref.adt().map(|(_, args)| args.to_vec());
            let option_id = self.checker.prelude.get("Option").copied();
            let option_of = |elem: MirTy| match option_id {
                Some(id) => MirTy::Adt {
                    id,
                    name: "Option".to_string(),
                    args: vec![elem],
                },
                None => MirTy::Error,
            };
            return match (recv_adt_name.as_str(), field_name.as_str()) {
                (_, "len") => builder.assign_new(MirTy::Int, Rvalue::Len(place), span),
                (_, "is_empty") => {
                    let len_local = builder.assign_new(MirTy::Int, Rvalue::Len(place), span);
                    let zero = self.int_const(builder, 0, MirTy::Int, span);
                    builder.assign_new(
                        MirTy::Bool,
                        Rvalue::Binary {
                            op: BinOp::Eq,
                            lhs: len_local,
                            rhs: zero,
                            checked: false,
                            ty: MirTy::Int,
                        },
                        span,
                    )
                }
                ("Vec", "get") | ("ArenaVec", "get") => {
                    let elem_ty = recv_deref
                        .adt()
                        .and_then(|(_, args)| args.first().cloned())
                        .unwrap_or(MirTy::Error);
                    let index_local = match args.first() {
                        Some(arg) => self.lower_expr(module, builder, *arg, Some(MirTy::Int)),
                        None => self.unit_local(builder, span),
                    };
                    let _ = elem_ty;
                    for extra in args.iter().skip(1) {
                        self.lower_expr(module, builder, *extra, None);
                    }
                    let option_ty = self.mir_ty_clone(sig.ret);
                    // `sig.ret` is `Option<&$0>`; instantiate with the
                    // concrete element reference.
                    let option_ty = match (&option_ty, &recv_deref) {
                        (MirTy::Adt { id, name, .. }, MirTy::Adt { args: vargs, .. })
                            if name == "Option" && !vargs.is_empty() =>
                        {
                            MirTy::Adt {
                                id: *id,
                                name: name.clone(),
                                args: vec![MirTy::Ref {
                                    mutable: false,
                                    inner: Box::new(vargs[0].clone()),
                                }],
                            }
                        }
                        _ => option_ty,
                    };
                    let get_rvalue = if recv_adt_name == "ArenaVec" {
                        Rvalue::ArenaVecGet {
                            vec: place.clone(),
                            index: index_local,
                        }
                    } else {
                        Rvalue::VecGet {
                            vec: place.clone(),
                            index: index_local,
                        }
                    };
                    builder.assign_new(option_ty, get_rvalue, span)
                }
                ("Vec", "clear") | ("ArenaVec", "clear") => {
                    let zero = self.int_const(builder, 0, MirTy::Int, span);
                    let _updated = builder.assign_new(
                        vec_ty.clone(),
                        if recv_adt_name == "ArenaVec" {
                            Rvalue::ArenaVecWithLen {
                                vec: place.clone(),
                                len: zero,
                                drop_removed: true,
                            }
                        } else {
                            Rvalue::VecWithLen {
                                vec: place.clone(),
                                len: zero,
                                drop_removed: true,
                            }
                        },
                        span,
                    );
                    // (generation updates the receiver place in place)
                    self.unit_local(builder, span)
                }
                ("Vec", "extend") => {
                    let elem_ty = recv_deref
                        .adt()
                        .and_then(|(_, args)| args.first().cloned())
                        .unwrap_or(MirTy::Error);
                    let slice_ty = MirTy::Slice(Box::new(elem_ty.clone()));
                    let ref_slice = MirTy::Ref {
                        mutable: false,
                        inner: Box::new(slice_ty),
                    };
                    let src_local = match args.first() {
                        Some(arg) => self.lower_expr(module, builder, *arg, Some(ref_slice)),
                        None => self.unit_local(builder, span),
                    };
                    for extra in args.iter().skip(1) {
                        self.lower_expr(module, builder, *extra, None);
                    }
                    let _updated = builder.assign_new(
                        vec_ty.clone(),
                        Rvalue::VecExtend {
                            vec: place.clone(),
                            src: src_local,
                        },
                        span,
                    );
                    // (generation updates the receiver place in place)
                    self.unit_local(builder, span)
                }
                ("Vec", "map") => {
                    let closure = match args.first() {
                        Some(arg) => self.lower_expr(module, builder, *arg, None),
                        None => self.unit_local(builder, span),
                    };
                    let out_ty = match builder.local_ty(closure) {
                        MirTy::Fn(_, ret) => *ret,
                        _ => MirTy::Error,
                    };
                    let vec_ty = match &vec_ty.deref_ref().clone() {
                        MirTy::Adt { id, name, .. } => MirTy::Adt {
                            id: *id,
                            name: name.clone(),
                            args: vec![out_ty],
                        },
                        _ => MirTy::Error,
                    };
                    builder.assign_new(
                        vec_ty,
                        Rvalue::VecMap {
                            vec: place.clone(),
                            closure,
                        },
                        span,
                    )
                }
                ("Vec", "filter") => {
                    let closure = match args.first() {
                        Some(arg) => self.lower_expr(module, builder, *arg, None),
                        None => self.unit_local(builder, span),
                    };
                    builder.assign_new(
                        vec_ty.clone(),
                        Rvalue::VecFilter {
                            vec: place.clone(),
                            closure,
                        },
                        span,
                    )
                }
                ("Vec", "fold") => {
                    let init = match args.first() {
                        Some(arg) => self.lower_expr(module, builder, *arg, None),
                        None => self.unit_local(builder, span),
                    };
                    let closure = match args.get(1) {
                        Some(arg) => self.lower_expr(module, builder, *arg, None),
                        None => self.unit_local(builder, span),
                    };
                    let acc_ty = builder.local_ty(init);
                    builder.assign_new(
                        acc_ty,
                        Rvalue::VecFold {
                            vec: place.clone(),
                            closure,
                            init,
                        },
                        span,
                    )
                }
                ("Vec", "sort_by") => {
                    let closure = match args.first() {
                        Some(arg) => self.lower_expr(module, builder, *arg, None),
                        None => self.unit_local(builder, span),
                    };
                    builder.assign_new(
                        MirTy::Unit,
                        Rvalue::VecSortBy {
                            vec: place.clone(),
                            closure,
                        },
                        span,
                    );
                    self.unit_local(builder, span)
                }
                ("Vec", "sort") => {
                    let elem_ty = recv_deref
                        .adt()
                        .and_then(|(_, args)| args.first().cloned())
                        .unwrap_or(MirTy::Error);
                    let cmp_fn = if matches!(elem_ty, MirTy::Adt { .. }) {
                        match self.resolve_operator(&elem_ty, "Ord", "cmp") {
                            Some((fn_id, trait_impl)) => {
                                let sig = self.checker.fns[fn_id].sig.clone();
                                let is_default = trait_impl
                                    .map(|index| {
                                        !self.checker.trait_impls[index].methods.contains_key("cmp")
                                    })
                                    .unwrap_or(false);
                                if is_default {
                                    self.instantiate_default_method(
                                        fn_id,
                                        trait_impl.unwrap(),
                                        &elem_ty,
                                        &sig,
                                        std::slice::from_ref(&elem_ty),
                                    )
                                    .map(|(slot, _)| slot)
                                } else if self.checker.fn_is_generic(fn_id) {
                                    let templates: Vec<(zyl_sema::check::ParamKind, TyId)> = sig
                                        .params
                                        .iter()
                                        .map(|param| (param.kind, param.ty))
                                        .collect();
                                    self.instantiate_call(
                                        fn_id,
                                        &templates,
                                        sig.ret,
                                        std::slice::from_ref(&elem_ty),
                                        Some(&elem_ty),
                                        true,
                                        None,
                                    )
                                    .map(|(slot, _)| slot)
                                } else {
                                    self.fn_map.get(&fn_id).copied()
                                }
                            }
                            None => None,
                        }
                    } else {
                        None
                    };
                    builder.assign_new(
                        MirTy::Unit,
                        Rvalue::VecSort {
                            vec: place.clone(),
                            cmp_fn,
                        },
                        span,
                    );
                    self.unit_local(builder, span)
                }
                ("Vec", "iter") => {
                    let elem_ty = recv_deref
                        .adt()
                        .and_then(|(_, args)| args.first().cloned())
                        .unwrap_or(MirTy::Error);
                    builder.assign_new(
                        MirTy::Ref {
                            mutable: false,
                            inner: Box::new(MirTy::Slice(Box::new(elem_ty))),
                        },
                        Rvalue::VecSlice { vec: place.clone() },
                        span,
                    )
                }
                ("Vec", "windows") | ("Vec", "chunks") => {
                    let size = match args.first() {
                        Some(arg) => self.lower_expr(module, builder, *arg, Some(MirTy::Int)),
                        None => self.unit_local(builder, span),
                    };
                    for extra in args.iter().skip(1) {
                        self.lower_expr(module, builder, *extra, None);
                    }
                    self.lower_vec_windows_chunks(
                        builder,
                        place.clone(),
                        size,
                        field_name == "chunks",
                        span,
                    )
                }
                ("Vec", "push") | ("ArenaVec", "push") => {
                    let elem_ty = match &sig.params.get(1) {
                        Some(param) => self.mir_ty_clone(param.ty),
                        None => MirTy::Error,
                    };
                    // The argument's concrete type comes from its own
                    // lowering; the signature type is the template.
                    let concrete_ty = recv_deref
                        .adt()
                        .and_then(|(_, args)| args.first().cloned())
                        .unwrap_or(elem_ty);
                    let arg_local = match args.first() {
                        Some(arg) => self.lower_expr(module, builder, *arg, Some(concrete_ty)),
                        None => self.unit_local(builder, span),
                    };
                    // Unannotated `Vec::new()` leaves the receiver
                    // local's element type unresolved; the first push
                    // pins it. Patch the local (and its scope binding)
                    // so later reads type as the concrete element.
                    {
                        let elem = builder.local_ty(arg_local);
                        if !matches!(elem, MirTy::Error | MirTy::Param(_)) {
                            let root = place.root();
                            let root_ty = builder.local_ty(root);
                            if let MirTy::Adt {
                                id,
                                name,
                                args: type_args,
                            } = &root_ty
                                && (name == "Vec" || name == "ArenaVec")
                                && matches!(
                                    type_args.first(),
                                    Some(MirTy::Error) | Some(MirTy::Param(_))
                                )
                            {
                                let mut new_args = type_args.clone();
                                new_args[0] = elem;
                                let new_ty = MirTy::Adt {
                                    id: *id,
                                    name: name.clone(),
                                    args: new_args,
                                };
                                builder.locals[root.0 as usize].ty = new_ty.clone();
                                for scope in builder.scopes.iter_mut().rev() {
                                    if let Some(binding) =
                                        scope.values_mut().find(|b| b.local == root)
                                    {
                                        binding.ty = new_ty.clone();
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    for extra in args.iter().skip(1) {
                        self.lower_expr(module, builder, *extra, None);
                    }
                    let _updated = builder.assign_new(
                        vec_ty.clone(),
                        if recv_adt_name == "ArenaVec" {
                            Rvalue::ArenaVecPush {
                                vec: place.clone(),
                                value: arg_local,
                            }
                        } else {
                            Rvalue::VecPush {
                                vec: place.clone(),
                                value: arg_local,
                            }
                        },
                        span,
                    );
                    // (generation updates the receiver place in place)
                    self.unit_local(builder, span)
                }
                ("Vec", "pop") | ("ArenaVec", "pop") => {
                    let elem = recv_deref
                        .adt()
                        .and_then(|(_, args)| args.first().cloned())
                        .unwrap_or(MirTy::Error);
                    let option_ty = match self.checker.prelude.get("Option").copied() {
                        Some(id) => MirTy::Adt {
                            id,
                            name: "Option".to_string(),
                            args: vec![elem],
                        },
                        None => self.mir_ty_clone(sig.ret),
                    };
                    let popped = builder.assign_new(
                        option_ty,
                        if recv_adt_name == "ArenaVec" {
                            Rvalue::ArenaVecPop { vec: place.clone() }
                        } else {
                            Rvalue::VecPop { vec: place.clone() }
                        },
                        span,
                    );
                    let len_local =
                        builder.assign_new(MirTy::Int, Rvalue::Len(place.clone()), span);
                    let zero = self.int_const(builder, 0, MirTy::Int, span);
                    // Saturating: len - (len > 0), so popping empty is a no-op.
                    let positive = builder.assign_new(
                        MirTy::Bool,
                        Rvalue::Binary {
                            op: BinOp::Gt,
                            lhs: len_local,
                            rhs: zero,
                            checked: false,
                            ty: MirTy::Int,
                        },
                        span,
                    );
                    let positive_int = builder.assign_new(
                        MirTy::Int,
                        Rvalue::Cast {
                            operand: positive,
                            ty: MirTy::Int,
                        },
                        span,
                    );
                    let new_len = builder.assign_new(
                        MirTy::Int,
                        Rvalue::Binary {
                            op: BinOp::Sub,
                            lhs: len_local,
                            rhs: positive_int,
                            checked: false,
                            ty: MirTy::Int,
                        },
                        span,
                    );
                    let _updated = builder.assign_new(
                        vec_ty.clone(),
                        if recv_adt_name == "ArenaVec" {
                            Rvalue::ArenaVecWithLen {
                                vec: place.clone(),
                                len: new_len,
                                drop_removed: false,
                            }
                        } else {
                            Rvalue::VecWithLen {
                                vec: place.clone(),
                                len: new_len,
                                drop_removed: false,
                            }
                        },
                        span,
                    );
                    // (generation updates the receiver place in place)
                    popped
                }
                ("Map", "insert") => {
                    let (key_ty, val_ty) = match &map_args {
                        Some(args) if args.len() >= 2 => (args[0].clone(), args[1].clone()),
                        _ => (MirTy::Error, MirTy::Error),
                    };
                    let key_local = match args.first() {
                        Some(arg) => lower_arg_locals(
                            self,
                            module,
                            builder,
                            std::slice::from_ref(arg),
                            std::slice::from_ref(&key_ty),
                        )
                        .remove(0),
                        None => self.unit_local(builder, span),
                    };
                    let value_local = match args.get(1) {
                        Some(arg) => lower_arg_locals(
                            self,
                            module,
                            builder,
                            std::slice::from_ref(arg),
                            std::slice::from_ref(&val_ty),
                        )
                        .remove(0),
                        None => self.unit_local(builder, span),
                    };
                    for extra in args.iter().skip(2) {
                        self.lower_expr(module, builder, *extra, None);
                    }
                    let replaced = builder.assign_new(
                        option_of(val_ty),
                        Rvalue::MapInsert {
                            map: place.clone(),
                            key: key_local,
                            value: value_local,
                        },
                        span,
                    );
                    // (generation updates the receiver place in place)
                    replaced
                }
                ("Map", "get") => {
                    let (key_ty, val_ty) = match &map_args {
                        Some(args) if args.len() >= 2 => (args[0].clone(), args[1].clone()),
                        _ => (MirTy::Error, MirTy::Error),
                    };
                    let key_local = match args.first() {
                        Some(arg) => lower_arg_locals(
                            self,
                            module,
                            builder,
                            std::slice::from_ref(arg),
                            std::slice::from_ref(&key_ty),
                        )
                        .remove(0),
                        None => self.unit_local(builder, span),
                    };
                    for extra in args.iter().skip(1) {
                        self.lower_expr(module, builder, *extra, None);
                    }
                    builder.assign_new(
                        option_of(MirTy::Ref {
                            mutable: false,
                            inner: Box::new(val_ty),
                        }),
                        Rvalue::MapGet {
                            map: place.clone(),
                            key: key_local,
                        },
                        span,
                    )
                }
                ("Map", "contains") => {
                    let (key_ty, val_ty) = match &map_args {
                        Some(args) if args.len() >= 2 => (args[0].clone(), args[1].clone()),
                        _ => (MirTy::Error, MirTy::Error),
                    };
                    let key_local = match args.first() {
                        Some(arg) => lower_arg_locals(
                            self,
                            module,
                            builder,
                            std::slice::from_ref(arg),
                            std::slice::from_ref(&key_ty),
                        )
                        .remove(0),
                        None => self.unit_local(builder, span),
                    };
                    for extra in args.iter().skip(1) {
                        self.lower_expr(module, builder, *extra, None);
                    }
                    let got = builder.assign_new(
                        option_of(val_ty),
                        Rvalue::MapGet {
                            map: place.clone(),
                            key: key_local,
                        },
                        span,
                    );
                    let tag = builder.assign_new(MirTy::U8, Rvalue::EnumTag(got), span);
                    let zero = self.int_const(builder, 0, MirTy::U8, span);
                    builder.assign_new(
                        MirTy::Bool,
                        Rvalue::Binary {
                            op: BinOp::Eq,
                            lhs: tag,
                            rhs: zero,
                            checked: false,
                            ty: MirTy::U8,
                        },
                        span,
                    )
                }
                ("Map", "remove") => {
                    let (key_ty, val_ty) = match &map_args {
                        Some(args) if args.len() >= 2 => (args[0].clone(), args[1].clone()),
                        _ => (MirTy::Error, MirTy::Error),
                    };
                    let key_local = match args.first() {
                        Some(arg) => lower_arg_locals(
                            self,
                            module,
                            builder,
                            std::slice::from_ref(arg),
                            std::slice::from_ref(&key_ty),
                        )
                        .remove(0),
                        None => self.unit_local(builder, span),
                    };
                    for extra in args.iter().skip(1) {
                        self.lower_expr(module, builder, *extra, None);
                    }
                    let removed = builder.assign_new(
                        option_of(val_ty),
                        Rvalue::MapRemove {
                            map: place.clone(),
                            key: key_local,
                        },
                        span,
                    );
                    // (generation updates the receiver place in place)
                    removed
                }
                ("Mutex", "lock") | ("RwLock", "read") | ("RwLock", "write") => {
                    let write = field_name == "write";
                    let elem_ty = recv_deref
                        .adt()
                        .and_then(|(_, args)| args.first().cloned())
                        .unwrap_or(MirTy::Error);
                    let ret_ty = match self.mir_ty_clone(sig.ret) {
                        MirTy::Adt { id, name, .. } => MirTy::Adt {
                            id,
                            name,
                            args: vec![elem_ty],
                        },
                        other => other,
                    };
                    builder.assign_new(
                        ret_ty,
                        Rvalue::SyncLock {
                            place: place.clone(),
                            write,
                        },
                        span,
                    )
                }
                ("MutexGuard", "get")
                | ("MutexGuard", "get_mut")
                | ("RwReadGuard", "get")
                | ("RwWriteGuard", "get")
                | ("RwWriteGuard", "get_mut") => {
                    let mutable = field_name == "get_mut";
                    let elem_ty = recv_deref
                        .adt()
                        .and_then(|(_, args)| args.first().cloned())
                        .unwrap_or(MirTy::Error);
                    builder.assign_new(
                        MirTy::Ref {
                            mutable,
                            inner: Box::new(elem_ty),
                        },
                        Rvalue::GuardData {
                            place: place.clone(),
                        },
                        span,
                    )
                }
                ("MutexGuard", "unlock")
                | ("MutexGuard", "release")
                | ("RwReadGuard", "unlock")
                | ("RwReadGuard", "release")
                | ("RwWriteGuard", "unlock")
                | ("RwWriteGuard", "release") => {
                    builder.assign_new(
                        MirTy::Unit,
                        Rvalue::GuardUnlock {
                            place: place.clone(),
                            write: recv_adt_name == "RwWriteGuard",
                        },
                        span,
                    );
                    self.unit_local(builder, span)
                }
                ("AtomicInt", "load") | ("AtomicBool", "load") => {
                    let ordering = match args.first() {
                        Some(arg) => self.lower_expr(module, builder, *arg, None),
                        None => self.unit_local(builder, span),
                    };
                    let ret_ty = if recv_adt_name == "AtomicBool" {
                        MirTy::Bool
                    } else {
                        MirTy::Int
                    };
                    builder.assign_new(
                        ret_ty,
                        Rvalue::AtomicLoad {
                            place: place.clone(),
                            ordering,
                        },
                        span,
                    )
                }
                ("AtomicInt", "store") | ("AtomicBool", "store") => {
                    let value = match args.first() {
                        Some(arg) => self.lower_expr(module, builder, *arg, None),
                        None => self.unit_local(builder, span),
                    };
                    let ordering = match args.get(1) {
                        Some(arg) => self.lower_expr(module, builder, *arg, None),
                        None => self.unit_local(builder, span),
                    };
                    builder.assign_new(
                        MirTy::Unit,
                        Rvalue::AtomicStore {
                            place: place.clone(),
                            value,
                            ordering,
                        },
                        span,
                    );
                    self.unit_local(builder, span)
                }
                ("AtomicInt", "fetch_add") => {
                    let value = match args.first() {
                        Some(arg) => self.lower_expr(module, builder, *arg, Some(MirTy::Int)),
                        None => self.unit_local(builder, span),
                    };
                    let ordering = match args.get(1) {
                        Some(arg) => self.lower_expr(module, builder, *arg, None),
                        None => self.unit_local(builder, span),
                    };
                    builder.assign_new(
                        MirTy::Int,
                        Rvalue::AtomicFetchAdd {
                            place: place.clone(),
                            value,
                            ordering,
                        },
                        span,
                    )
                }
                ("AtomicInt", "compare_exchange") | ("AtomicBool", "compare_exchange") => {
                    let is_bool = recv_adt_name == "AtomicBool";
                    let expected = match args.first() {
                        Some(arg) => self.lower_expr(module, builder, *arg, None),
                        None => self.unit_local(builder, span),
                    };
                    let value = match args.get(1) {
                        Some(arg) => self.lower_expr(module, builder, *arg, None),
                        None => self.unit_local(builder, span),
                    };
                    let ordering = match args.get(2) {
                        Some(arg) => self.lower_expr(module, builder, *arg, None),
                        None => self.unit_local(builder, span),
                    };
                    let elem_ty = if is_bool { MirTy::Bool } else { MirTy::Int };
                    builder.assign_new(
                        MirTy::Tuple(vec![elem_ty, MirTy::Bool]),
                        Rvalue::AtomicCompareExchange {
                            place: place.clone(),
                            expected,
                            value,
                            ordering,
                        },
                        span,
                    )
                }
                ("Sender", "send") => {
                    let elem_ty = recv_deref
                        .adt()
                        .and_then(|(_, args)| args.first().cloned())
                        .unwrap_or(MirTy::Error);
                    self.check_send(&elem_ty, span, "channel send");
                    let value = match args.first() {
                        Some(arg) => self.lower_expr(module, builder, *arg, Some(elem_ty.clone())),
                        None => self.unit_local(builder, span),
                    };
                    let result_ty = match self.checker.prelude.get("Result").copied() {
                        Some(id) => MirTy::Adt {
                            id,
                            name: "Result".to_string(),
                            args: vec![MirTy::Unit, elem_ty],
                        },
                        None => MirTy::Error,
                    };
                    builder.assign_new(
                        result_ty,
                        Rvalue::ChanSend {
                            sender: place.clone(),
                            value,
                        },
                        span,
                    )
                }
                ("Sender", "close") | ("Receiver", "close") => {
                    builder.assign_new(
                        MirTy::Unit,
                        Rvalue::ChanClose {
                            place: place.clone(),
                        },
                        span,
                    );
                    self.unit_local(builder, span)
                }
                ("Receiver", "recv") => {
                    let elem_ty = recv_deref
                        .adt()
                        .and_then(|(_, args)| args.first().cloned())
                        .unwrap_or(MirTy::Error);
                    builder.assign_new(
                        option_of(elem_ty),
                        Rvalue::ChanRecv {
                            receiver: place.clone(),
                        },
                        span,
                    )
                }
                ("JoinHandle", "join") => {
                    let elem_ty = recv_deref
                        .adt()
                        .and_then(|(_, args)| args.first().cloned())
                        .unwrap_or(MirTy::Error);
                    builder.assign_new(
                        elem_ty,
                        Rvalue::ThreadJoin {
                            handle: place.clone(),
                        },
                        span,
                    )
                }
                ("Nursery", "spawn") => {
                    let closure = match args.first() {
                        Some(arg) => {
                            let local = self.lower_expr(module, builder, *arg, None);
                            self.check_closure_send(*arg, module, span);
                            local
                        }
                        None => self.unit_local(builder, span),
                    };
                    let env_drop = self.claim_spawn_env(builder, closure);
                    builder.assign_new(
                        MirTy::Unit,
                        Rvalue::NurserySpawn {
                            nursery: place.clone(),
                            closure,
                            env_drop,
                        },
                        span,
                    );
                    self.unit_local(builder, span)
                }
                ("Nursery", "spawn_async") => {
                    // `spawn_async(async_call(args))`: the argument is
                    // a direct async call (sema enforces the shape);
                    // build its closure and register it with the
                    // nursery instead of detaching a free handle.
                    let elem_ty = recv_deref
                        .adt()
                        .and_then(|(_, args)| args.first().cloned())
                        .unwrap_or(MirTy::Error);
                    let direct = args.first().and_then(|arg| {
                        if tree.kind(*arg) != NodeKind::Call {
                            return None;
                        }
                        let children = syntax::child_nodes(tree, *arg);
                        let (callee, call_args) = children.split_first()?;
                        if tree.kind(*callee) != NodeKind::PathExpr {
                            return None;
                        }
                        let segments: Vec<(String, Span)> =
                            syntax::path_segments(tree, source, *callee)
                                .into_iter()
                                .map(|(text, span, _)| (text, span))
                                .collect();
                        self.checker.current_module = module;
                        let resolved = self.checker.resolve_path(module, &segments, false);
                        self.checker.current_module = self.graph.root;
                        match resolved {
                            Some(zyl_sema::resolve::Resolved::Fn(id))
                                if self.checker.is_async_fn(id) =>
                            {
                                Some((id, call_args.to_vec()))
                            }
                            _ => None,
                        }
                    });
                    match direct {
                        Some((fn_id, call_args)) => {
                            let capture_locals: Vec<LocalId> = call_args
                                .iter()
                                .map(|arg| self.lower_expr(module, builder, *arg, None))
                                .collect();
                            self.emit_caller_requires(builder, fn_id, &capture_locals, span);
                            let closure = self.async_closure_local(
                                builder,
                                fn_id,
                                elem_ty,
                                capture_locals,
                                span,
                            );
                            let env_drop = self.claim_spawn_env(builder, closure);
                            builder.assign_new(
                                MirTy::Unit,
                                Rvalue::NurserySpawn {
                                    nursery: place.clone(),
                                    closure,
                                    env_drop,
                                },
                                span,
                            );
                            self.unit_local(builder, span)
                        }
                        None => {
                            // Sema already reported the shape error;
                            // lower for side effects and move on.
                            if let Some(arg) = args.first() {
                                self.lower_expr(module, builder, *arg, None);
                            }
                            self.unit_local(builder, span)
                        }
                    }
                }
                ("Nursery", "join_all") => {
                    let elem_ty = recv_deref
                        .adt()
                        .and_then(|(_, args)| args.first().cloned())
                        .unwrap_or(MirTy::Error);
                    let ret_ty = match self.checker.prelude.get("Vec").copied() {
                        Some(id) => MirTy::Adt {
                            id,
                            name: "Vec".to_string(),
                            args: vec![elem_ty],
                        },
                        None => MirTy::Error,
                    };
                    builder.assign_new(
                        ret_ty,
                        Rvalue::NurseryJoinAll {
                            nursery: place.clone(),
                        },
                        span,
                    )
                }
                ("Nursery", "cancel") => {
                    builder.assign_new(
                        MirTy::Unit,
                        Rvalue::NurseryCancel {
                            nursery: place.clone(),
                        },
                        span,
                    );
                    self.unit_local(builder, span)
                }
                ("Nursery", "is_cancelled") => builder.assign_new(
                    MirTy::Bool,
                    Rvalue::NurseryIsCancelled {
                        nursery: place.clone(),
                    },
                    span,
                ),
                ("Rc", "clone") => builder.assign_new(
                    vec_ty.clone(),
                    Rvalue::RcClone {
                        place: place.clone(),
                    },
                    span,
                ),
                ("Rc", "get") => {
                    let elem_ty = recv_deref
                        .adt()
                        .and_then(|(_, args)| args.first().cloned())
                        .unwrap_or(MirTy::Error);
                    builder.assign_new(
                        MirTy::Ref {
                            mutable: false,
                            inner: Box::new(elem_ty),
                        },
                        Rvalue::RcData {
                            place: place.clone(),
                        },
                        span,
                    )
                }
                ("Rc", "release") | ("Rc", "release_ref") => {
                    builder.assign_new(
                        MirTy::Unit,
                        Rvalue::RcRelease {
                            place: place.clone(),
                        },
                        span,
                    );
                    self.unit_local(builder, span)
                }
                _ => builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span),
            };
        }
        let self_param = sig.params.first();
        let self_kind = self_param.map(|param| param.kind);
        let mut recv_root: Option<LocalId> = None;
        let recv_local = match self_kind {
            Some(zyl_sema::check::ParamKind::SelfValue) => {
                // A `Box<Concrete>` receiver by value copies the pointee.
                match self.lower_place(module, builder, recv_node) {
                    Some(place)
                        if matches!(
                            self.place_ty(builder, &place),
                            MirTy::Adt { ref name, .. } if name == "Box"
                        ) =>
                    {
                        let place = self.unboxed_place(builder, place);
                        let ty = self.place_ty(builder, &place);
                        self.copy_place(builder, &place, ty, span)
                    }
                    _ => self.lower_expr(module, builder, recv_node, None),
                }
            }
            Some(zyl_sema::check::ParamKind::SelfRef)
            | Some(zyl_sema::check::ParamKind::SelfMutRef) => {
                let mutable = self_kind == Some(zyl_sema::check::ParamKind::SelfMutRef);
                match self.lower_place(module, builder, recv_node) {
                    Some(place) => {
                        recv_root = Some(place.root());
                        // `Box<Concrete>` receivers autoderef: borrow the pointee.
                        let place = self.unboxed_place(builder, place);
                        let inner = self.place_ty(builder, &place);
                        if matches!(inner, MirTy::Ref { .. }) {
                            // The receiver is already a reference (`self`
                            // inside a `&self` method): pass a reborrow
                            // through instead of borrowing again (`&&T`)
                            // or moving the `&mut` local.
                            let (mutable_inner, mutability) = match &inner {
                                MirTy::Ref {
                                    mutable: m,
                                    inner: inn,
                                } => ((**inn).clone(), *m),
                                _ => (inner.clone(), false),
                            };
                            let reborrow_ty = MirTy::Ref {
                                mutable: mutability,
                                inner: Box::new(mutable_inner),
                            };
                            builder.assign_new(
                                reborrow_ty,
                                Rvalue::Ref {
                                    place: Place::Deref(Box::new(place.clone())),
                                    mutable: mutability,
                                },
                                span,
                            )
                        } else {
                            let ty = MirTy::Ref {
                                mutable,
                                inner: Box::new(inner),
                            };
                            builder.assign_new(ty, Rvalue::Ref { place, mutable }, span)
                        }
                    }
                    // The receiver is not a place (`p.bump().get()`): the
                    // call result is a temporary. Materialize it and borrow
                    // that temporary; passing the value itself gave the
                    // callee a `%zyt_P` where its `&self` signature has a
                    // pointer, which failed LLVM verification.
                    None => {
                        let local = self.lower_expr(module, builder, recv_node, None);
                        match builder.local_ty(local) {
                            MirTy::Ref {
                                mutable: inner_mut,
                                inner,
                            } => {
                                let reborrow_ty = MirTy::Ref {
                                    mutable: inner_mut,
                                    inner: inner.clone(),
                                };
                                builder.assign_new(
                                    reborrow_ty,
                                    Rvalue::Ref {
                                        place: Place::Deref(Box::new(Place::Local(local))),
                                        mutable: inner_mut,
                                    },
                                    span,
                                )
                            }
                            other => {
                                let ty = MirTy::Ref {
                                    mutable,
                                    inner: Box::new(other),
                                };
                                builder.assign_new(
                                    ty,
                                    Rvalue::Ref {
                                        place: Place::Local(local),
                                        mutable,
                                    },
                                    span,
                                )
                            }
                        }
                    }
                }
            }
            _ => self.lower_expr(module, builder, recv_node, None),
        };
        let _ = node;
        let param_tys: Vec<MirTy> = sig
            .params
            .iter()
            .filter(|param| param.kind == zyl_sema::check::ParamKind::Normal)
            .map(|param| self.mir_ty_clone(param.ty))
            .collect();
        let mut arg_locals = vec![recv_local];
        arg_locals.extend(lower_arg_locals(self, module, builder, args, &param_tys));
        // Unannotated `Vec::new()` (also `Set`/`Deque`) leaves the
        // element type unresolved in MIR; the first push pins it.
        // Patch the receiver local (and its scope binding / reborrow
        // temp) so later reads get the concrete element type on
        // both engines instead of `Error`.
        if let Some(root) = recv_root
            && let Some(elem_local) = arg_locals.get(1).copied()
        {
            let elem = builder.local_ty(elem_local);
            if !matches!(elem, MirTy::Error | MirTy::Param(_)) {
                let root_ty = builder.local_ty(root);
                if let MirTy::Adt {
                    id,
                    name,
                    args: type_args,
                } = &root_ty
                    && matches!(name.as_str(), "Vec" | "Set" | "Deque")
                    && matches!(
                        type_args.first(),
                        Some(MirTy::Error) | Some(MirTy::Param(_))
                    )
                {
                    let mut new_args = type_args.clone();
                    new_args[0] = elem.clone();
                    let new_ty = MirTy::Adt {
                        id: *id,
                        name: name.clone(),
                        args: new_args,
                    };
                    builder.locals[root.0 as usize].ty = new_ty.clone();
                    if let MirTy::Ref { mutable, .. } = builder.local_ty(recv_local) {
                        builder.locals[recv_local.0 as usize].ty = MirTy::Ref {
                            mutable,
                            inner: Box::new(new_ty.clone()),
                        };
                    }
                    for scope in builder.scopes.iter_mut().rev() {
                        if let Some(binding) = scope.values_mut().find(|b| b.local == root) {
                            binding.ty = new_ty.clone();
                            break;
                        }
                    }
                }
            }
        }
        let mut ret_ty = self.mir_ty_clone(sig.ret);
        let is_default = trait_impl
            .map(|index| {
                !self.checker.trait_impls[index]
                    .methods
                    .contains_key(&field_name)
            })
            .unwrap_or(false);
        let method_slot = if is_default {
            let arg_tys: Vec<MirTy> = arg_locals
                .iter()
                .skip(1)
                .map(|local| builder.local_ty(*local))
                .collect();
            let recv_actual = builder.local_ty(recv_local).deref_ref().clone();
            self.instantiate_default_method(
                method_id,
                trait_impl.unwrap(),
                &recv_actual,
                &sig,
                &arg_tys,
            )
            .map(|(slot, instantiated)| {
                ret_ty = instantiated;
                slot
            })
        } else if self.checker.fn_is_generic(method_id) {
            let mut arg_tys: Vec<MirTy> = Vec::new();
            for local in arg_locals.iter().skip(1) {
                arg_tys.push(builder.local_ty(*local));
            }
            let recv_ty = builder.local_ty(recv_local);
            let templates: Vec<(zyl_sema::check::ParamKind, TyId)> = sig
                .params
                .iter()
                .map(|param| (param.kind, param.ty))
                .collect();
            self.instantiate_call(
                method_id,
                &templates,
                sig.ret,
                &arg_tys,
                Some(&recv_ty),
                true,
                None,
            )
            .map(|(slot, instantiated)| {
                ret_ty = instantiated;
                slot
            })
        } else {
            self.fn_map.get(&method_id).copied()
        };
        if method_slot.is_some() {
            self.emit_caller_requires(builder, method_id, &arg_locals, span);
        }
        if self.checker.is_async_fn(method_id) && self.checker.fns[method_id].trait_id.is_none() {
            return self.spawn_async_call(builder, method_id, ret_ty.clone(), arg_locals, span);
        }
        match method_slot {
            Some(index) => builder.assign_new(
                ret_ty.clone(),
                Rvalue::Call {
                    callee: Callee::Fn(index),
                    args: arg_locals,
                    ty: ret_ty,
                },
                span,
            ),
            None => builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span),
        }
    }

    /// Lower a method call on a `dyn` receiver to a vtable call. The slot
    /// is the method's position in `Checker::dyn_slots` for the trait.
    #[allow(clippy::too_many_arguments)]
    fn lower_dyn_call(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        recv_node: NodeId,
        field_name: &str,
        trait_id: TraitId,
        dyn_args: &[MirTy],
        args: &[NodeId],
        span: Span,
    ) -> LocalId {
        let Some(decl_id) = self.checker.trait_method_in_chain(trait_id, field_name) else {
            for arg in args {
                self.lower_expr(module, builder, *arg, None);
            }
            return builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span);
        };
        let slot = self
            .checker
            .dyn_slots(trait_id)
            .iter()
            .position(|candidate| *candidate == decl_id)
            .map(|position| position as u32);
        let Some(slot) = slot else {
            for arg in args {
                self.lower_expr(module, builder, *arg, None);
            }
            return builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span);
        };
        let sig = self.checker.fns[decl_id].sig.clone();
        // Trait-scope substitution seed: index 0 is `Self` (unknown here —
        // the concrete type lives behind the vtable), 1.. are trait args.
        let mut seed: Vec<MirTy> = vec![MirTy::Error];
        seed.extend(dyn_args.iter().cloned());
        let param_tys: Vec<MirTy> = sig
            .params
            .iter()
            .filter(|param| param.kind == zyl_sema::check::ParamKind::Normal)
            .map(|param| {
                let converted = self.mir_ty_template(param.ty).substitute(&seed);
                self.resolve_mir_projection(&converted)
            })
            .collect();
        let ret_ty = self.resolve_mir_projection(&self.mir_ty_template(sig.ret).substitute(&seed));
        let recv_local = self.lower_expr(module, builder, recv_node, None);
        builder.track_owned_temp(recv_local);
        let arg_locals = lower_arg_locals(self, module, builder, args, &param_tys);
        builder.assign_new(
            ret_ty.clone(),
            Rvalue::CallDyn {
                recv: recv_local,
                slot,
                args: arg_locals,
                ty: ret_ty,
            },
            span,
        )
    }

    /// Instantiate an ADT's type arguments from an expected type and from
    /// the actual value types of its fields/variants (constructor inference).
    fn adt_whole_with_args(
        &self,
        adt: AdtId,
        expected: Option<&MirTy>,
        pairs: &[(MirTy, MirTy)],
    ) -> MirTy {
        let mut bindings: HashMap<u32, MirTy> = HashMap::new();
        if let Some(MirTy::Adt { id, args, .. }) = expected
            && *id == adt
        {
            for (index, arg) in args.iter().enumerate() {
                if !arg.is_error() {
                    bindings.insert(index as u32, arg.clone());
                }
            }
        }
        for (formal, actual) in pairs {
            unify_mir(formal, actual, &mut bindings);
        }
        let count = self
            .checker
            .adts
            .get(adt.0 as usize)
            .map(|def| def.generic_params)
            .unwrap_or(0);
        let args = (0..count)
            .map(|index| {
                bindings
                    .get(&(index as u32))
                    .cloned()
                    .unwrap_or(MirTy::Error)
            })
            .collect();
        MirTy::Adt {
            id: adt,
            name: self.checker.adt_name(adt).to_string(),
            args,
        }
    }

    /// A field's type template (`$i` for a generic payload).
    fn field_template(&self, field: &zyl_sema::check::FieldDef) -> MirTy {
        match &field.payload {
            Some(SemaPayload::Generic(index)) => MirTy::Param(*index as u32),
            Some(SemaPayload::Concrete(ty)) => self.mir_ty_template(*ty),
            None => self.mir_ty_template(field.ty),
        }
    }

    fn lower_struct_literal(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        expected: Option<MirTy>,
    ) -> LocalId {
        let tree = self.tree(module);
        let source = self.source(module);
        let span = tree.span(node);
        let children = syntax::child_nodes(tree, node);
        let Some(path_node) = children.first().copied() else {
            return self.unit_local(builder, span);
        };
        let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, path_node)
            .into_iter()
            .map(|(text, span, _)| (text, span))
            .collect();
        self.checker.current_module = module;
        let resolved = self.checker.resolve_path(module, &segments, false);
        self.checker.current_module = self.graph.root;
        let (adt, variant_index) = match resolved {
            Some(Resolved::Adt(id)) => (id, None),
            Some(Resolved::Variant { adt, index }) => (adt, Some(index)),
            Some(Resolved::Alias(id)) => {
                let target = self.checker.alias_resolved(id);
                match self.mir_ty(target) {
                    MirTy::Adt { id, .. } => (id, None),
                    _ => {
                        return builder.assign_new(
                            MirTy::Error,
                            Rvalue::Const(Constant::Unit),
                            span,
                        );
                    }
                }
            }
            _ => return builder.assign_new(MirTy::Error, Rvalue::Const(Constant::Unit), span),
        };
        let field_defs = self
            .checker
            .adts
            .get(adt.0 as usize)
            .map(|def| match variant_index {
                Some(index) => def
                    .variants
                    .get(index)
                    .map(|variant| variant.fields.clone())
                    .unwrap_or_default(),
                None => def.fields.clone(),
            })
            .unwrap_or_default();
        let templates: Vec<MirTy> = field_defs.iter().map(|f| self.field_template(f)).collect();
        let mut pairs: Vec<(MirTy, MirTy)> = Vec::new();
        let mut locals: Vec<Option<LocalId>> = vec![None; field_defs.len()];
        let mut spread_place: Option<Place> = None;
        let mut after_spread = false;
        for element in syntax::sig_children(tree, node) {
            match element {
                Element::Token(t) if tree.token(t).kind == TokenKind::DotDot => {
                    after_spread = true;
                }
                Element::Node(child) => {
                    if child == path_node {
                        continue;
                    }
                    if after_spread {
                        let local = self.lower_expr(module, builder, child, None);
                        let actual = builder.local_ty(local);
                        let count = self
                            .checker
                            .adts
                            .get(adt.0 as usize)
                            .map(|def| def.generic_params)
                            .unwrap_or(0);
                        let template = MirTy::Adt {
                            id: adt,
                            name: self.checker.adt_name(adt).to_string(),
                            args: (0..count).map(|i| MirTy::Param(i as u32)).collect(),
                        };
                        pairs.push((template, actual));
                        spread_place = self
                            .lower_place(module, builder, child)
                            .or(Some(Place::Local(local)));
                        after_spread = false;
                        continue;
                    }
                    if tree.kind(child) == NodeKind::FieldInit {
                        let Some((name, _)) = first_ident_token(tree, source, child) else {
                            continue;
                        };
                        let Some(index) = field_defs.iter().position(|field| field.name == name)
                        else {
                            continue;
                        };
                        let template = templates.get(index).cloned().unwrap_or(MirTy::Error);
                        let expected_field = if template.has_param() {
                            None
                        } else {
                            Some(template.clone())
                        };
                        let value_nodes = syntax::child_nodes(tree, child);
                        let value = match value_nodes.first() {
                            Some(value_node) => {
                                self.lower_expr(module, builder, *value_node, expected_field)
                            }
                            None => match builder.lookup(&name) {
                                Some(binding) => binding.local,
                                None => self.unit_local(builder, span),
                            },
                        };
                        pairs.push((template, builder.local_ty(value)));
                        if index < locals.len() {
                            locals[index] = Some(value);
                        }
                    } else {
                        self.lower_expr(module, builder, child, None);
                    }
                }
                _ => {}
            }
        }
        let whole = self.adt_whole_with_args(adt, expected.as_ref(), &pairs);
        let whole_args = whole_args(&whole, adt);
        if let Some(spread) = spread_place
            && variant_index.is_none()
        {
            for (index, slot) in locals.iter_mut().enumerate() {
                if slot.is_none() {
                    let template = templates.get(index).cloned().unwrap_or(MirTy::Error);
                    let ty = template.substitute(&whole_args);
                    *slot = Some(self.copy_place(
                        builder,
                        &Place::Field(Box::new(spread.clone()), index),
                        ty,
                        span,
                    ));
                }
            }
        }
        let fields: Vec<LocalId> = locals
            .into_iter()
            .map(|slot| slot.unwrap_or_else(|| self.unit_local(builder, span)))
            .collect();
        if let Some(variant) = variant_index {
            builder.assign_new(
                whole.clone(),
                Rvalue::Variant {
                    adt,
                    variant,
                    ty: whole,
                    fields,
                },
                span,
            )
        } else {
            builder.assign_new(
                whole.clone(),
                Rvalue::Struct {
                    adt,
                    ty: whole,
                    fields,
                },
                span,
            )
        }
    }
}

fn lower_arg_locals(
    lowerer: &mut Lowerer,
    module: ModuleId,
    builder: &mut Builder,
    args: &[NodeId],
    param_tys: &[MirTy],
) -> Vec<LocalId> {
    args.iter()
        .enumerate()
        .map(|(index, arg)| {
            let expected = param_tys.get(index).cloned();
            // Reference-to-reference arguments reborrow instead of
            // copying (a `Use` of `&mut` would read as a move), and a
            // `string` argument to `&str` takes the fat view.
            let tree = lowerer.tree(module);
            if tree.kind(*arg) == NodeKind::PathExpr
                && let Some(expected_ty) = &expected
            {
                let source = lowerer.source(module);
                let segments = syntax::path_segments(tree, source, *arg);
                if segments.len() == 1
                    && let Some(binding) = builder.lookup(&segments[0].0)
                {
                    let span = tree.span(*arg);
                    if binding.ty == *expected_ty
                        && matches!(binding.ty, MirTy::Ref { .. })
                    {
                        let mutable = matches!(binding.ty, MirTy::Ref { mutable: true, .. });
                        return builder.assign_new(
                            binding.ty.clone(),
                            Rvalue::Ref {
                                place: Place::Deref(Box::new(Place::Local(binding.local))),
                                mutable,
                            },
                            span,
                        );
                    }
                    if binding.ty == MirTy::String
                        && matches!(expected_ty, MirTy::Ref { inner, .. } if matches!(&**inner, MirTy::Str))
                    {
                        return builder.assign_new(
                            expected_ty.clone(),
                            Rvalue::StrAsStr {
                                string: Place::Local(binding.local),
                            },
                            span,
                        );
                    }
                }
            }
            let span = tree.span(*arg);
            let local = lowerer.lower_expr(module, builder, *arg, expected.clone());
            if let Some(expected_ty) = &expected
                && builder.local_ty(local) == MirTy::String
                && matches!(expected_ty, MirTy::Ref { inner, .. } if matches!(&**inner, MirTy::Str))
            {
                return builder.assign_new(
                    expected_ty.clone(),
                    Rvalue::StrAsStr {
                        string: Place::Local(local),
                    },
                    span,
                );
            }
            local
        })
        .collect()
}

fn variant_index_of(def: &zyl_sema::check::AdtDef, name: &str) -> Option<usize> {
    def.variants.iter().position(|variant| variant.name == name)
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

fn binop_of(kind: TokenKind) -> Option<BinOp> {
    Some(match kind {
        TokenKind::Plus => BinOp::Add,
        TokenKind::Minus => BinOp::Sub,
        TokenKind::Star => BinOp::Mul,
        TokenKind::Slash => BinOp::Div,
        TokenKind::Percent => BinOp::Rem,
        TokenKind::Shl => BinOp::Shl,
        TokenKind::Shr => BinOp::Shr,
        TokenKind::Amp => BinOp::BitAnd,
        TokenKind::Pipe => BinOp::BitOr,
        TokenKind::Caret => BinOp::BitXor,
        TokenKind::EqEq => BinOp::Eq,
        TokenKind::BangEq => BinOp::Ne,
        TokenKind::Lt => BinOp::Lt,
        TokenKind::LtEq => BinOp::Le,
        TokenKind::Gt => BinOp::Gt,
        TokenKind::GtEq => BinOp::Ge,
        _ => return None,
    })
}

fn compound_base(kind: TokenKind) -> Option<BinOp> {
    Some(match kind {
        TokenKind::PlusEq => BinOp::Add,
        TokenKind::MinusEq => BinOp::Sub,
        TokenKind::StarEq => BinOp::Mul,
        TokenKind::SlashEq => BinOp::Div,
        TokenKind::PercentEq => BinOp::Rem,
        TokenKind::AmpEq => BinOp::BitAnd,
        TokenKind::PipeEq => BinOp::BitOr,
        TokenKind::CaretEq => BinOp::BitXor,
        TokenKind::ShlEq => BinOp::Shl,
        TokenKind::ShrEq => BinOp::Shr,
        _ => return None,
    })
}

impl<'g> Lowerer<'g> {
    fn condition_parts(
        &self,
        module: ModuleId,
        node: NodeId,
    ) -> (Option<NodeId>, NodeId, Option<MirTy>) {
        let tree = self.tree(module);
        let children = syntax::child_nodes(tree, node);
        let has_let = syntax::has_direct_kw(tree, node, Keyword::Let);
        if has_let {
            (
                children.first().copied(),
                children.get(1).copied().unwrap_or(NodeId(0)),
                None,
            )
        } else {
            (None, children.first().copied().unwrap_or(NodeId(0)), None)
        }
    }

    fn lower_if(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        expected: Option<MirTy>,
    ) -> LocalId {
        let tree = self.tree(module);
        let span = tree.span(node);
        let (pattern, cond_node, _) = self.condition_parts(module, node);
        let cond_ty = pattern.map(|_| MirTy::Error);
        let _ = cond_ty;
        let cond = self.lower_expr(module, builder, cond_node, Some(MirTy::Bool));
        let blocks: Vec<NodeId> = syntax::child_nodes(tree, node)
            .into_iter()
            .filter(|child| tree.kind(*child) == NodeKind::Block)
            .collect();
        let nested_if = syntax::child_nodes(tree, node)
            .into_iter()
            .find(|child| tree.kind(*child) == NodeKind::If);
        let then_block = builder.new_block();
        let else_block = builder.new_block();
        let merge = builder.new_block();
        builder.terminate(Terminator::Switch {
            value: cond,
            cases: vec![(1, then_block)],
            default: else_block,
        });
        let result = builder.temp(expected.clone().unwrap_or(MirTy::Error), span);
        // Then branch.
        builder.set_current(then_block);
        if pattern.is_some() {
            builder.push_scope();
        }
        if let Some(block) = blocks.first().copied() {
            if let Some(pattern) = pattern {
                self.bind_pattern(
                    module,
                    builder,
                    pattern,
                    Place::Local(cond),
                    builder.local_ty(cond),
                    false,
                    false,
                );
            }
            let value = self.lower_block(module, builder, block, expected.clone());
            if !value_is_placeholder(value) {
                builder.set_local_ty(result, builder.local_ty(value));
            }
            if !builder.terminated() {
                builder.emit(Place::Local(result), Rvalue::Use(value), span);
                builder.goto(merge);
            }
        }
        if pattern.is_some() {
            builder.pop_scope();
        }
        // Else branch.
        builder.set_current(else_block);
        let mut has_else = false;
        if let Some(block) = blocks.get(1).copied() {
            has_else = true;
            let value = self.lower_block(module, builder, block, expected.clone());
            builder.set_local_ty(result, builder.local_ty(value));
            if !builder.terminated() {
                builder.emit(Place::Local(result), Rvalue::Use(value), span);
                builder.goto(merge);
            }
        } else if let Some(if_node) = nested_if {
            has_else = true;
            let value = self.lower_expr(module, builder, if_node, expected.clone());
            builder.set_local_ty(result, builder.local_ty(value));
            if !builder.terminated() {
                builder.emit(Place::Local(result), Rvalue::Use(value), span);
                builder.goto(merge);
            }
        }
        if !has_else && !builder.terminated() {
            // No else: the result is `()` on this path (initialize it so
            // downstream reads are defined).
            let unit = self.unit_local(builder, span);
            builder.emit(Place::Local(result), Rvalue::Use(unit), span);
            builder.goto(merge);
        }
        builder.set_current(merge);
        if expected.is_none() && builder.local_ty(result).is_error() {
            builder.set_local_ty(result, MirTy::Unit);
            let unit = self.unit_local(builder, span);
            builder.emit(Place::Local(result), Rvalue::Use(unit), span);
        }
        result
    }

    fn lower_match(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        expected: Option<MirTy>,
    ) -> LocalId {
        let tree = self.tree(module);
        let span = tree.span(node);
        let scrutinee = syntax::child_nodes(tree, node).first().copied();
        let Some(scrutinee) = scrutinee else {
            return self.unit_local(builder, span);
        };
        builder.push_scope();
        let scrut = self.lower_expr(module, builder, scrutinee, None);
        // The scrutinee temp owns the matched value; arm bindings move
        // payloads out of it and the rest drops at match exit.
        builder.track_owned_temp(scrut);
        let scrut_ty = builder.local_ty(scrut);
        // Ergonomics: matching `&Enum` tests through a deref copy but
        // binds payload references into the original scrutinee place.
        let (test_place, test_ty, bind_place, bind_ty, by_ref, bind_mutable) = match &scrut_ty {
            MirTy::Ref { mutable, inner } if matches!(&**inner, MirTy::Adt { .. }) => {
                let inner = (**inner).clone();
                let deref_copy =
                    builder.assign_new(inner.clone(), Rvalue::Deref(Place::Local(scrut)), span);
                (
                    Place::Local(deref_copy),
                    inner.clone(),
                    Place::Deref(Box::new(Place::Local(scrut))),
                    inner,
                    true,
                    *mutable,
                )
            }
            _ => (
                Place::Local(scrut),
                scrut_ty.clone(),
                Place::Local(scrut),
                scrut_ty.clone(),
                false,
                false,
            ),
        };
        let result = builder.temp(expected.clone().unwrap_or(MirTy::Error), span);
        let merge = builder.new_block();
        let mut next_block = builder.new_block();
        builder.goto(next_block);
        let arms = syntax::child_nodes_of_kind(tree, node, NodeKind::MatchArm);
        for arm in arms {
            let arm_children = syntax::child_nodes(tree, arm);
            let Some(pattern) = arm_children.first().copied() else {
                continue;
            };
            let has_guard = syntax::has_direct_kw(tree, arm, Keyword::If);
            let guard = if has_guard {
                arm_children.get(1).copied()
            } else {
                None
            };
            let body = arm_children.last().copied();
            let body_block = builder.new_block();
            let after_block = builder.new_block();
            builder.set_current(next_block);
            self.lower_pattern_test(
                module,
                builder,
                pattern,
                test_place.clone(),
                test_ty.clone(),
                body_block,
                after_block,
            );
            builder.set_current(body_block);
            builder.push_scope();
            self.bind_pattern(
                module,
                builder,
                pattern,
                bind_place.clone(),
                bind_ty.clone(),
                bind_mutable,
                by_ref,
            );
            let mut proceed = true;
            if has_guard {
                if let Some(guard_node) = guard {
                    let guard_local =
                        self.lower_expr(module, builder, guard_node, Some(MirTy::Bool));
                    let guard_ok = builder.new_block();
                    // A false guard abandons this arm without dropping
                    // pattern bindings: later arms may extract the same
                    // payload from the scrutinee, so dropping here would
                    // double-drop it (leak conservatively instead).
                    builder.terminate(Terminator::Switch {
                        value: guard_local,
                        cases: vec![(1, guard_ok)],
                        default: after_block,
                    });
                    builder.set_current(guard_ok);
                } else {
                    proceed = false;
                }
            }
            if proceed && let Some(body_node) = body {
                let value = self.lower_expr(module, builder, body_node, expected.clone());
                builder.set_local_ty(result, builder.local_ty(value));
                if !builder.terminated() {
                    builder.emit(Place::Local(result), Rvalue::Use(value), span);
                    // Drop arm-scoped bindings and payload temps on the
                    // normal arm exit path (moved results are skipped by
                    // move tracking).
                    builder.emit_scope_drops();
                    builder.goto(merge);
                }
            }
            builder.pop_scope();
            builder.set_current(after_block);
            next_block = after_block;
        }
        builder.set_current(next_block);
        builder.terminate(Terminator::Unreachable);
        builder.set_current(merge);
        builder.emit_scope_drops();
        builder.pop_scope();
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_pattern_test(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        pattern: NodeId,
        place: Place,
        ty: MirTy,
        success: BlockId,
        failure: BlockId,
    ) {
        let tree = self.tree(module);
        let source = self.source(module);
        let span = tree.span(pattern);
        match tree.kind(pattern) {
            NodeKind::WildcardPattern | NodeKind::BindingPattern => {
                // `name @ sub` tests the subpattern.
                if tree.kind(pattern) == NodeKind::BindingPattern
                    && let Some(sub) = syntax::child_nodes(tree, pattern).first().copied()
                {
                    self.lower_pattern_test(module, builder, sub, place, ty, success, failure);
                } else {
                    builder.goto(success);
                }
            }
            NodeKind::OrPattern => {
                let alternatives = syntax::child_nodes(tree, pattern);
                let mut current_failure = failure;
                for (index, alternative) in alternatives.iter().enumerate() {
                    let is_last = index + 1 == alternatives.len();
                    let next_failure = if is_last {
                        failure
                    } else {
                        let block = builder.new_block();
                        current_failure = block;
                        block
                    };
                    self.lower_pattern_test(
                        module,
                        builder,
                        *alternative,
                        place.clone(),
                        ty.clone(),
                        success,
                        next_failure,
                    );
                    builder.set_current(next_failure);
                    let _ = current_failure;
                }
            }
            NodeKind::LiteralPattern => {
                let constant = literal_pattern_constant(self, module, pattern);
                let Some((constant, const_ty)) = constant else {
                    builder.goto(success);
                    return;
                };
                let value = self.copy_place(builder, &place, ty.clone(), span);
                // Integer patterns take the scrutinee's type (a `u8`
                // scrutinee compared against an i64 constant is
                // invalid IR); mask to its width.
                let (constant, const_ty) = match (&constant, &ty) {
                    (Constant::Int { value, .. }, t) if t.is_integral() => (
                        Constant::Int {
                            value: mask_int(*value, t),
                            ty: t.clone(),
                        },
                        t.clone(),
                    ),
                    _ => (constant, const_ty),
                };
                let expected_literal = self.const_local(
                    builder,
                    match &constant {
                        Constant::Int { value, .. } => Constant::Int {
                            value: *value,
                            ty: const_ty.clone(),
                        },
                        other => other.clone(),
                    },
                    const_ty,
                    span,
                );
                let cmp = builder.assign_new(
                    MirTy::Bool,
                    Rvalue::Binary {
                        op: BinOp::Eq,
                        lhs: value,
                        rhs: expected_literal,
                        checked: false,
                        ty: ty.clone(),
                    },
                    span,
                );
                builder.terminate(Terminator::Switch {
                    value: cmp,
                    cases: vec![(1, success)],
                    default: failure,
                });
            }
            NodeKind::RangePattern => {
                self.lower_range_test(module, builder, pattern, place, ty, success, failure);
            }
            NodeKind::TuplePattern => {
                let children = syntax::child_nodes(tree, pattern);
                let elem_tys: Vec<MirTy> = match ty.deref_ref().clone() {
                    MirTy::Tuple(elems) => elems,
                    MirTy::Array(elem, _) | MirTy::Slice(elem) => {
                        vec![(*elem).clone(); children.len()]
                    }
                    _ => vec![MirTy::Error; children.len()],
                };
                let mut current_success = success;
                for (index, child) in children.iter().enumerate().rev() {
                    let child_ty = elem_tys.get(index).cloned().unwrap_or(MirTy::Error);
                    let next = if index == 0 {
                        success
                    } else {
                        let block = builder.new_block();
                        current_success = block;
                        block
                    };
                    self.lower_pattern_test(
                        module,
                        builder,
                        *child,
                        Place::Field(Box::new(place.clone()), index),
                        child_ty,
                        next,
                        failure,
                    );
                    let _ = current_success;
                    builder.set_current(next);
                }
                if children.is_empty() {
                    builder.goto(success);
                }
            }
            NodeKind::Pattern | NodeKind::PathExpr => {
                if syntax::has_direct_token(tree, pattern, TokenKind::Amp) {
                    let inner = self.child_pattern_node(tree, pattern).unwrap_or(pattern);
                    self.lower_pattern_test(
                        module,
                        builder,
                        inner,
                        Place::Deref(Box::new(place)),
                        ty.deref_ref().clone(),
                        success,
                        failure,
                    );
                    return;
                }
                self.lower_path_pattern_test(module, builder, pattern, place, ty, success, failure);
            }
            _ => builder.goto(success),
        }
        let _ = source;
    }

    fn child_pattern_node(&self, tree: &zyl_parser::Tree, pattern: NodeId) -> Option<NodeId> {
        syntax::child_nodes(tree, pattern).last().copied()
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_range_test(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        pattern: NodeId,
        place: Place,
        ty: MirTy,
        success: BlockId,
        failure: BlockId,
    ) {
        let tree = self.tree(module);
        let span = tree.span(pattern);
        let inclusive = syntax::has_direct_token(tree, pattern, TokenKind::DotDotEq);
        let children = syntax::child_nodes(tree, pattern);
        let value = self.copy_place(builder, &place, ty.clone(), span);
        // Chain: start-test block -> end-test block -> success.
        let mut chain: Vec<(BinOp, LocalId)> = Vec::new();
        if let Some(start_node) = children.first().copied()
            && let Some((constant, const_ty)) = literal_pattern_constant(self, module, start_node)
        {
            let (constant, const_ty) = match (&constant, &ty) {
                (Constant::Int { value, .. }, t) if t.is_integral() => (
                    Constant::Int {
                        value: mask_int(*value, t),
                        ty: t.clone(),
                    },
                    t.clone(),
                ),
                _ => (constant, const_ty),
            };
            chain.push((
                BinOp::Ge,
                self.pattern_const(builder, constant, const_ty, span),
            ));
        }
        if children.len() > 1
            && let Some(end_node) = children.last().copied()
            && let Some((constant, const_ty)) = literal_pattern_constant(self, module, end_node)
        {
            let (constant, const_ty) = match (&constant, &ty) {
                (Constant::Int { value, .. }, t) if t.is_integral() => (
                    Constant::Int {
                        value: mask_int(*value, t),
                        ty: t.clone(),
                    },
                    t.clone(),
                ),
                _ => (constant, const_ty),
            };
            chain.push((
                if inclusive { BinOp::Le } else { BinOp::Lt },
                self.pattern_const(builder, constant, const_ty, span),
            ));
        }
        if chain.is_empty() {
            builder.goto(success);
            return;
        }
        let mut current = success;
        for (op, bound) in chain.into_iter().rev() {
            let cmp = builder.assign_new(
                MirTy::Bool,
                Rvalue::Binary {
                    op,
                    lhs: value,
                    rhs: bound,
                    checked: false,
                    ty: ty.clone(),
                },
                span,
            );
            let next = current;
            builder.terminate(Terminator::Switch {
                value: cmp,
                cases: vec![(1, next)],
                default: failure,
            });
            let entry = builder.new_block();
            current = entry;
            builder.set_current(entry);
        }
    }

    fn pattern_const(
        &self,
        builder: &mut Builder,
        constant: Constant,
        ty: MirTy,
        span: Span,
    ) -> LocalId {
        match constant {
            Constant::Int { value, .. } => self.int_const(builder, value, ty, span),
            other => self.const_local(builder, other, ty, span),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn lower_path_pattern_test(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        pattern: NodeId,
        place: Place,
        ty: MirTy,
        success: BlockId,
        failure: BlockId,
    ) {
        let tree = self.tree(module);
        let source = self.source(module);
        let span = tree.span(pattern);
        let path_node = if tree.kind(pattern) == NodeKind::Pattern {
            syntax::first_child_of_kind(tree, pattern, NodeKind::PathExpr).unwrap_or(pattern)
        } else {
            pattern
        };
        let segments: Vec<(String, Span)> = syntax::path_segments(tree, source, path_node)
            .into_iter()
            .map(|(text, span, _)| (text, span))
            .collect();
        if segments.is_empty() {
            builder.goto(success);
            return;
        }
        self.checker.current_module = module;
        let resolved = self.checker.resolve_path(module, &segments, false);
        self.checker.current_module = self.graph.root;
        let payload_nodes: Vec<NodeId> = if tree.kind(pattern) == NodeKind::Pattern {
            syntax::child_nodes(tree, pattern)
                .into_iter()
                .filter(|child| *child != path_node)
                .collect()
        } else {
            Vec::new()
        };
        match resolved {
            Some(Resolved::Variant { adt, index }) => {
                let root = place.root();
                let _ = place;
                let tag = builder.assign_new(MirTy::U8, Rvalue::EnumTag(root), span);
                if payload_nodes.is_empty() {
                    builder.terminate(Terminator::Switch {
                        value: tag,
                        cases: vec![(index as i128, success)],
                        default: failure,
                    });
                    return;
                }
                let payload_block = builder.new_block();
                builder.terminate(Terminator::Switch {
                    value: tag,
                    cases: vec![(index as i128, payload_block)],
                    default: failure,
                });
                builder.set_current(payload_block);
                let args = whole_args(&ty, adt);
                let field_tys = self.variant_field_tys(adt, &args, index);
                let named = payload_nodes
                    .iter()
                    .any(|node| tree.kind(*node) == NodeKind::FieldInit);
                if named {
                    let fields = self
                        .checker
                        .adts
                        .get(adt.0 as usize)
                        .map(|def| def.variants[index].fields.clone())
                        .unwrap_or_default();
                    self.test_named_fields(
                        module,
                        builder,
                        &payload_nodes,
                        &fields,
                        &field_tys,
                        root,
                        true,
                        index,
                        success,
                        failure,
                    );
                } else {
                    let mut current_success = success;
                    for (payload_index, payload_node) in payload_nodes.iter().enumerate().rev() {
                        let next = if payload_index == 0 {
                            success
                        } else {
                            let block = builder.new_block();
                            current_success = block;
                            block
                        };
                        // A binding/wildcard payload is only bound in the
                        // arm body; testing it here would extract a dead
                        // non-Copy temp that cleanup registration would
                        // later drop a second time on panic.
                        if pattern_always_matches(tree, *payload_node) {
                            builder.goto(next);
                            builder.set_current(next);
                            continue;
                        }
                        let payload_ty = field_tys
                            .get(payload_index)
                            .cloned()
                            .unwrap_or(MirTy::Error);
                        let payload_local = builder.assign_new(
                            payload_ty.clone(),
                            Rvalue::EnumPayload {
                                value: root,
                                variant: index,
                                index: payload_index,
                            },
                            span,
                        );
                        self.lower_pattern_test(
                            module,
                            builder,
                            *payload_node,
                            Place::Local(payload_local),
                            payload_ty,
                            next,
                            failure,
                        );
                        let _ = current_success;
                        builder.set_current(next);
                    }
                }
            }
            Some(Resolved::Adt(adt)) => {
                let args = whole_args(&ty, adt);
                let (_, _, field_tys) = self
                    .adt_fields_of(&MirTy::Adt {
                        id: adt,
                        name: String::new(),
                        args: args.clone(),
                    })
                    .unwrap_or((adt, args, Vec::new()));
                let fields = self
                    .checker
                    .adts
                    .get(adt.0 as usize)
                    .map(|def| def.fields.clone())
                    .unwrap_or_default();
                self.test_named_fields(
                    module,
                    builder,
                    &payload_nodes,
                    &fields,
                    &field_tys,
                    place.root(),
                    false,
                    0,
                    success,
                    failure,
                );
            }
            Some(Resolved::Const(id)) => {
                let const_ty = self
                    .checker
                    .consts
                    .get(id)
                    .and_then(|def| def.ty)
                    .map(|ty| self.mir_ty_clone(ty))
                    .unwrap_or(MirTy::Error);
                let const_local = self.lower_const_init(
                    module,
                    builder,
                    &segments
                        .last()
                        .map(|(name, _)| name.clone())
                        .unwrap_or_default(),
                    span,
                );
                let Some(const_local) = const_local else {
                    builder.goto(failure);
                    return;
                };
                let value = self.copy_place(builder, &place, ty, span);
                let cmp = builder.assign_new(
                    MirTy::Bool,
                    Rvalue::Binary {
                        op: BinOp::Eq,
                        lhs: value,
                        rhs: const_local,
                        checked: false,
                        ty: const_ty,
                    },
                    span,
                );
                builder.terminate(Terminator::Switch {
                    value: cmp,
                    cases: vec![(1, success)],
                    default: failure,
                });
            }
            _ => builder.goto(success),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn test_named_fields(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        payload_nodes: &[NodeId],
        fields: &[zyl_sema::check::FieldDef],
        field_tys: &[MirTy],
        root: LocalId,
        is_variant: bool,
        variant: usize,
        success: BlockId,
        failure: BlockId,
    ) {
        let tree = self.tree(module);
        let source = self.source(module);
        let mut pending: Vec<(NodeId, Place, MirTy)> = Vec::new();
        for field_node in payload_nodes {
            if tree.kind(*field_node) != NodeKind::FieldInit {
                continue;
            }
            let Some((name, _)) = first_ident_token(tree, source, *field_node) else {
                continue;
            };
            let Some(field_index) = fields.iter().position(|field| field.name == name) else {
                continue;
            };
            let field_ty = field_tys.get(field_index).cloned().unwrap_or(MirTy::Error);
            let Some(sub) = syntax::child_nodes(tree, *field_node).first().copied() else {
                continue;
            };
            if pattern_always_matches(tree, sub) {
                continue;
            }
            let place = if is_variant {
                let payload = builder.assign_new(
                    field_ty.clone(),
                    Rvalue::EnumPayload {
                        value: root,
                        variant,
                        index: field_index,
                    },
                    tree.span(*field_node),
                );
                Place::Local(payload)
            } else {
                Place::Field(Box::new(Place::Local(root)), field_index)
            };
            pending.push((sub, place, field_ty));
        }
        if pending.is_empty() {
            builder.goto(success);
            return;
        }
        for (index, (sub, place, field_ty)) in pending.into_iter().enumerate().rev() {
            let next = if index == 0 {
                success
            } else {
                builder.new_block()
            };
            self.lower_pattern_test(module, builder, sub, place, field_ty, next, failure);
            builder.set_current(next);
        }
    }

    fn lower_loop(
        &mut self,
        module: ModuleId,
        builder: &mut Builder,
        node: NodeId,
        expected: Option<MirTy>,
    ) -> LocalId {
        let tree = self.tree(module);
        let source = self.source(module);
        let span = tree.span(node);
        let label = label_token(tree, source, node);
        let result = builder.temp(expected.unwrap_or(MirTy::Error), span);
        // The break path reads `result` without assigning it; a unit
        // loop's result is `()` on every path, so initialize it here.
        if builder.local_ty(result) == MirTy::Unit {
            builder.emit(Place::Local(result), Rvalue::Const(Constant::Unit), span);
        }
        let header = builder.new_block();
        let body = builder.new_block();
        let merge = builder.new_block();
        builder.goto(header);
        builder.set_current(header);
        builder.goto(body);
        builder.set_current(body);
        builder.loops.push(LoopFrame {
            label,
            header,
            break_block: merge,
            result: Some(result),
            arena_depth: self.arenas.len(),
        });
        if let Some(block) = block_child(tree, node) {
            self.lower_block(module, builder, block, None);
        }
        builder.loops.pop();
        // Only loop back while still in the body (break/return terminated).
        if !builder.terminated() {
            builder.goto(header);
        }
        builder.set_current(merge);
        result
    }

    fn lower_while(&mut self, module: ModuleId, builder: &mut Builder, node: NodeId) -> LocalId {
        let tree = self.tree(module);
        let source = self.source(module);
        let span = tree.span(node);
        let label = label_token(tree, source, node);
        let (pattern, cond_node, _) = self.condition_parts(module, node);
        let header = builder.new_block();
        let body = builder.new_block();
        let exit = builder.new_block();
        builder.goto(header);
        builder.set_current(header);
        let cond = self.lower_expr(module, builder, cond_node, Some(MirTy::Bool));
        // With a let-pattern, the test gates entry to the body.
        let body_entry = if pattern.is_some() {
            let tested = builder.new_block();
            builder.terminate(Terminator::Switch {
                value: cond,
                cases: vec![(1, tested)],
                default: exit,
            });
            builder.set_current(tested);
            tested
        } else {
            builder.terminate(Terminator::Switch {
                value: cond,
                cases: vec![(1, body)],
                default: exit,
            });
            body
        };
        builder.set_current(body_entry);
        if let Some(pattern) = pattern {
            builder.push_scope();
            self.bind_pattern(
                module,
                builder,
                pattern,
                Place::Local(cond),
                builder.local_ty(cond),
                false,
                false,
            );
        }
        builder.loops.push(LoopFrame {
            label,
            header,
            break_block: exit,
            result: None,
            arena_depth: self.arenas.len(),
        });
        if let Some(block) = block_child(tree, node) {
            self.lower_block(module, builder, block, None);
        }
        builder.loops.pop();
        if pattern.is_some() {
            builder.pop_scope();
        }
        if !builder.terminated() {
            builder.goto(header);
        }
        builder.set_current(exit);
        self.unit_local(builder, span)
    }

    fn lower_for(&mut self, module: ModuleId, builder: &mut Builder, node: NodeId) -> LocalId {
        let tree = self.tree(module);
        let source = self.source(module);
        let span = tree.span(node);
        let label = label_token(tree, source, node);
        let children = syntax::child_nodes(tree, node);
        let (Some(pattern), Some(iter_node)) =
            (children.first().copied(), children.get(1).copied())
        else {
            return self.unit_local(builder, span);
        };
        // Range iteration and indexed iteration share an index loop.
        let iter_is_place = self.lower_place(module, builder, iter_node);
        let (base_place, len_local, mut index_local, elem_ty, is_range) = match iter_is_place {
            Some(place)
                if matches!(
                    self.place_ty(builder, &place).deref_ref(),
                    MirTy::Array(..) | MirTy::Slice(..)
                ) =>
            {
                let base_ty = self.place_ty(builder, &place).deref_ref().clone();
                let elem = match &base_ty {
                    MirTy::Array(elem, _) | MirTy::Slice(elem) => (**elem).clone(),
                    _ => MirTy::Error,
                };
                let len = builder.assign_new(MirTy::Int, Rvalue::Len(place.clone()), span);
                let index = self.int_const(builder, 0, MirTy::Int, span);
                (place, len, index, elem, false)
            }
            _ => {
                let iter_local = self.lower_expr(module, builder, iter_node, None);
                let iter_ty = builder.local_ty(iter_local);
                match iter_ty.deref_ref().clone() {
                    MirTy::Adt { name, args, .. } => {
                        let start = builder.assign_new(
                            args.first().cloned().unwrap_or(MirTy::Int),
                            Rvalue::Field {
                                place: Place::Local(iter_local),
                                index: 0,
                            },
                            span,
                        );
                        let end = builder.assign_new(
                            args.first().cloned().unwrap_or(MirTy::Int),
                            Rvalue::Field {
                                place: Place::Local(iter_local),
                                index: 1,
                            },
                            span,
                        );
                        let elem = args.first().cloned().unwrap_or(MirTy::Int);
                        (Place::Local(iter_local), end, start, elem, name == "Range")
                    }
                    MirTy::Slice(elem) | MirTy::Array(elem, _) => {
                        let place = Place::Local(iter_local);
                        let len = builder.assign_new(MirTy::Int, Rvalue::Len(place.clone()), span);
                        let index = self.int_const(builder, 0, MirTy::Int, span);
                        (place, len, index, (*elem).clone(), false)
                    }
                    _ => {
                        let place = Place::Local(iter_local);
                        let len = builder.assign_new(MirTy::Int, Rvalue::Len(place.clone()), span);
                        let index = self.int_const(builder, 0, MirTy::Int, span);
                        (place, len, index, MirTy::Error, false)
                    }
                }
            }
        };
        let header = builder.new_block();
        let body = builder.new_block();
        let exit = builder.new_block();
        builder.goto(header);
        builder.set_current(header);
        let cmp = builder.assign_new(
            MirTy::Bool,
            Rvalue::Binary {
                op: BinOp::Lt,
                lhs: index_local,
                rhs: len_local,
                checked: false,
                ty: MirTy::Int,
            },
            span,
        );
        builder.terminate(Terminator::Switch {
            value: cmp,
            cases: vec![(1, body)],
            default: exit,
        });
        builder.set_current(body);
        builder.push_scope();
        // Range iteration binds the index itself; indexed iteration
        // binds base[index]. (Indexing the Range was the bug: the
        // loop variable held the whole range value.)
        let elem_place = if is_range {
            Place::Local(index_local)
        } else {
            Place::Index(Box::new(base_place.clone()), index_local)
        };
        self.bind_pattern(module, builder, pattern, elem_place, elem_ty, false, false);
        builder.loops.push(LoopFrame {
            label,
            header,
            break_block: exit,
            result: None,
            arena_depth: self.arenas.len(),
        });
        if let Some(block) = block_child(tree, node) {
            self.lower_block(module, builder, block, None);
        }
        builder.loops.pop();
        builder.pop_scope();
        if !builder.terminated() {
            let one = self.int_const(builder, 1, MirTy::Int, span);
            let next = builder.assign_new(
                MirTy::Int,
                Rvalue::Binary {
                    op: BinOp::Add,
                    lhs: index_local,
                    rhs: one,
                    checked: false,
                    ty: MirTy::Int,
                },
                span,
            );
            builder.emit(Place::Local(index_local), Rvalue::Use(next), span);
            index_local = next;
            let _ = index_local;
            builder.goto(header);
        }
        builder.set_current(exit);
        self.unit_local(builder, span)
    }

    fn lower_break(&mut self, module: ModuleId, builder: &mut Builder, node: NodeId) -> LocalId {
        let tree = self.tree(module);
        let source = self.source(module);
        let span = tree.span(node);
        let label = label_token(tree, source, node);
        let value_node = syntax::child_nodes(tree, node).first().copied();
        let frame = find_loop(builder, label.as_deref())
            .map(|frame| (frame.break_block, frame.result, frame.arena_depth));
        let Some((break_block, result, arena_depth)) = frame else {
            return self.unit_local(builder, span);
        };
        if let Some(value_node) = value_node {
            let expected_ty = result.map(|local| builder.local_ty(local));
            let value = self.lower_expr(module, builder, value_node, expected_ty);
            if let Some(result) = result {
                builder.set_local_ty(result, builder.local_ty(value));
                if !builder.terminated() {
                    builder.emit(Place::Local(result), Rvalue::Use(value), span);
                }
            }
        }
        if !builder.terminated() {
            // Leaving the loop body past an `arena` block frees it, the
            // same as falling out of the block.
            self.free_arenas_since(builder, arena_depth, span);
            builder.terminate(Terminator::Goto(break_block));
        }
        self.unit_local(builder, span)
    }

    /// Emit `FreeArena` for every arena opened after `depth`, innermost
    /// last (order is irrelevant: each frees its own chunk chain).
    fn free_arenas_since(&self, builder: &mut Builder, depth: usize, span: Span) {
        for (_, handle) in &self.arenas[depth..] {
            builder.blocks[builder.current.0 as usize]
                .stmts
                .push(Stmt::FreeArena {
                    local: *handle,
                    span,
                });
        }
    }
}

fn value_is_placeholder(_local: LocalId) -> bool {
    false
}

fn literal_pattern_constant(
    lowerer: &Lowerer,
    module: ModuleId,
    pattern: NodeId,
) -> Option<(Constant, MirTy)> {
    let tree = lowerer.tree(module);
    let source = lowerer.source(module);
    for element in syntax::sig_children(tree, pattern) {
        if let Element::Token(t) = element {
            let token = tree.token(t);
            match token.kind {
                TokenKind::Int => {
                    let value = zyl_lexer::literal::parse_int(token.text(source))?;
                    return Some((
                        Constant::Int {
                            value,
                            ty: MirTy::Int,
                        },
                        MirTy::Int,
                    ));
                }
                TokenKind::Float => {
                    let value = zyl_lexer::literal::parse_float(token.text(source))?;
                    return Some((Constant::Float(value), MirTy::Float));
                }
                TokenKind::Char => {
                    let body = &token.text(source)[1..token.text(source).len() - 1];
                    let ch = zyl_lexer::literal::char_value(body)?;
                    return Some((Constant::Char(ch), MirTy::Char));
                }
                TokenKind::Str | TokenKind::RawStr | TokenKind::ByteStr => {
                    return Some((
                        Constant::Str(decode_string_token(token.text(source), token.kind)),
                        MirTy::String,
                    ));
                }
                TokenKind::Keyword(Keyword::True) => {
                    return Some((Constant::Bool(true), MirTy::Bool));
                }
                TokenKind::Keyword(Keyword::False) => {
                    return Some((Constant::Bool(false), MirTy::Bool));
                }
                TokenKind::Minus => {
                    // Negative numeric pattern: handled by the caller via
                    // the following token in a second pass below.
                    let _ = token;
                }
                _ => {}
            }
        }
    }
    None
}

/// Decode one chunk token of an interpolated string: strip the leading
/// `"` (first chunk) or `}` (later chunks) and the trailing `${`
/// (more expressions follow) or closing `"` (last chunk), then decode
/// escapes in what remains.
fn decode_interp_chunk(text: &str) -> String {
    let mut body = text;
    if let Some(rest) = body.strip_prefix('"') {
        body = rest;
    } else if let Some(rest) = body.strip_prefix('}') {
        body = rest;
    }
    if let Some(rest) = body.strip_suffix("${") {
        body = rest;
    } else if let Some(rest) = body.strip_suffix('"') {
        body = rest;
    }
    decode_escapes(body)
}

fn decode_escapes(body: &str) -> String {
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('0') => out.push('\0'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some('$') => out.push('$'),
            Some('u') => {
                let mut hex = String::new();
                if chars.next() == Some('{') {
                    for next in chars.by_ref() {
                        if next == '}' {
                            break;
                        }
                        hex.push(next);
                    }
                    if let Some(code) = u32::from_str_radix(&hex, 16).ok()
                        && let Some(value) = char::from_u32(code)
                    {
                        out.push(value);
                    }
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}
