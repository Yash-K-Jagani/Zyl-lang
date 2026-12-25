//! Ownership checking over MIR: move/initialization analysis and a
//! loan-based borrow checker with non-lexical (last-use) regions.
//!
//! The checker is deliberately conservative: lifetimes are never asked
//! for, a returned borrow may only reborrow a parameter, and every error
//! names a restructuring (split, copy, take ownership) — never an
//! annotation. Codes:
//!
//! - `E4001` use of moved value
//! - `E4002` use before initialization
//! - `E4003` mutable borrow conflict (already shared-borrowed)
//! - `E4004` shared borrow while mutably borrowed
//! - `E4005` move out of borrowed content
//! - `E4006` returning a borrow of a local
//! - `E4007` arena value escapes its block (or is used after the arena
//!   was freed)
//! - `E4008` arena value freed individually (reserved: no per-value
//!   free operation exists in the language yet)
//! - `E4009` is reported by semantics at the allocation site.

use std::collections::{HashMap, HashSet};

use zyl_common::{Diagnostic, Span};
use zyl_mir::{
    BlockId, Callee, Function, LocalId, MirTy, Place, Program, Rvalue, Stmt, Terminator,
};

pub const E_USE_AFTER_MOVE: &str = "E4001";
pub const E_USE_BEFORE_INIT: &str = "E4002";
pub const E_MUTABLE_CONFLICT: &str = "E4003";
pub const E_SHARED_CONFLICT: &str = "E4004";
pub const E_MOVE_OUT_OF_BORROW: &str = "E4005";
pub const E_RETURN_LOCAL_BORROW: &str = "E4006";
pub const E_ARENA_ESCAPE: &str = "E4007";
pub const E_ARENA_INDIVIDUAL_FREE: &str = "E4008";

/// Types that are copied on use instead of moved (R8): scalars and
/// shared references. Everything else moves.
pub fn is_copy(ty: &MirTy) -> bool {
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
        // Raw pointers are `Copy` and carry no ownership.
        MirTy::RawPtr { .. } => true,
        MirTy::Ref { mutable: false, .. } => true,
        // A fat `&dyn` pointer is a shared reference: copied on use.
        MirTy::Dyn { .. } => true,
        MirTy::Tuple(elems) => elems.iter().all(is_copy),
        _ => false,
    }
}

pub fn check_program(program: &Program) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for func in &program.functions {
        if func.blocks.is_empty() {
            // Foreign declarations and incremental-cache stubs carry no
            // body to analyse.
            continue;
        }
        let mut checker = FunctionChecker {
            program,
            func,
            diagnostics: &mut diagnostics,
        };
        checker.check_moves();
        checker.check_loans();
        check_arenas(func, &mut diagnostics);
    }
    diagnostics
}

/// Arena discipline (tier 2): a value allocated by `new_in` may be used
/// only inside its arena block. Lowering frees the arena at block exit
/// (and before `return`), so any later read — including returning the
/// value or storing it into an outer object — is `E4007`. Copy
/// propagation through locals is tracked; `to_owned()` copies out
/// through a `Deref` read, which ends derivation (the copy is owned).
fn check_arenas(func: &Function, diagnostics: &mut Vec<Diagnostic>) {
    // derived local -> arena handle local
    let mut derived: HashMap<LocalId, LocalId> = HashMap::new();
    let mut freed: HashSet<LocalId> = HashSet::new();
    let escape = |diagnostics: &mut Vec<Diagnostic>, span: Span, returned: bool| {
        let message = if returned {
            "arena value cannot escape its block by return"
        } else {
            "arena value used after its arena was freed"
        };
        diagnostics.push(
            Diagnostic::error(E_ARENA_ESCAPE, message.to_string(), span)
                .with_primary_label("allocated in an arena that is already gone")
                .with_help("copy it out with `to_owned()` inside the arena block"),
        );
    };
    for block in &func.blocks {
        for stmt in &block.stmts {
            match stmt {
                Stmt::FreeArena { local, .. } => {
                    freed.insert(*local);
                }
                Stmt::Drop { place, span } => {
                    if let Place::Local(local) = place
                        && derived.contains_key(local)
                    {
                        diagnostics.push(
                            Diagnostic::error(
                                E_ARENA_INDIVIDUAL_FREE,
                                "arena values are freed by the block, never individually",
                                *span,
                            )
                            .with_primary_label("the arena owns this allocation")
                            .with_help("remove the individual free; the block frees wholesale"),
                        );
                    }
                }
                Stmt::Assign { place, value, span } => {
                    // Use-after-free: reading a derived local whose arena
                    // is freed. `Deref` reads (to_owned copies) of a live
                    // arena value are the sanctioned escape hatch.
                    let reads = rvalue_locals(value);
                    for read in &reads {
                        if let Some(arena) = derived.get(read)
                            && freed.contains(arena)
                        {
                            escape(diagnostics, *span, false);
                            break;
                        }
                    }
                    // Storing a derived value into a non-derived place
                    // (field/index/deref of an outer object) escapes.
                    if !matches!(place, Place::Local(_)) {
                        let root = place_root(place);
                        let stored_derived = reads.iter().any(|read| derived.contains_key(read));
                        if stored_derived && !derived.contains_key(&root) {
                            escape(diagnostics, *span, false);
                        }
                    }
                    // Propagation.
                    if let Place::Local(dest) = place {
                        match value {
                            Rvalue::ArenaAlloc { arena, .. } => {
                                derived.insert(*dest, *arena);
                            }
                            Rvalue::ArenaVecNew { arena, .. } => {
                                derived.insert(*dest, *arena);
                            }
                            Rvalue::ArenaVecPush { vec, .. } => {
                                if let Some(arena) = derived.get(&place_root(vec)) {
                                    derived.insert(*dest, *arena);
                                }
                            }
                            Rvalue::Use(src) => {
                                if let Some(arena) = derived.get(src) {
                                    derived.insert(*dest, *arena);
                                }
                            }
                            Rvalue::Cast { operand, .. } => {
                                if let Some(arena) = derived.get(operand) {
                                    derived.insert(*dest, *arena);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Stmt::ContractCheck { cond, span, .. } | Stmt::Assume { cond, span } => {
                    if let Some(arena) = derived.get(cond)
                        && freed.contains(arena)
                    {
                        escape(diagnostics, *span, false);
                    }
                }
                Stmt::Nop { .. } => {}
            }
        }
        if let Some(Terminator::Return(Some(local))) = &block.terminator
            && derived.contains_key(local)
        {
            // Returning an arena value: the block already freed in the
            // lowering before this terminator, or it escapes outright.
            let span = func
                .locals
                .iter()
                .find(|item| item.id == *local)
                .map_or(Span::default(), |item| item.span);
            escape(diagnostics, span, true);
        }
    }
}

fn place_root(place: &Place) -> LocalId {
    match place {
        Place::Local(local) => *local,
        Place::Field(base, _)
        | Place::Index(base, _)
        | Place::Deref(base)
        | Place::EnumPayload(base, _, _) => place_root(base),
    }
}

/// Locals read by an rvalue (for arena derivation tracking).
fn rvalue_locals(value: &Rvalue) -> Vec<LocalId> {
    fn place_locals(place: &Place, out: &mut Vec<LocalId>) {
        match place {
            Place::Local(local) => out.push(*local),
            Place::Field(base, _) => place_locals(base, out),
            Place::Index(base, index) => {
                place_locals(base, out);
                out.push(*index);
            }
            Place::Deref(base) => place_locals(base, out),
            Place::EnumPayload(base, _, _) => place_locals(base, out),
        }
    }
    let mut out = Vec::new();
    match value {
        Rvalue::Use(local)
        | Rvalue::EnumTag(local)
        | Rvalue::Cast { operand: local, .. }
        | Rvalue::DynCast { operand: local, .. }
        | Rvalue::BoxCast { operand: local, .. } => out.push(*local),
        Rvalue::Unary { operand, .. } => out.push(*operand),
        Rvalue::Binary { lhs, rhs, .. } => {
            out.push(*lhs);
            out.push(*rhs);
        }
        Rvalue::Ref { place, .. }
        | Rvalue::Deref(place)
        | Rvalue::Field { place, .. }
        | Rvalue::Len(place)
        | Rvalue::MakeSlice { place, .. } => place_locals(place, &mut out),
        Rvalue::Index { place, index } => {
            place_locals(place, &mut out);
            out.push(*index);
        }
        Rvalue::EnumPayload { value: local, .. } => out.push(*local),
        Rvalue::Call { args, .. } => out.extend(args.iter().copied()),
        Rvalue::CallDyn { recv, args, .. } => {
            out.push(*recv);
            out.extend(args.iter().copied());
        }
        Rvalue::Tuple(elems) | Rvalue::Array(elems) => out.extend(elems.iter().copied()),
        Rvalue::Struct { fields, .. } | Rvalue::Variant { fields, .. } => {
            out.extend(fields.iter().copied())
        }
        Rvalue::Range { start, end, .. } => {
            out.push(*start);
            out.push(*end);
        }
        Rvalue::ArenaAlloc { value: local, .. } => out.push(*local),
        Rvalue::VecPush { vec, value } => {
            place_locals(vec, &mut out);
            out.push(*value);
        }
        Rvalue::VecPop { vec } => place_locals(vec, &mut out),
        Rvalue::VecWithLen { vec, len, .. } => {
            place_locals(vec, &mut out);
            out.push(*len);
        }
        Rvalue::VecGet { vec, index } | Rvalue::ArenaVecGet { vec, index } => {
            place_locals(vec, &mut out);
            out.push(*index);
        }
        Rvalue::ArenaVecNew { arena, .. } => out.push(*arena),
        Rvalue::EnvVar { name } => out.push(*name),
        Rvalue::ArenaVecPush { vec, value } => {
            place_locals(vec, &mut out);
            out.push(*value);
        }
        Rvalue::ArenaVecPop { vec } => place_locals(vec, &mut out),
        Rvalue::ArenaVecWithLen { vec, len, .. } => {
            place_locals(vec, &mut out);
            out.push(*len);
        }
        Rvalue::VecExtend { vec, src } => {
            place_locals(vec, &mut out);
            out.push(*src);
        }
        Rvalue::MapInsert { map, key, value } => {
            place_locals(map, &mut out);
            out.push(*key);
            out.push(*value);
        }
        Rvalue::MapGet { map, key } | Rvalue::MapRemove { map, key } => {
            place_locals(map, &mut out);
            out.push(*key);
        }
        Rvalue::VecSlice { vec } => place_locals(vec, &mut out),
        Rvalue::VecSort { vec, .. } => place_locals(vec, &mut out),
        Rvalue::StrPushChar { string, ch } => {
            place_locals(string, &mut out);
            out.push(*ch);
        }
        Rvalue::StrPushStr { string, src } => {
            place_locals(string, &mut out);
            out.push(*src);
        }
        Rvalue::StrChars { string } | Rvalue::StrBytes { string } | Rvalue::StrTrim { string } => {
            place_locals(string, &mut out);
        }
        Rvalue::StrSplit { string, sep } => {
            place_locals(string, &mut out);
            out.push(*sep);
        }
        Rvalue::StrFind { string, needle } => {
            place_locals(string, &mut out);
            out.push(*needle);
        }
        Rvalue::StrReplace { string, from, to } => {
            place_locals(string, &mut out);
            out.push(*from);
            out.push(*to);
        }
        Rvalue::StrFromBytes { src } => out.push(*src),
        Rvalue::StrAsStr { string } => place_locals(string, &mut out),
        Rvalue::MapNew { .. } | Rvalue::SizeOf { .. } | Rvalue::AlignOf { .. } => {}
        Rvalue::ToString { value } => out.push(*value),
        Rvalue::MakeClosure { captures, .. } => out.extend(captures.iter().copied()),
        Rvalue::ClosureCap { obj, .. } => out.push(*obj),
        Rvalue::VecMap { vec, closure }
        | Rvalue::VecFilter { vec, closure }
        | Rvalue::VecSortBy { vec, closure } => {
            place_locals(vec, &mut out);
            out.push(*closure);
        }
        Rvalue::VecFold { vec, closure, init } => {
            place_locals(vec, &mut out);
            out.push(*closure);
            out.push(*init);
        }
        Rvalue::SyncNew { value }
        | Rvalue::AtomicNew { value }
        | Rvalue::ThreadSpawn { closure: value, .. }
        | Rvalue::RcNew { value } => out.push(*value),
        Rvalue::SyncLock { place, .. }
        | Rvalue::GuardData { place }
        | Rvalue::GuardUnlock { place, .. }
        | Rvalue::ChanRecv { receiver: place }
        | Rvalue::ChanClose { place }
        | Rvalue::ThreadJoin { handle: place }
        | Rvalue::TryJoin { handle: place }
        | Rvalue::TryRecv { receiver: place }
        | Rvalue::NurseryJoinAll { nursery: place }
        | Rvalue::NurseryCancel { nursery: place }
        | Rvalue::NurseryIsCancelled { nursery: place }
        | Rvalue::RcClone { place }
        | Rvalue::RcData { place }
        | Rvalue::RcRelease { place } => place_locals(place, &mut out),
        Rvalue::AtomicLoad { place, ordering } => {
            place_locals(place, &mut out);
            out.push(*ordering);
        }
        Rvalue::AtomicStore {
            place,
            value,
            ordering,
        }
        | Rvalue::AtomicFetchAdd {
            place,
            value,
            ordering,
        } => {
            place_locals(place, &mut out);
            out.push(*value);
            out.push(*ordering);
        }
        Rvalue::AtomicCompareExchange {
            place,
            expected,
            value,
            ordering,
        } => {
            place_locals(place, &mut out);
            out.push(*expected);
            out.push(*value);
            out.push(*ordering);
        }
        Rvalue::ChanNew { capacity, .. } => out.push(*capacity),
        Rvalue::ChanSend { sender, value } => {
            place_locals(sender, &mut out);
            out.push(*value);
        }
        Rvalue::NurseryNew { .. } => {}
        Rvalue::NurserySpawn {
            nursery, closure, ..
        } => {
            place_locals(nursery, &mut out);
            out.push(*closure);
        }
        Rvalue::SleepMs { ms } => out.push(*ms),
        Rvalue::NowMs => {}
        Rvalue::VecNew { .. } | Rvalue::Const(_) | Rvalue::ArenaNew | Rvalue::EnvArgs => {}
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Status {
    Init,
    Uninit,
    Moved(Span),
}

fn join(a: Status, b: Status) -> Status {
    match (a, b) {
        (Status::Init, Status::Init) => Status::Init,
        (Status::Uninit, _) | (_, Status::Uninit) => Status::Uninit,
        (Status::Moved(span), _) => Status::Moved(span),
        (_, Status::Moved(span)) => Status::Moved(span),
    }
}

struct FunctionChecker<'p> {
    program: &'p Program,
    func: &'p Function,
    diagnostics: &'p mut Vec<Diagnostic>,
}

type State = HashMap<Place, Status>;

/// Whether `prefix` names the same place as `place` or an ancestor of it.
fn place_is_prefix(prefix: &Place, place: &Place) -> bool {
    match prefix {
        Place::Local(id) => place.root() == *id,
        Place::Field(base, index) => match place {
            Place::Field(other, other_index) if index == other_index => {
                place_is_prefix(base, other)
            }
            _ => false,
        },
        Place::Index(base, index) => match place {
            Place::Index(other, other_index) if index == other_index => {
                place_is_prefix(base, other)
            }
            _ => false,
        },
        Place::Deref(base) => match place {
            Place::Deref(other) => place_is_prefix(base, other),
            _ => false,
        },
        Place::EnumPayload(base, variant, index) => match place {
            Place::EnumPayload(other, other_variant, other_index)
                if variant == other_variant && index == other_index =>
            {
                place_is_prefix(base, other)
            }
            _ => false,
        },
    }
}

/// Immediate base place of a projection, or `None` for a local.
fn place_base(place: &Place) -> Option<&Place> {
    match place {
        Place::Local(_) => None,
        Place::Field(base, _)
        | Place::Index(base, _)
        | Place::Deref(base)
        | Place::EnumPayload(base, _, _) => Some(base),
    }
}

/// Status of reading `place`: an exact move/uninit wins, and a whole or
/// projected read also observes moved subplaces (e.g. reading a whole
/// struct after moving one of its fields). Sibling projections stay
/// independent so destructuring can move each field once.
fn place_status(state: &State, place: &Place) -> Option<Status> {
    let direct = state.get(place).copied();
    if let Some(status) = direct
        && !matches!(status, Status::Init)
    {
        return Some(status);
    }
    for (key, status) in state {
        if key.root() == place.root()
            && matches!(status, Status::Moved(_))
            && (place_is_prefix(key, place) || place_is_prefix(place, key))
        {
            return Some(*status);
        }
    }
    let mut fallback = direct;
    let mut parent = place_base(place);
    while let Some(base) = parent {
        if let Some(&status) = state.get(base) {
            if !matches!(status, Status::Init) {
                return Some(status);
            }
            fallback = fallback.or(Some(status));
        }
        parent = place_base(base);
    }
    fallback.or_else(|| state.get(&Place::Local(place.root())).copied())
}

impl<'p> FunctionChecker<'p> {
    fn local_name(&self, id: LocalId) -> String {
        self.func
            .local(id)
            .map(|local| local.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("_{}", id.0))
    }

    fn place_ty(&self, place: &Place) -> MirTy {
        match place {
            Place::Local(id) => self.func.local_ty(*id),
            Place::Deref(base) => {
                let base_ty = self.place_ty(base);
                match &base_ty {
                    // `Place::Deref` over a `Box<Concrete>` reads the pointee.
                    MirTy::Adt { name, args, .. } if name == "Box" && args.len() == 1 => {
                        args[0].clone()
                    }
                    _ => base_ty.deref_ref().clone(),
                }
            }
            Place::Field(base, index) => {
                let base_ty = self.place_ty(base);
                match base_ty.deref_ref() {
                    MirTy::Tuple(elems) => elems.get(*index).cloned().unwrap_or(MirTy::Error),
                    MirTy::Adt { id, .. } => self
                        .program
                        .adt(*id)
                        .and_then(|def| def.fields.get(*index))
                        .map(|field| field.ty.clone())
                        .unwrap_or(MirTy::Error),
                    _ => MirTy::Error,
                }
            }
            Place::Index(base, _) => match self.place_ty(base).deref_ref() {
                MirTy::Slice(elem) => (**elem).clone(),
                MirTy::Array(elem, _) => (**elem).clone(),
                _ => MirTy::Error,
            },
            Place::EnumPayload(base, variant, index) => {
                let base_ty = self.place_ty(base);
                match base_ty.deref_ref() {
                    MirTy::Adt { id, args, .. } => self
                        .program
                        .adt(*id)
                        .and_then(|def| def.variants.get(*variant))
                        .map(|v| {
                            zyl_mir::Program::instantiate(&v.fields, args)
                                .get(*index)
                                .cloned()
                                .unwrap_or(MirTy::Error)
                        })
                        .unwrap_or(MirTy::Error),
                    _ => MirTy::Error,
                }
            }
        }
    }

    /// Whether reading `place` passes through a reference projection
    /// (`s.field` where `s: &S`, or `*r`).
    fn place_reads_through_ref(&self, place: &Place) -> bool {
        match place {
            Place::Local(_) => false,
            Place::Field(base, _) | Place::Index(base, _) => {
                matches!(self.place_ty(base), MirTy::Ref { .. })
                    || self.place_reads_through_ref(base)
            }
            Place::EnumPayload(base, _, _) => {
                matches!(self.place_ty(base), MirTy::Ref { .. })
                    || self.place_reads_through_ref(base)
            }
            Place::Deref(base) => {
                matches!(self.place_ty(base), MirTy::Ref { .. })
                    || self.place_reads_through_ref(base)
            }
        }
    }

    fn check_moves(&mut self) {
        // Params start initialized; every other local starts uninitialized
        // until assigned (temps are assigned before use on checked paths).
        let param_locals: HashSet<LocalId> = self.func.params.iter().map(|p| p.local).collect();
        let init_state = |checker: &FunctionChecker| -> State {
            checker
                .func
                .locals
                .iter()
                .map(|local| {
                    let status = if param_locals.contains(&local.id) {
                        Status::Init
                    } else {
                        Status::Uninit
                    };
                    (Place::Local(local.id), status)
                })
                .collect()
        };
        // Optimistic seeding (top = Init) for non-entry blocks: a
        // pessimistic Uninit seed poisons loop headers forever when the
        // loop body never reassigns a local assigned before the loop.
        // The entry's pinned initial state propagates real `Uninit`
        // downward through predecessor joins, so a local missing on one
        // merge path is still caught.
        let top_state = |checker: &FunctionChecker| -> State {
            checker
                .func
                .locals
                .iter()
                .map(|local| (Place::Local(local.id), Status::Init))
                .collect()
        };
        let mut in_states: HashMap<BlockId, State> = HashMap::new();
        let mut out_states: HashMap<BlockId, State> = HashMap::new();
        for block in &self.func.blocks {
            in_states.insert(block.id, top_state(self));
            out_states.insert(block.id, top_state(self));
        }
        // Entry block starts from params initialized.
        in_states.insert(self.func.entry, init_state(self));

        // Reachable blocks from the entry. Lowering can leave orphan
        // blocks (an `if` without `else` whose merge block is only
        // reachable through the fallthrough); an unreachable predecessor
        // must not pollute the join with its initial state.
        let reachable = reachable_blocks(self.func);
        // Reverse postorder-ish iteration to a fixpoint (bounded).
        let order: Vec<BlockId> = self.func.blocks.iter().map(|b| b.id).collect();
        for _round in 0..64 {
            let mut changed = false;
            for block_id in &order {
                if !reachable.contains(block_id) {
                    continue;
                }
                let block = self.func.block(*block_id);
                // Join predecessors.
                let mut joined: Option<State> = None;
                for pred in &self.func.blocks {
                    if !reachable.contains(&pred.id) {
                        continue;
                    }
                    let Some(term) = &pred.terminator else {
                        continue;
                    };
                    let targets = successors(term);
                    if targets.contains(block_id) {
                        let pred_out = out_states.get(&pred.id).cloned().unwrap_or_default();
                        joined = Some(match joined {
                            None => pred_out,
                            Some(prev) => join_states(prev, pred_out),
                        });
                    }
                }
                if *block_id == self.func.entry {
                    joined = Some(init_state(self));
                }
                let Some(mut state) = joined else { continue };
                if in_states.get(block_id) != Some(&state) {
                    in_states.insert(*block_id, state.clone());
                    changed = true;
                }
                for stmt in &block.stmts {
                    self.transfer(stmt, &mut state, false);
                }
                if out_states.get(block_id) != Some(&state) {
                    out_states.insert(*block_id, state);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        // Final reporting pass with converged states (diagnostics on).
        for block in &self.func.blocks {
            if !reachable.contains(&block.id) {
                continue;
            }
            let Some(mut state) = in_states.get(&block.id).cloned() else {
                continue;
            };
            for stmt in &block.stmts {
                self.transfer(stmt, &mut state, true);
            }
            if let Some(term) = &block.terminator {
                self.check_terminator_reads(term, &state);
            }
        }
    }

    fn transfer(&mut self, stmt: &Stmt, state: &mut State, report: bool) {
        let Stmt::Assign { place, value, span } = stmt else {
            return;
        };
        // Reads first.
        let reads = read_places(value);
        for read in &reads {
            self.check_read(state, read, *span, report);
        }
        // Moves out of rvalue sources.
        let mut moved: Vec<Place> = Vec::new();
        collect_moves(self.program, self.func, value, &mut moved);
        for place in &moved {
            let ty = self.place_ty(place);
            if !is_copy(&ty) {
                // Moves are tracked at the exact place moved, so
                // destructuring (`_2 = _1.0; _3 = _1.1`) can move
                // each field once. Whole-local reads still detect a
                // moved field (see `check_read`).
                state.insert(place.clone(), Status::Moved(*span));
            }
        }
        // The destination becomes initialized.
        state.insert(place.clone(), Status::Init);
        if let Place::Local(id) = place {
            // Fresh binding of a whole local re-initializes its fields.
            state.retain(|key, _| match key {
                Place::Local(other) => *other != *id,
                Place::Field(base, _)
                | Place::Index(base, _)
                | Place::Deref(base)
                | Place::EnumPayload(base, _, _) => base.root() != *id,
            });
            state.insert(Place::Local(*id), Status::Init);
        }
    }

    fn check_read(&mut self, state: &State, place: &Place, span: Span, report: bool) {
        if !report {
            return;
        }
        let status = place_status(state, place);
        match status {
            Some(Status::Moved(move_span)) => {
                let name = self.local_name(place.root());
                self.diagnostics.push(
                    Diagnostic::error(
                        E_USE_AFTER_MOVE,
                        format!("use of moved value `{name}`"),
                        span,
                    )
                    .with_primary_label("used after move")
                    .with_secondary(move_span, format!("`{name}` moved here"))
                    .with_help("pass a borrow instead, or copy the value before moving it"),
                );
            }
            Some(Status::Uninit) | None => {
                // Only report whole-local reads: partial places of an
                // uninitialized temp are covered by the whole-local read
                // that produced them.
                if matches!(place, Place::Local(_)) {
                    let name = self.local_name(place.root());
                    self.diagnostics.push(
                        Diagnostic::error(
                            E_USE_BEFORE_INIT,
                            format!("use of `{name}` before it is initialized"),
                            span,
                        )
                        .with_primary_label("not initialized here")
                        .with_help("initialize it on every path before this use"),
                    );
                }
            }
            Some(Status::Init) => {}
        }
    }

    fn check_terminator_reads(&mut self, term: &Terminator, state: &State) {
        let reads: Vec<LocalId> = match term {
            Terminator::Return(Some(local)) => vec![*local],
            Terminator::Switch { value, .. } => vec![*value],
            _ => Vec::new(),
        };
        for local in reads {
            self.check_read(state, &Place::Local(local), self.func.span, true);
        }
    }

    fn check_loans(&mut self) {
        // Flatten statements in block order.
        #[derive(Clone)]
        struct FlatStmt<'a> {
            stmt: &'a Stmt,
        }
        let mut flat: Vec<FlatStmt> = Vec::new();
        for block in &self.func.blocks {
            for stmt in &block.stmts {
                flat.push(FlatStmt { stmt });
            }
        }
        // Last use (flat index) per local, including terminator reads.
        let mut last_use: HashMap<LocalId, usize> = HashMap::new();
        for (index, entry) in flat.iter().enumerate() {
            for local in stmt_read_locals(entry.stmt) {
                last_use.insert(local, index);
            }
        }
        for block in &self.func.blocks {
            if let Some(term) = &block.terminator {
                let index = flat.len();
                for local in terminator_read_locals(term) {
                    last_use.insert(local, index);
                }
            }
        }
        // Closure captures are loans: a borrow created for a capture
        // stays live until the closure object's last use, not merely
        // until the `MakeClosure` statement. (Dropping the closure
        // object itself does not dereference its captures, so Drop
        // reads do not extend the region.)
        let mut closure_use: HashMap<LocalId, usize> = HashMap::new();
        for (index, entry) in flat.iter().enumerate() {
            if matches!(entry.stmt, Stmt::Drop { .. }) {
                continue;
            }
            for local in stmt_read_locals(entry.stmt) {
                closure_use.insert(local, index);
            }
        }
        for block in &self.func.blocks {
            if let Some(term) = &block.terminator {
                let index = flat.len();
                for local in terminator_read_locals(term) {
                    closure_use.insert(local, index);
                }
            }
        }
        // Aggregate containment edges: closure captures and the locals
        // stored into a struct/tuple/variant. Borrows held by the
        // contained locals stay live until the aggregate's last use,
        // and aggregates containing a borrow of a non-parameter local
        // may not escape (return, by-value call argument, or store
        // into another place) — borrowed struct fields are sound only
        // under that discipline.
        let mut aggregate_edges: HashMap<LocalId, Vec<LocalId>> = HashMap::new();
        for entry in &flat {
            if let Stmt::Assign {
                place: Place::Local(dest),
                value,
                ..
            } = entry.stmt
            {
                let contained: Option<&Vec<LocalId>> = match value {
                    Rvalue::MakeClosure { captures, .. } => Some(captures),
                    Rvalue::Struct { fields, .. } | Rvalue::Variant { fields, .. } => Some(fields),
                    Rvalue::Tuple(elems) => Some(elems),
                    _ => None,
                };
                if let Some(contained) = contained {
                    aggregate_edges.insert(*dest, contained.clone());
                }
            }
        }
        let param_locals: HashSet<LocalId> = self.func.params.iter().map(|p| p.local).collect();
        // Locals whose value derives from a parameter (may-analysis over
        // assignments): borrows rooted there are parameter borrows, not
        // escapes of frame locals — e.g. `&pairs[i].1` where `pairs` was
        // matched out of `&self`.
        let mut param_derived: HashSet<LocalId> = param_locals.clone();
        loop {
            let mut changed = false;
            for entry in &flat {
                if let Stmt::Assign {
                    place: Place::Local(dest),
                    value,
                    ..
                } = entry.stmt
                    && !param_derived.contains(dest)
                    && read_places(value)
                        .iter()
                        .any(|place| param_derived.contains(&place.root()))
                {
                    param_derived.insert(*dest);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        // Effective last use per local for capture regions: start from
        // non-Drop uses and propagate aggregate -> contained to a
        // fixpoint (nested aggregates included), then merge.
        let mut effective = closure_use;
        for _ in 0..=aggregate_edges.len() {
            let mut changed = false;
            for (aggregate, contained) in &aggregate_edges {
                if let Some(&aggregate_last) = effective.get(aggregate) {
                    for capture in contained {
                        let entry = effective.entry(*capture).or_insert(0);
                        if aggregate_last > *entry {
                            *entry = aggregate_last;
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        for (local, index) in effective {
            let entry = last_use.entry(local).or_insert(0);
            if index > *entry {
                *entry = index;
            }
        }

        struct Loan {
            root: LocalId,
            mutable: bool,
            span: Span,
            from: usize,
            to: usize,
        }
        let mut loans: Vec<Loan> = Vec::new();
        // Ref origins per local (for return-of-local-borrow).
        let mut ref_origin: HashMap<LocalId, (LocalId, Span)> = HashMap::new();

        for (index, entry) in flat.iter().enumerate() {
            let Stmt::Assign { place, value, span } = entry.stmt else {
                continue;
            };
            if let Rvalue::Ref {
                place: ref_place,
                mutable,
            } = value
                && let Place::Local(dest) = place
            {
                let root = ref_place.root();
                let to = last_use.get(dest).copied().unwrap_or(index);
                ref_origin.insert(*dest, (root, *span));
                // Conflict with live loans on the same root.
                for loan in &loans {
                    if loan.root != root || loan.to < index {
                        continue;
                    }
                    let name = self.local_name(root);
                    if *mutable && !loan.mutable {
                        self.diagnostics.push(
                            Diagnostic::error(
                                E_MUTABLE_CONFLICT,
                                format!(
                                    "cannot borrow `{name}` as mutable because it is already borrowed as shared"
                                ),
                                *span,
                            )
                            .with_primary_label("mutable borrow here")
                            .with_secondary(loan.span, "shared borrow starts here")
                            .with_help(
                                "end the shared borrow first, or collect the borrowed value into a new one",
                            ),
                        );
                    } else if !*mutable && loan.mutable {
                        self.diagnostics.push(
                            Diagnostic::error(
                                E_SHARED_CONFLICT,
                                format!(
                                    "cannot borrow `{name}` as shared because it is already borrowed as mutable"
                                ),
                                *span,
                            )
                            .with_primary_label("shared borrow here")
                            .with_secondary(loan.span, "mutable borrow starts here")
                            .with_help("end the mutable borrow first"),
                        );
                    } else if *mutable && loan.mutable {
                        self.diagnostics.push(
                            Diagnostic::error(
                                E_MUTABLE_CONFLICT,
                                format!(
                                    "cannot borrow `{name}` as mutable because it is already borrowed as mutable"
                                ),
                                *span,
                            )
                            .with_primary_label("mutable borrow here")
                            .with_secondary(loan.span, "mutable borrow starts here")
                            .with_help("end the first mutable borrow first"),
                        );
                    }
                }
                loans.push(Loan {
                    root,
                    mutable: *mutable,
                    span: *span,
                    from: index,
                    to,
                });
                continue;
            }
            // Escape of an aggregate containing a borrow of a local:
            // by-value call arguments and stores into other places move
            // the borrow beyond this frame's loan region.
            {
                let mut escaped: Option<(LocalId, Span)> = None;
                match value {
                    Rvalue::Call { args, .. } | Rvalue::CallDyn { args, .. } => {
                        for arg in args {
                            if let Some(bad) = contained_bad_ref(
                                *arg,
                                &aggregate_edges,
                                &ref_origin,
                                &param_derived,
                            ) && aggregate_edges.contains_key(arg)
                            {
                                escaped = Some(bad);
                                break;
                            }
                        }
                    }
                    Rvalue::Use(src)
                        if !matches!(place, Place::Local(_))
                            && aggregate_edges.contains_key(src) =>
                    {
                        escaped =
                            contained_bad_ref(*src, &aggregate_edges, &ref_origin, &param_derived);
                    }
                    _ => {}
                }
                if let Some((root, loan_span)) = escaped {
                    let name = self.local_name(root);
                    self.diagnostics.push(
                        Diagnostic::error(
                            E_RETURN_LOCAL_BORROW,
                            format!(
                                "cannot move a value containing a borrow of local value `{name}` out of this function"
                            ),
                            *span,
                        )
                        .with_primary_label("borrowed value")
                        .with_secondary(loan_span, "borrow created here")
                        .with_help(format!(
                            "pass a borrow instead, or copy `{name}` into owned storage first"
                        )),
                    );
                }
            }
            // Mutation (assignment) while a loan of the root is live.
            let root = place.root();
            if !loans.is_empty() {
                for loan in &loans {
                    if loan.root == root && loan.from <= index && index <= loan.to {
                        // Assigning the ref-holder local itself is fine.
                        if matches!(value, Rvalue::Use(_)) && matches!(place, Place::Local(_)) {
                            // A plain copy into a fresh local is a move,
                            // handled below; skip when dest is the loan's
                            // own holder (dest local == loan local unknown).
                        }
                        if let Place::Local(dest) = place
                            && ref_origin.contains_key(dest)
                        {
                            continue;
                        }
                        let name = self.local_name(root);
                        self.diagnostics.push(
                            Diagnostic::error(
                                E_MUTABLE_CONFLICT,
                                format!(
                                    "cannot mutate `{name}` because it is borrowed {}",
                                    if loan.mutable {
                                        "as mutable"
                                    } else {
                                        "as shared"
                                    }
                                ),
                                *span,
                            )
                            .with_primary_label("mutation here")
                            .with_secondary(loan.span, "borrow starts here")
                            .with_help("finish using the borrow first, or split the borrow"),
                        );
                        break;
                    }
                }
            }
            // Move out of borrowed content: either a projection through a
            // reference (`s.text` where `s: &S`) or a move of a root that
            // has a live loan in this function.
            let mut moved_sources = Vec::new();
            collect_moves(self.program, self.func, value, &mut moved_sources);
            let mut reported: HashSet<LocalId> = HashSet::new();
            for source in &moved_sources {
                let ty = self.place_ty(source);
                if is_copy(&ty) {
                    continue;
                }
                let root = source.root();
                if !reported.insert(root) {
                    continue;
                }
                let name = self.local_name(root);
                if self.place_reads_through_ref(source) {
                    self.diagnostics.push(
                        Diagnostic::error(
                            E_MOVE_OUT_OF_BORROW,
                            format!("cannot move `{name}` out of borrowed content"),
                            *span,
                        )
                        .with_primary_label("moved here")
                        .with_help("copy the value, or end the borrow first"),
                    );
                    continue;
                }
                if let Some(loan) = loans
                    .iter()
                    .find(|loan| loan.root == root && loan.from <= index && index <= loan.to)
                {
                    self.diagnostics.push(
                        Diagnostic::error(
                            E_MOVE_OUT_OF_BORROW,
                            format!("cannot move `{name}` out of borrowed content"),
                            *span,
                        )
                        .with_primary_label("moved here")
                        .with_secondary(loan.span, "borrow starts here")
                        .with_help("copy the value, or end the borrow first"),
                    );
                }
            }
        }

        // Returning a borrow of an owned local, directly or contained
        // in a returned aggregate (struct/tuple/variant/closure).
        for block in &self.func.blocks {
            if let Some(Terminator::Return(Some(local))) = &block.terminator {
                if let Some((root, loan_span)) = ref_origin.get(local)
                    && !param_derived.contains(root)
                {
                    let name = self.local_name(*root);
                    self.diagnostics.push(
                        Diagnostic::error(
                            E_RETURN_LOCAL_BORROW,
                            format!("cannot return a borrow of local value `{name}`"),
                            self.func.span,
                        )
                        .with_primary_label("borrowed value")
                        .with_secondary(*loan_span, "borrow created here")
                        .with_help(format!(
                            "return a copy of `{name}` instead, or take ownership of it at the call site"
                        )),
                    );
                } else if let Some((root, loan_span)) =
                    contained_bad_ref(*local, &aggregate_edges, &ref_origin, &param_derived)
                {
                    let name = self.local_name(root);
                    self.diagnostics.push(
                        Diagnostic::error(
                            E_RETURN_LOCAL_BORROW,
                            format!(
                                "cannot return a value containing a borrow of local value `{name}`"
                            ),
                            self.func.span,
                        )
                        .with_primary_label("borrowed value")
                        .with_secondary(loan_span, "borrow created here")
                        .with_help(format!(
                            "return a copy of `{name}` instead, or move ownership into the returned value"
                        )),
                    );
                }
            }
        }
    }
}

/// First borrow-of-non-parameter-local transitively contained in
/// `local` (through aggregate containment edges), if any.
fn contained_bad_ref(
    local: LocalId,
    edges: &HashMap<LocalId, Vec<LocalId>>,
    ref_origin: &HashMap<LocalId, (LocalId, Span)>,
    param_locals: &HashSet<LocalId>,
) -> Option<(LocalId, Span)> {
    let mut seen: HashSet<LocalId> = HashSet::new();
    let mut stack = vec![local];
    while let Some(current) = stack.pop() {
        if !seen.insert(current) {
            continue;
        }
        if let Some(&(root, span)) = ref_origin.get(&current)
            && !param_locals.contains(&root)
        {
            return Some((root, span));
        }
        if let Some(contained) = edges.get(&current) {
            stack.extend(contained.iter().copied());
        }
    }
    None
}

fn join_states(a: State, b: State) -> State {
    let mut out = a;
    for (place, status) in b {
        out.entry(place)
            .and_modify(|existing| *existing = join(*existing, status))
            .or_insert(status);
    }
    out
}

fn successors(term: &Terminator) -> Vec<BlockId> {
    match term {
        Terminator::Goto(target) => vec![*target],
        Terminator::Switch { cases, default, .. } => {
            let mut targets: Vec<BlockId> = cases.iter().map(|(_, target)| *target).collect();
            targets.push(*default);
            targets
        }
        Terminator::Return(_) | Terminator::Unreachable => Vec::new(),
    }
}

/// Blocks reachable from the entry (for move analysis joins).
fn reachable_blocks(func: &Function) -> HashSet<BlockId> {
    let mut seen: HashSet<BlockId> = HashSet::new();
    let mut stack = vec![func.entry];
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        if let Some(block) = func.blocks.iter().find(|b| b.id == id)
            && let Some(term) = &block.terminator
        {
            stack.extend(successors(term));
        }
    }
    seen
}

/// Places an rvalue reads (whole-place reads count for their root).
fn read_places(value: &Rvalue) -> Vec<Place> {
    let mut out = Vec::new();
    let push_place = |place: &Place, out: &mut Vec<Place>| {
        out.push(place.clone());
    };
    match value {
        Rvalue::Use(local) => out.push(Place::Local(*local)),
        Rvalue::Binary { lhs, rhs, .. } => {
            out.push(Place::Local(*lhs));
            out.push(Place::Local(*rhs));
        }
        Rvalue::Unary { operand, .. } => out.push(Place::Local(*operand)),
        Rvalue::Cast { operand, .. } => out.push(Place::Local(*operand)),
        Rvalue::Ref { place, .. } => push_place(place, &mut out),
        Rvalue::Deref(place) => out.push(place.clone()),
        Rvalue::Field { place, index } => {
            out.push(Place::Field(Box::new(place.clone()), *index));
        }
        Rvalue::Index { place, index } => {
            out.push(Place::Index(Box::new(place.clone()), *index));
            out.push(Place::Local(*index));
        }
        Rvalue::Len(place) => out.push(place.clone()),
        Rvalue::MakeSlice { place, .. } => out.push(place.clone()),
        Rvalue::EnumTag(local) => out.push(Place::Local(*local)),
        Rvalue::EnumPayload {
            value,
            variant,
            index,
        } => out.push(Place::EnumPayload(
            Box::new(Place::Local(*value)),
            *variant,
            *index,
        )),
        Rvalue::Call { callee, args, .. } => {
            // A closure callee local is read by the call.
            if let Callee::Local(local) = callee {
                out.push(Place::Local(*local));
            }
            for arg in args {
                out.push(Place::Local(*arg));
            }
        }
        Rvalue::DynCast { operand, .. } => out.push(Place::Local(*operand)),
        Rvalue::BoxCast { operand, .. } => out.push(Place::Local(*operand)),
        Rvalue::CallDyn { recv, args, .. } => {
            out.push(Place::Local(*recv));
            for arg in args {
                out.push(Place::Local(*arg));
            }
        }
        Rvalue::Tuple(elems) | Rvalue::Array(elems) => {
            for elem in elems {
                out.push(Place::Local(*elem));
            }
        }
        Rvalue::Struct { fields, .. } => {
            for field in fields {
                out.push(Place::Local(*field));
            }
        }
        Rvalue::Variant { fields, .. } => {
            for field in fields {
                out.push(Place::Local(*field));
            }
        }
        Rvalue::Range { start, end, .. } => {
            out.push(Place::Local(*start));
            out.push(Place::Local(*end));
        }
        Rvalue::ArenaAlloc { arena, value } => {
            out.push(Place::Local(*arena));
            out.push(Place::Local(*value));
        }
        Rvalue::VecNew { .. } | Rvalue::EnvArgs => {}
        Rvalue::VecPush { vec, value } => {
            out.push((*vec).clone());
            out.push(Place::Local(*value));
        }
        Rvalue::VecPop { vec } => out.push((*vec).clone()),
        Rvalue::VecWithLen { vec, len, .. } => {
            out.push((*vec).clone());
            out.push(Place::Local(*len));
        }
        Rvalue::VecGet { vec, index } | Rvalue::ArenaVecGet { vec, index } => {
            out.push((*vec).clone());
            out.push(Place::Local(*index));
        }
        Rvalue::ArenaVecNew { arena, .. } => out.push(Place::Local(*arena)),
        Rvalue::EnvVar { name } => out.push(Place::Local(*name)),
        Rvalue::ArenaVecPush { vec, value } => {
            out.push((*vec).clone());
            out.push(Place::Local(*value));
        }
        Rvalue::ArenaVecPop { vec } => out.push((*vec).clone()),
        Rvalue::ArenaVecWithLen { vec, len, .. } => {
            out.push((*vec).clone());
            out.push(Place::Local(*len));
        }
        Rvalue::VecExtend { vec, src } => {
            out.push((*vec).clone());
            out.push(Place::Local(*src));
        }
        Rvalue::MapNew { .. } | Rvalue::SizeOf { .. } | Rvalue::AlignOf { .. } => {}
        Rvalue::ToString { value } => out.push(Place::Local(*value)),
        Rvalue::MakeClosure { captures, .. } => {
            for cap in captures {
                out.push(Place::Local(*cap));
            }
        }
        Rvalue::ClosureCap { obj, .. } => out.push(Place::Local(*obj)),
        Rvalue::VecMap { vec, closure }
        | Rvalue::VecFilter { vec, closure }
        | Rvalue::VecSortBy { vec, closure } => {
            out.push((*vec).clone());
            out.push(Place::Local(*closure));
        }
        Rvalue::VecFold { vec, closure, init } => {
            out.push((*vec).clone());
            out.push(Place::Local(*closure));
            out.push(Place::Local(*init));
        }
        Rvalue::SyncNew { value }
        | Rvalue::AtomicNew { value }
        | Rvalue::ThreadSpawn { closure: value, .. }
        | Rvalue::RcNew { value } => out.push(Place::Local(*value)),
        Rvalue::SyncLock { place, .. }
        | Rvalue::GuardData { place }
        | Rvalue::GuardUnlock { place, .. }
        | Rvalue::ChanRecv { receiver: place }
        | Rvalue::ChanClose { place }
        | Rvalue::ThreadJoin { handle: place }
        | Rvalue::TryJoin { handle: place }
        | Rvalue::TryRecv { receiver: place }
        | Rvalue::NurseryJoinAll { nursery: place }
        | Rvalue::NurseryCancel { nursery: place }
        | Rvalue::NurseryIsCancelled { nursery: place }
        | Rvalue::RcClone { place }
        | Rvalue::RcData { place }
        | Rvalue::RcRelease { place } => out.push((*place).clone()),
        Rvalue::AtomicLoad { place, ordering } => {
            out.push((*place).clone());
            out.push(Place::Local(*ordering));
        }
        Rvalue::AtomicStore {
            place,
            value,
            ordering,
        }
        | Rvalue::AtomicFetchAdd {
            place,
            value,
            ordering,
        } => {
            out.push((*place).clone());
            out.push(Place::Local(*value));
            out.push(Place::Local(*ordering));
        }
        Rvalue::AtomicCompareExchange {
            place,
            expected,
            value,
            ordering,
        } => {
            out.push((*place).clone());
            out.push(Place::Local(*expected));
            out.push(Place::Local(*value));
            out.push(Place::Local(*ordering));
        }
        Rvalue::ChanNew { capacity, .. } => out.push(Place::Local(*capacity)),
        Rvalue::ChanSend { sender, value } => {
            out.push((*sender).clone());
            out.push(Place::Local(*value));
        }
        Rvalue::NurseryNew { .. } => {}
        Rvalue::NurserySpawn {
            nursery, closure, ..
        } => {
            out.push((*nursery).clone());
            out.push(Place::Local(*closure));
        }
        Rvalue::SleepMs { ms } => out.push(Place::Local(*ms)),
        Rvalue::NowMs => {}
        Rvalue::MapInsert { map, key, value } => {
            out.push((*map).clone());
            out.push(Place::Local(*key));
            out.push(Place::Local(*value));
        }
        Rvalue::MapGet { map, key } | Rvalue::MapRemove { map, key } => {
            out.push((*map).clone());
            out.push(Place::Local(*key));
        }
        Rvalue::VecSlice { vec } => out.push((*vec).clone()),
        Rvalue::VecSort { vec, .. } => out.push((*vec).clone()),
        Rvalue::StrPushChar { string, ch } => {
            out.push((*string).clone());
            out.push(Place::Local(*ch));
        }
        Rvalue::StrPushStr { string, src } => {
            out.push((*string).clone());
            out.push(Place::Local(*src));
        }
        Rvalue::StrChars { string } | Rvalue::StrBytes { string } | Rvalue::StrTrim { string } => {
            out.push((*string).clone());
        }
        Rvalue::StrSplit { string, sep } => {
            out.push((*string).clone());
            out.push(Place::Local(*sep));
        }
        Rvalue::StrFind { string, needle } => {
            out.push((*string).clone());
            out.push(Place::Local(*needle));
        }
        Rvalue::StrReplace { string, from, to } => {
            out.push((*string).clone());
            out.push(Place::Local(*from));
            out.push(Place::Local(*to));
        }
        Rvalue::StrFromBytes { src } => out.push(Place::Local(*src)),
        Rvalue::StrAsStr { string } => out.push((*string).clone()),
        Rvalue::ArenaNew | Rvalue::Const(_) => {}
    }
    out
}

/// Places a value moves out of when evaluated (Use and call arguments
/// whose parameter types are not Copy).
fn collect_moves(program: &Program, func: &Function, value: &Rvalue, out: &mut Vec<Place>) {
    match value {
        Rvalue::Use(local) | Rvalue::BoxCast { operand: local, .. } => {
            out.push(Place::Local(*local))
        }
        Rvalue::Field { place, index } => out.push(Place::Field(Box::new(place.clone()), *index)),
        Rvalue::Index { place, index } => out.push(Place::Index(Box::new(place.clone()), *index)),
        Rvalue::Deref(place) => {
            // Dereferencing a reference local copies through the loan;
            // it does not move the root (match ergonomics relies on
            // this for its deref test copy).
            let through_ref = matches!(place, Place::Local(id) if matches!(func.local_ty(*id), MirTy::Ref { .. }));
            if !through_ref {
                out.push(Place::Deref(Box::new(place.clone())));
            }
        }
        Rvalue::Call { callee, args, .. } => {
            if let Callee::Fn(index) = callee
                && let Some(callee_func) = program.functions.get(*index)
            {
                for (arg, param) in args.iter().zip(callee_func.params.iter()) {
                    // Reference parameters reborrow: passing an existing
                    // `&mut` (e.g. `self` to another `&mut self` method)
                    // does not move the caller's reference.
                    if !is_copy(&param.ty) && !matches!(param.ty, MirTy::Ref { .. }) {
                        out.push(Place::Local(*arg));
                    }
                }
            }
        }
        _ => {}
    }
}

fn stmt_read_locals(stmt: &Stmt) -> Vec<LocalId> {
    match stmt {
        Stmt::Assign { value, .. } => rvalue_read_locals(value),
        Stmt::Drop { place, .. } => vec![place.root()],
        Stmt::FreeArena { local, .. } => vec![*local],
        Stmt::ContractCheck { cond, .. } | Stmt::Assume { cond, .. } => vec![*cond],
        Stmt::Nop { .. } => Vec::new(),
    }
}

fn rvalue_read_locals(value: &Rvalue) -> Vec<LocalId> {
    read_places(value)
        .iter()
        .map(|place| place.root())
        .collect()
}

fn terminator_read_locals(term: &Terminator) -> Vec<LocalId> {
    match term {
        Terminator::Return(Some(local)) => vec![*local],
        Terminator::Switch { value, .. } => vec![*value],
        _ => Vec::new(),
    }
}
