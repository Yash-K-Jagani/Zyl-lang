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
        let mut checker = FunctionChecker {
            program,
            func,
            diagnostics: &mut diagnostics,
        };
        checker.check_moves();
        checker.check_loans();
    }
    diagnostics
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
            Place::Deref(base) => self.place_ty(base).deref_ref().clone(),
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
        let mut in_states: HashMap<BlockId, State> = HashMap::new();
        let mut out_states: HashMap<BlockId, State> = HashMap::new();
        for block in &self.func.blocks {
            in_states.insert(block.id, init_state(self));
            out_states.insert(block.id, init_state(self));
        }
        // Entry block starts from params initialized.
        in_states.insert(self.func.entry, init_state(self));

        // Reverse postorder-ish iteration to a fixpoint (bounded).
        let order: Vec<BlockId> = self.func.blocks.iter().map(|b| b.id).collect();
        for _round in 0..64 {
            let mut changed = false;
            for block_id in &order {
                let block = self.func.block(*block_id);
                // Join predecessors.
                let mut joined: Option<State> = None;
                for pred in &self.func.blocks {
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
        collect_moves(self.program, value, &mut moved);
        for place in &moved {
            let ty = self.place_ty(place);
            if !is_copy(&ty) {
                // Moves are tracked at the root so a partial move of a
                // non-`Copy` field invalidates the whole value (the
                // conservative rule this checker uses).
                state.insert(Place::Local(place.root()), Status::Moved(*span));
            }
        }
        // The destination becomes initialized.
        state.insert(place.clone(), Status::Init);
        if let Place::Local(id) = place {
            // Fresh binding of a whole local re-initializes its fields.
            state.retain(|key, _| match key {
                Place::Local(other) => *other != *id,
                Place::Field(base, _) | Place::Index(base, _) | Place::Deref(base) => {
                    base.root() != *id
                }
            });
            state.insert(Place::Local(*id), Status::Init);
        }
    }

    fn check_read(&mut self, state: &State, place: &Place, span: Span, report: bool) {
        if !report {
            return;
        }
        let root_status = state.get(&Place::Local(place.root())).copied();
        let status = state.get(place).copied().or(root_status);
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
            // Move out of borrowed content.
            if let Rvalue::Use(src) = value {
                let src_ty = self.func.local_ty(*src);
                if !is_copy(&src_ty) {
                    for loan in &loans {
                        if loan.root == *src && loan.from <= index && index <= loan.to {
                            let name = self.local_name(*src);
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
                            break;
                        }
                    }
                }
            }
        }

        // Returning a borrow of an owned local.
        let param_locals: HashSet<LocalId> = self.func.params.iter().map(|p| p.local).collect();
        for block in &self.func.blocks {
            if let Some(Terminator::Return(Some(local))) = &block.terminator
                && let Some((root, loan_span)) = ref_origin.get(local)
                && !param_locals.contains(root)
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
            }
        }
    }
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
        Rvalue::Field { place, .. } => out.push(place.clone()),
        Rvalue::Index { place, index } => {
            out.push(place.clone());
            out.push(Place::Local(*index));
        }
        Rvalue::Len(place) => out.push(place.clone()),
        Rvalue::MakeSlice { place, .. } => out.push(place.clone()),
        Rvalue::EnumTag(local) => out.push(Place::Local(*local)),
        Rvalue::EnumPayload { value, .. } => out.push(Place::Local(*value)),
        Rvalue::Call { args, .. } => {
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
        Rvalue::Const(_) => {}
    }
    out
}

/// Places a value moves out of when evaluated (Use and call arguments
/// whose parameter types are not Copy).
fn collect_moves(program: &Program, value: &Rvalue, out: &mut Vec<Place>) {
    match value {
        Rvalue::Use(local) | Rvalue::BoxCast { operand: local, .. } => {
            out.push(Place::Local(*local))
        }
        Rvalue::Field { place, index } => out.push(Place::Field(Box::new(place.clone()), *index)),
        Rvalue::Index { place, index } => out.push(Place::Index(Box::new(place.clone()), *index)),
        Rvalue::Deref(place) => out.push(Place::Deref(Box::new(place.clone()))),
        Rvalue::Call { callee, args, .. } => {
            if let Callee::Fn(index) = callee
                && let Some(callee_func) = program.functions.get(*index)
            {
                for (arg, param) in args.iter().zip(callee_func.params.iter()) {
                    if !is_copy(&param.ty) {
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
