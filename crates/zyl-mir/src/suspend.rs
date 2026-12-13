//! Suspend-point analysis for async stage 2 (analysis only — see
//! `docs/plans/2026-12-13-async-stage2-poll-executor.md`).
//!
//! For every synthetic async closure function (symbols containing
//! `.$async`), find its suspend-capable statements (`ThreadJoin`,
//! `SleepMs`, `ChanRecv`) and the locals live across each one —
//! the locals a poll state machine must park in its state struct
//! at that point. Also reports which env captures (`ClosureCap`
//! indices) the body reads. No transform yet: results are
//! consumed by tests only, so precision is measurable before the
//! analysis is trusted with execution.

use std::collections::HashSet;

use crate::{BlockId, Callee, LocalId, Place, Program, Rvalue, Stmt, Terminator};

/// What kind of operation suspends at a site.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuspendKind {
    /// `.await` (`ThreadJoin`): nested async completion.
    AwaitJoin,
    /// `std::thread::sleep_ms`.
    Sleep,
    /// Channel receive.
    ChanRecv,
}

/// One suspend-capable statement and the locals live across it
/// (live-in at the statement: values the state struct must hold
/// when the task suspends there, including the suspend's own
/// operands).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SuspendSite {
    pub block: BlockId,
    pub stmt: usize,
    pub kind: SuspendKind,
    pub live_across: Vec<LocalId>,
}

/// Suspend facts for one async closure function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AsyncSuspends {
    /// Index into `Program::functions`.
    pub func: usize,
    pub sites: Vec<SuspendSite>,
    /// Env capture slots read via `ClosureCap` (0-based:
    /// `index - 1`), sorted and deduplicated.
    pub captures: Vec<usize>,
}

/// Run suspend analysis over every async closure function in the
/// program. Plain functions yield no entry.
pub fn analyze_suspends(program: &Program) -> Vec<AsyncSuspends> {
    let mut out = Vec::new();
    for (index, func) in program.functions.iter().enumerate() {
        if !func.symbol.contains(".$async") || func.blocks.is_empty() {
            continue;
        }
        out.push(analyze_func(index, func));
    }
    out
}

fn analyze_func(index: usize, func: &crate::Function) -> AsyncSuspends {
    let (_live_in, live_out) = liveness(func);
    let mut sites = Vec::new();
    let mut captures = HashSet::new();
    for block in &func.blocks {
        // Walk backward from live_out(block); at a suspending
        // statement, live-in is its operands plus the live-after
        // set minus its destination.
        let mut live: HashSet<LocalId> = live_out[block.id.0 as usize].clone();
        for (i, stmt) in block.stmts.iter().enumerate().rev() {
            let (uses, defs) = stmt_use_def(stmt);
            if let Some(kind) = suspend_kind(stmt) {
                // Live-in at the suspending statement: its own
                // operands plus everything live after it, minus
                // the local it defines.
                let mut across = live.clone();
                for u in &uses {
                    across.insert(*u);
                }
                for d in &defs {
                    across.remove(d);
                }
                let mut across: Vec<LocalId> = across.into_iter().collect();
                across.sort_unstable();
                sites.push(SuspendSite {
                    block: block.id,
                    stmt: i,
                    kind,
                    live_across: across,
                });
            }
            for d in &defs {
                live.remove(d);
            }
            live.extend(uses);
        }
        for stmt in &block.stmts {
            collect_captures(stmt, &mut captures);
        }
    }
    let mut captures: Vec<usize> = captures.into_iter().collect();
    captures.sort_unstable();
    AsyncSuspends {
        func: index,
        sites,
        captures,
    }
}

fn suspend_kind(stmt: &Stmt) -> Option<SuspendKind> {
    if let Stmt::Assign { value, .. } = stmt {
        return match value {
            Rvalue::ThreadJoin { .. } => Some(SuspendKind::AwaitJoin),
            Rvalue::SleepMs { .. } => Some(SuspendKind::Sleep),
            Rvalue::ChanRecv { .. } => Some(SuspendKind::ChanRecv),
            _ => None,
        };
    }
    None
}

fn successors_of(term: &Terminator) -> Vec<(BlockId, ())> {
    match term {
        Terminator::Goto(t) => vec![(*t, ())],
        Terminator::Switch { cases, default, .. } => cases
            .iter()
            .map(|(_, t)| (*t, ()))
            .chain(std::iter::once((*default, ())))
            .collect(),
        _ => Vec::new(),
    }
}

/// Backward liveness: `(live_in, live_out)` per block.
fn liveness(func: &crate::Function) -> (Vec<HashSet<LocalId>>, Vec<HashSet<LocalId>>) {
    let mut live_in: Vec<HashSet<LocalId>> = vec![HashSet::new(); func.blocks.len()];
    let mut live_out: Vec<HashSet<LocalId>> = vec![HashSet::new(); func.blocks.len()];
    for _ in 0..10_000 {
        let mut changed = false;
        for block in func.blocks.iter().rev() {
            let id = block.id.0 as usize;
            let mut out = HashSet::new();
            if let Some(term) = &block.terminator {
                for (succ, _) in successors_of(term) {
                    out.extend(live_in[succ.0 as usize].iter().copied());
                }
                match term {
                    Terminator::Switch { value, .. } => {
                        out.insert(*value);
                    }
                    Terminator::Return(Some(local)) => {
                        out.insert(*local);
                    }
                    _ => {}
                }
            }
            let mut live = out.clone();
            for stmt in block.stmts.iter().rev() {
                let (uses, defs) = stmt_use_def(stmt);
                for d in &defs {
                    live.remove(d);
                }
                live.extend(uses);
            }
            if live != live_in[id] || out != live_out[id] {
                live_in[id] = live;
                live_out[id] = out;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    (live_in, live_out)
}

/// (uses, defs) of one statement at local granularity. A plain
/// `Place::Local` assignment defines; compound places use (and
/// keep live) their root.
fn stmt_use_def(stmt: &Stmt) -> (HashSet<LocalId>, HashSet<LocalId>) {
    let mut uses = HashSet::new();
    let mut defs = HashSet::new();
    match stmt {
        Stmt::Assign { place, value, .. } => {
            rvalue_uses(value, &mut uses);
            match place {
                Place::Local(id) => {
                    defs.insert(*id);
                }
                other => {
                    uses.insert(other.root());
                }
            }
        }
        Stmt::Drop { place, .. } => {
            uses.insert(place.root());
        }
        Stmt::FreeArena { local, .. } => {
            uses.insert(*local);
        }
        Stmt::ContractCheck { cond, .. } | Stmt::Assume { cond, .. } => {
            uses.insert(*cond);
        }
        Stmt::Nop { .. } => {}
    }
    (uses, defs)
}

fn place_uses(place: &Place, out: &mut HashSet<LocalId>) {
    out.insert(place.root());
    match place {
        Place::Index(base, index) => {
            out.insert(*index);
            place_uses(base, out);
        }
        Place::Field(base, _) | Place::Deref(base) | Place::EnumPayload(base, _, _) => {
            place_uses(base, out);
        }
        Place::Local(_) => {}
    }
}

/// Every local an rvalue reads (roots of places, index locals,
/// plain locals). Mirrors the borrow checker's `read_places`.
fn rvalue_uses(value: &Rvalue, out: &mut HashSet<LocalId>) {
    match value {
        Rvalue::Use(local) | Rvalue::EnumTag(local) | Rvalue::ClosureCap { obj: local, .. } => {
            out.insert(*local);
        }
        Rvalue::Binary { lhs, rhs, .. } => {
            out.insert(*lhs);
            out.insert(*rhs);
        }
        Rvalue::Unary { operand, .. } | Rvalue::Cast { operand, .. } => {
            out.insert(*operand);
        }
        Rvalue::Ref { place, .. }
        | Rvalue::Deref(place)
        | Rvalue::Field { place, .. }
        | Rvalue::Len(place)
        | Rvalue::MakeSlice { place, .. } => place_uses(place, out),
        Rvalue::Index { place, index } => {
            place_uses(place, out);
            out.insert(*index);
        }
        Rvalue::Call { callee, args, .. } => {
            if let Callee::Local(local) = callee {
                out.insert(*local);
            }
            out.extend(args.iter().copied());
        }
        Rvalue::DynCast { operand, .. } | Rvalue::BoxCast { operand, .. } => {
            out.insert(*operand);
        }
        Rvalue::CallDyn { recv, args, .. } => {
            out.insert(*recv);
            out.extend(args.iter().copied());
        }
        Rvalue::Tuple(elems) | Rvalue::Array(elems) => {
            out.extend(elems.iter().copied());
        }
        Rvalue::Struct { fields, .. } | Rvalue::Variant { fields, .. } => {
            out.extend(fields.iter().copied())
        }
        Rvalue::Range { start, end, .. } => {
            out.insert(*start);
            out.insert(*end);
        }
        Rvalue::ArenaAlloc { arena, value } => {
            out.insert(*arena);
            out.insert(*value);
        }
        Rvalue::VecNew { .. } | Rvalue::EnvArgs => {}
        Rvalue::VecPush { vec, value } | Rvalue::ArenaVecPush { vec, value } => {
            place_uses(vec, out);
            out.insert(*value);
        }
        Rvalue::VecPop { vec } | Rvalue::ArenaVecPop { vec } | Rvalue::VecSlice { vec } => {
            place_uses(vec, out)
        }
        Rvalue::VecWithLen { vec, len, .. } | Rvalue::ArenaVecWithLen { vec, len, .. } => {
            place_uses(vec, out);
            out.insert(*len);
        }
        Rvalue::VecGet { vec, index } | Rvalue::ArenaVecGet { vec, index } => {
            place_uses(vec, out);
            out.insert(*index);
        }
        Rvalue::ArenaVecNew { arena, .. } => {
            out.insert(*arena);
        }
        Rvalue::EnvVar { name } => {
            out.insert(*name);
        }
        Rvalue::VecExtend { vec, src } => {
            place_uses(vec, out);
            out.insert(*src);
        }
        Rvalue::MapNew { .. } | Rvalue::SizeOf { .. } | Rvalue::AlignOf { .. } => {}
        Rvalue::ToString { value } => {
            out.insert(*value);
        }
        Rvalue::MakeClosure { captures, .. } => {
            out.extend(captures.iter().copied());
        }
        Rvalue::VecMap { vec, closure }
        | Rvalue::VecFilter { vec, closure }
        | Rvalue::VecSortBy { vec, closure } => {
            place_uses(vec, out);
            out.insert(*closure);
        }
        Rvalue::VecFold { vec, closure, init } => {
            place_uses(vec, out);
            out.insert(*closure);
            out.insert(*init);
        }
        Rvalue::SyncNew { value }
        | Rvalue::AtomicNew { value }
        | Rvalue::ThreadSpawn { closure: value, .. }
        | Rvalue::RcNew { value } => {
            out.insert(*value);
        }
        Rvalue::SyncLock { place, .. }
        | Rvalue::GuardData { place }
        | Rvalue::GuardUnlock { place, .. }
        | Rvalue::ChanRecv { receiver: place }
        | Rvalue::ChanClose { place }
        | Rvalue::ThreadJoin { handle: place }
        | Rvalue::NurseryJoinAll { nursery: place }
        | Rvalue::NurseryCancel { nursery: place }
        | Rvalue::NurseryIsCancelled { nursery: place }
        | Rvalue::RcClone { place }
        | Rvalue::RcData { place }
        | Rvalue::RcRelease { place } => place_uses(place, out),
        Rvalue::AtomicLoad { place, ordering } => {
            place_uses(place, out);
            out.insert(*ordering);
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
            place_uses(place, out);
            out.insert(*value);
            out.insert(*ordering);
        }
        Rvalue::AtomicCompareExchange {
            place,
            expected,
            value,
            ordering,
        } => {
            place_uses(place, out);
            out.insert(*expected);
            out.insert(*value);
            out.insert(*ordering);
        }
        Rvalue::ChanNew { capacity, .. } => {
            out.insert(*capacity);
        }
        Rvalue::ChanSend { sender, value } => {
            place_uses(sender, out);
            out.insert(*value);
        }
        Rvalue::NurseryNew { .. } => {}
        Rvalue::NurserySpawn {
            nursery, closure, ..
        } => {
            place_uses(nursery, out);
            out.insert(*closure);
        }
        Rvalue::SleepMs { ms } => {
            out.insert(*ms);
        }
        Rvalue::MapInsert { map, key, value } => {
            place_uses(map, out);
            out.insert(*key);
            out.insert(*value);
        }
        Rvalue::MapGet { map, key } | Rvalue::MapRemove { map, key } => {
            place_uses(map, out);
            out.insert(*key);
        }
        Rvalue::VecSort { vec, .. } => place_uses(vec, out),
        Rvalue::StrPushChar { string, ch } => {
            place_uses(string, out);
            out.insert(*ch);
        }
        Rvalue::StrPushStr { string, src } => {
            place_uses(string, out);
            out.insert(*src);
        }
        Rvalue::StrChars { string } | Rvalue::StrBytes { string } | Rvalue::StrTrim { string } => {
            place_uses(string, out)
        }
        Rvalue::StrSplit { string, sep } => {
            place_uses(string, out);
            out.insert(*sep);
        }
        Rvalue::StrFind { string, needle } => {
            place_uses(string, out);
            out.insert(*needle);
        }
        Rvalue::StrReplace { string, from, to } => {
            place_uses(string, out);
            out.insert(*from);
            out.insert(*to);
        }
        Rvalue::StrFromBytes { src } => {
            out.insert(*src);
        }
        Rvalue::StrAsStr { string } => place_uses(string, out),
        Rvalue::TryJoin { handle } => place_uses(handle, out),
        Rvalue::TryRecv { receiver } => place_uses(receiver, out),
        Rvalue::NowMs => {}
        Rvalue::EnumPayload { value, .. } => {
            out.insert(*value);
        }
        Rvalue::ArenaNew | Rvalue::Const(_) => {}
    }
}

/// Rewrite every async closure function with suspend sites into a
/// poll state machine (stage 2a-ii; interp-only by construction —
/// the driver applies this to the interpreter's program copy, so
/// codegen never sees the `TryJoin`/`TryRecv`/`NowMs` probes).
///
/// Per transformed function `F` (symbol gains a `#poll` suffix):
/// a fresh state ADT holds captures, discriminant, result slot,
/// sleep deadline, and the union of cross-suspend live locals.
/// Blocks split at suspend statements into pieces; a check block
/// (loads operands, `Try*` probe, switch) guards each suspend
/// segment; not-ready stores live locals + discriminant and
/// returns 0 (Pending); the original `Return` stores the result
/// and returns 1 (Ready). `ClosureCap` reads become state field
/// reads. Poll metadata lands in `Program::poll_infos`.
pub fn poll_transform(program: &Program) -> Program {
    let mut program = program.clone();
    let analyses = analyze_suspends(&program);
    for entry in analyses {
        if !entry.sites.is_empty() {
            transform_func(&mut program, &entry);
        }
    }
    program
}

fn transform_func(program: &mut crate::Program, entry: &AsyncSuspends) {
    use std::collections::HashMap;

    use crate::{
        AdtDef, AdtKind, BasicBlock, BinOp, Constant, FieldDef, LocalDef, MirTy, PollInfo,
    };
    use zyl_sema::ty::AdtId;

    let func_index = entry.func;
    let mut func = program.functions[func_index].clone();
    let span = func.span;
    let param0 = func.params.first().map(|p| p.local).unwrap_or(LocalId(0));

    // Capture slots and their temp locals, from ClosureCap assigns.
    let mut cap_ty: HashMap<usize, MirTy> = HashMap::new();
    let mut cap_temp: HashMap<LocalId, usize> = HashMap::new();
    let mut capture_count = 0usize;
    for block in &func.blocks {
        for stmt in &block.stmts {
            if let Stmt::Assign {
                place: Place::Local(dest),
                value: Rvalue::ClosureCap { index, .. },
                ..
            } = stmt
                && *index >= 1
            {
                cap_temp.insert(*dest, index - 1);
                cap_ty
                    .entry(index - 1)
                    .or_insert_with(|| func.local_ty(*dest));
                capture_count = capture_count.max(*index);
            }
        }
    }

    // State layout: captures, disc, result, deadline, live locals.
    let state_id = AdtId(program.adts.len() as u32);
    let disc_field = capture_count;
    let result_field = capture_count + 1;
    let deadline_field = capture_count + 2;
    let mut live_set: std::collections::BTreeSet<LocalId> = std::collections::BTreeSet::new();
    for site in &entry.sites {
        for local in &site.live_across {
            if *local != param0 && !cap_temp.contains_key(local) {
                live_set.insert(*local);
            }
        }
    }
    let live_locals: Vec<LocalId> = live_set.iter().copied().collect();
    let live_field: HashMap<LocalId, usize> = live_locals
        .iter()
        .enumerate()
        .map(|(i, l)| (*l, deadline_field + 1 + i))
        .collect();

    let mut fields: Vec<FieldDef> = (0..capture_count)
        .map(|slot| FieldDef {
            name: format!("cap{slot}"),
            ty: cap_ty.get(&slot).cloned().unwrap_or(MirTy::Int),
            payload: None,
        })
        .collect();
    fields.push(FieldDef {
        name: "disc".to_string(),
        ty: MirTy::Int,
        payload: None,
    });
    fields.push(FieldDef {
        name: "result".to_string(),
        ty: func.ret.clone(),
        payload: None,
    });
    fields.push(FieldDef {
        name: "deadline".to_string(),
        ty: MirTy::Int,
        payload: None,
    });
    for local in &live_locals {
        fields.push(FieldDef {
            name: format!("l{}", local.0),
            ty: func.local_ty(*local),
            payload: None,
        });
    }
    let adt_name = format!("$pollstate{func_index}");
    program.adts.push(AdtDef {
        id: state_id,
        name: adt_name.clone(),
        module_path: Vec::new(),
        kind: AdtKind::Struct,
        generic_params: 0,
        prelude: false,
        fields,
        variants: Vec::new(),
    });
    program.poll_infos.insert(
        func_index,
        PollInfo {
            state_adt: state_id,
            disc_field,
            result_field,
            deadline_field,
            captures: capture_count,
        },
    );

    // Fresh temps.
    let new_local = |func: &mut crate::Function, ty: MirTy| -> LocalId {
        let id = LocalId(func.locals.len() as u32);
        func.locals.push(LocalDef {
            id,
            name: String::new(),
            ty,
            mutable: true,
            span,
        });
        id
    };
    let disc_tmp = new_local(&mut func, MirTy::Int);
    let ready_tmp = new_local(&mut func, MirTy::Bool);
    let now_tmp = new_local(&mut func, MirTy::Int);
    let dl_tmp = new_local(&mut func, MirTy::Int);
    let sum_tmp = new_local(&mut func, MirTy::Int);
    let const0 = new_local(&mut func, MirTy::Int);
    let const1 = new_local(&mut func, MirTy::Int);

    // The state parameter is a reference: poll fns mutate the heap
    // state in place across calls (a by-value aggregate param
    // would copy it and lose every store).
    let state_ty = MirTy::Ref {
        mutable: true,
        inner: Box::new(MirTy::Adt {
            id: state_id,
            name: adt_name,
            args: Vec::new(),
        }),
    };
    if let Some(p) = func.params.first_mut() {
        p.ty = state_ty.clone();
    }
    if let Some(def) = func.locals.get_mut(param0.0 as usize) {
        def.ty = state_ty;
    }

    let site_at: HashMap<(u32, usize), &SuspendSite> = entry
        .sites
        .iter()
        .map(|s| ((s.block.0, s.stmt), s))
        .collect();
    let site_ordinal: HashMap<(u32, usize), usize> = entry
        .sites
        .iter()
        .enumerate()
        .map(|(i, s)| ((s.block.0, s.stmt), i))
        .collect();

    let field_place = |index: usize| Place::Field(Box::new(Place::Local(param0)), index);
    let load_stmt = |local: LocalId, span: zyl_common::Span| -> Stmt {
        let index = if let Some(slot) = cap_temp.get(&local) {
            *slot
        } else {
            live_field[&local]
        };
        Stmt::Assign {
            place: Place::Local(local),
            value: Rvalue::Field {
                place: Place::Local(param0),
                index,
            },
            span,
        }
    };
    let loads_for = |site: &SuspendSite| -> Vec<Stmt> {
        site.live_across
            .iter()
            .filter(|l| **l != param0)
            .map(|l| load_stmt(*l, span))
            .collect()
    };
    let const_int = |value: u128| {
        Rvalue::Const(Constant::Int {
            value,
            ty: MirTy::Int,
        })
    };
    let rewrite_stmt = |stmt: &Stmt| -> Stmt {
        match stmt {
            Stmt::Assign {
                place,
                value: Rvalue::ClosureCap { index, .. },
                span: s,
            } => Stmt::Assign {
                place: place.clone(),
                value: Rvalue::Field {
                    place: Place::Local(param0),
                    index: index - 1,
                },
                span: *s,
            },
            other => other.clone(),
        }
    };
    let stmt_span = |stmt: &Stmt| -> zyl_common::Span {
        match stmt {
            Stmt::Assign { span, .. }
            | Stmt::Drop { span, .. }
            | Stmt::FreeArena { span, .. }
            | Stmt::ContractCheck { span, .. }
            | Stmt::Assume { span, .. }
            | Stmt::Nop { span } => *span,
        }
    };

    let orig_blocks = func.blocks.clone();
    let orig_entry_pos = func.entry.0 as usize;
    let mut new_blocks: Vec<BasicBlock> = Vec::new();
    let alloc = |blocks: &mut Vec<BasicBlock>| -> BlockId {
        let id = BlockId(blocks.len() as u32);
        blocks.push(BasicBlock {
            id,
            stmts: Vec::new(),
            terminator: None,
        });
        id
    };

    struct SiteBlocks {
        check: BlockId,
        first: BlockId,
        setdl: Option<BlockId>,
        chk: Option<BlockId>,
        seg: BlockId,
        store: BlockId,
    }
    let dispatch = alloc(&mut new_blocks);
    let mut piece_of: HashMap<usize, Vec<BlockId>> = HashMap::new();
    let mut site_blocks: HashMap<usize, SiteBlocks> = HashMap::new();
    for (bpos, block) in orig_blocks.iter().enumerate() {
        let mut pieces = Vec::new();
        for (i, stmt) in block.stmts.iter().enumerate() {
            let Some(site) = site_at.get(&(block.id.0, i)) else {
                continue;
            };
            let ordinal = site_ordinal[&(block.id.0, i)];
            let check = alloc(&mut new_blocks);
            let first = alloc(&mut new_blocks);
            let (setdl, chk) = if site.kind == SuspendKind::Sleep {
                (Some(alloc(&mut new_blocks)), Some(alloc(&mut new_blocks)))
            } else {
                (None, None)
            };
            let seg = alloc(&mut new_blocks);
            let store = alloc(&mut new_blocks);
            site_blocks.insert(
                ordinal,
                SiteBlocks {
                    check,
                    first,
                    setdl,
                    chk,
                    seg,
                    store,
                },
            );
            let _ = stmt;
        }
        for _ in 0..=block
            .stmts
            .iter()
            .enumerate()
            .filter(|(i, _)| site_at.contains_key(&(block.id.0, *i)))
            .count()
        {
            pieces.push(alloc(&mut new_blocks));
        }
        piece_of.insert(bpos, pieces);
    }

    // Fill pieces, segment blocks, check blocks, stores.
    for (bpos, block) in orig_blocks.iter().enumerate() {
        let suspend_idxs: Vec<usize> = block
            .stmts
            .iter()
            .enumerate()
            .filter(|(i, _)| site_at.contains_key(&(block.id.0, *i)))
            .map(|(i, _)| i)
            .collect();
        let pieces = &piece_of[&bpos];
        for (pi, piece_id) in pieces.iter().enumerate() {
            let start = if pi == 0 { 0 } else { suspend_idxs[pi - 1] + 1 };
            let end = if pi < suspend_idxs.len() {
                suspend_idxs[pi]
            } else {
                block.stmts.len()
            };
            // No loads at piece starts: on first pass the locals
            // are fresh in-frame; on resume the check block loaded
            // them before the segment ran.
            let stmts: Vec<Stmt> = block.stmts[start..end].iter().map(rewrite_stmt).collect();
            let mut stmts = stmts;
            let terminator = if pi < suspend_idxs.len() {
                let ordinal = site_ordinal[&(block.id.0, suspend_idxs[pi])];
                Some(Terminator::Goto(site_blocks[&ordinal].first))
            } else {
                match &block.terminator {
                    Some(Terminator::Return(Some(local))) => {
                        stmts.push(Stmt::Assign {
                            place: field_place(result_field),
                            value: Rvalue::Use(*local),
                            span,
                        });
                        Some(Terminator::Return(Some(const1)))
                    }
                    Some(Terminator::Return(None)) => {
                        stmts.push(Stmt::Assign {
                            place: field_place(result_field),
                            value: Rvalue::Const(Constant::Unit),
                            span,
                        });
                        Some(Terminator::Return(Some(const1)))
                    }
                    Some(Terminator::Goto(target)) => {
                        Some(Terminator::Goto(piece_of[&(target.0 as usize)][0]))
                    }
                    Some(Terminator::Switch {
                        value,
                        cases,
                        default,
                    }) => Some(Terminator::Switch {
                        value: *value,
                        cases: cases
                            .iter()
                            .map(|(case, t)| (*case, piece_of[&(t.0 as usize)][0]))
                            .collect(),
                        default: piece_of[&(default.0 as usize)][0],
                    }),
                    Some(Terminator::Unreachable) | None => Some(Terminator::Unreachable),
                }
            };
            new_blocks[piece_id.0 as usize].stmts = stmts;
            new_blocks[piece_id.0 as usize].terminator = terminator;
        }
        for &si in &suspend_idxs {
            let ordinal = site_ordinal[&(block.id.0, si)];
            let site = site_at[&(block.id.0, si)];
            let sb = &site_blocks[&ordinal];
            let orig_stmt = &block.stmts[si];
            let sspan = stmt_span(orig_stmt);
            // Segment block: the original suspend statement, then
            // fall through to the next piece.
            let piece_next = {
                let k = suspend_idxs.iter().position(|&x| x == si).unwrap();
                pieces[k + 1]
            };
            // Sleep segments execute only past the deadline, so the
            // sleep itself is already satisfied: unit constant.
            let seg_stmt = if site.kind == SuspendKind::Sleep {
                match orig_stmt {
                    Stmt::Assign { place, span: s, .. } => Stmt::Assign {
                        place: place.clone(),
                        value: Rvalue::Const(Constant::Unit),
                        span: *s,
                    },
                    other => rewrite_stmt(other),
                }
            } else {
                rewrite_stmt(orig_stmt)
            };
            new_blocks[sb.seg.0 as usize].stmts = vec![seg_stmt];
            new_blocks[sb.seg.0 as usize].terminator = Some(Terminator::Goto(piece_next));
            // Store block: park live locals + discriminant, return 0.
            let mut store_stmts: Vec<Stmt> = site
                .live_across
                .iter()
                .filter(|l| **l != param0 && !cap_temp.contains_key(l))
                .map(|l| Stmt::Assign {
                    place: field_place(live_field[l]),
                    value: Rvalue::Use(*l),
                    span: sspan,
                })
                .collect();
            store_stmts.push(Stmt::Assign {
                place: field_place(disc_field),
                value: const_int((ordinal + 1) as u128),
                span: sspan,
            });
            new_blocks[sb.store.0 as usize].stmts = store_stmts;
            new_blocks[sb.store.0 as usize].terminator = Some(Terminator::Return(Some(const0)));
            // Check block(s).
            match site.kind {
                SuspendKind::Sleep => {
                    let ms_local = match orig_stmt {
                        Stmt::Assign {
                            value: Rvalue::SleepMs { ms },
                            ..
                        } => *ms,
                        _ => unreachable!(),
                    };
                    let mut stmts = loads_for(site);
                    stmts.push(Stmt::Assign {
                        place: Place::Local(dl_tmp),
                        value: Rvalue::Field {
                            place: Place::Local(param0),
                            index: deadline_field,
                        },
                        span: sspan,
                    });
                    new_blocks[sb.check.0 as usize].stmts = stmts;
                    new_blocks[sb.check.0 as usize].terminator = Some(Terminator::Switch {
                        value: dl_tmp,
                        cases: vec![(0, sb.setdl.unwrap())],
                        default: sb.chk.unwrap(),
                    });
                    // First-entry probe: same deadline switch, no loads
                    // (locals are fresh in-frame on first pass).
                    new_blocks[sb.first.0 as usize].stmts = vec![Stmt::Assign {
                        place: Place::Local(dl_tmp),
                        value: Rvalue::Field {
                            place: Place::Local(param0),
                            index: deadline_field,
                        },
                        span: sspan,
                    }];
                    new_blocks[sb.first.0 as usize].terminator = Some(Terminator::Switch {
                        value: dl_tmp,
                        cases: vec![(0, sb.setdl.unwrap())],
                        default: sb.chk.unwrap(),
                    });
                    new_blocks[sb.setdl.unwrap().0 as usize].stmts = vec![
                        Stmt::Assign {
                            place: Place::Local(now_tmp),
                            value: Rvalue::NowMs,
                            span: sspan,
                        },
                        Stmt::Assign {
                            place: Place::Local(sum_tmp),
                            value: Rvalue::Binary {
                                op: BinOp::Add,
                                lhs: now_tmp,
                                rhs: ms_local,
                                checked: false,
                                ty: MirTy::Int,
                            },
                            span: sspan,
                        },
                        Stmt::Assign {
                            place: field_place(deadline_field),
                            value: Rvalue::Use(sum_tmp),
                            span: sspan,
                        },
                    ];
                    new_blocks[sb.setdl.unwrap().0 as usize].terminator =
                        Some(Terminator::Goto(sb.store));
                    new_blocks[sb.chk.unwrap().0 as usize].stmts = vec![
                        Stmt::Assign {
                            place: Place::Local(now_tmp),
                            value: Rvalue::NowMs,
                            span: sspan,
                        },
                        Stmt::Assign {
                            place: Place::Local(ready_tmp),
                            value: Rvalue::Binary {
                                op: BinOp::Ge,
                                lhs: now_tmp,
                                rhs: dl_tmp,
                                checked: false,
                                ty: MirTy::Int,
                            },
                            span: sspan,
                        },
                    ];
                    new_blocks[sb.chk.unwrap().0 as usize].terminator = Some(Terminator::Switch {
                        value: ready_tmp,
                        cases: vec![(1, sb.seg)],
                        default: sb.store,
                    });
                }
                SuspendKind::AwaitJoin | SuspendKind::ChanRecv => {
                    let mut stmts = loads_for(site);
                    let probe = match orig_stmt {
                        Stmt::Assign {
                            value: Rvalue::ThreadJoin { handle },
                            ..
                        } => Rvalue::TryJoin {
                            handle: handle.clone(),
                        },
                        Stmt::Assign {
                            value: Rvalue::ChanRecv { receiver },
                            ..
                        } => Rvalue::TryRecv {
                            receiver: receiver.clone(),
                        },
                        _ => unreachable!(),
                    };
                    stmts.push(Stmt::Assign {
                        place: Place::Local(ready_tmp),
                        value: probe.clone(),
                        span: sspan,
                    });
                    new_blocks[sb.check.0 as usize].stmts = stmts;
                    new_blocks[sb.check.0 as usize].terminator = Some(Terminator::Switch {
                        value: ready_tmp,
                        cases: vec![(1, sb.seg)],
                        default: sb.store,
                    });
                    // First-entry probe: no loads (fresh locals).
                    new_blocks[sb.first.0 as usize].stmts = vec![Stmt::Assign {
                        place: Place::Local(ready_tmp),
                        value: probe,
                        span: sspan,
                    }];
                    new_blocks[sb.first.0 as usize].terminator = Some(Terminator::Switch {
                        value: ready_tmp,
                        cases: vec![(1, sb.seg)],
                        default: sb.store,
                    });
                }
            }
        }
    }

    // Const locals + dispatch entry.
    {
        let entry_piece = piece_of[&orig_entry_pos][0];
        new_blocks[dispatch.0 as usize].stmts = vec![
            Stmt::Assign {
                place: Place::Local(const0),
                value: const_int(0),
                span,
            },
            Stmt::Assign {
                place: Place::Local(const1),
                value: const_int(1),
                span,
            },
            Stmt::Assign {
                place: Place::Local(disc_tmp),
                value: Rvalue::Field {
                    place: Place::Local(param0),
                    index: disc_field,
                },
                span,
            },
        ];
        let mut cases: Vec<(i128, BlockId)> = entry
            .sites
            .iter()
            .enumerate()
            .map(|(g, _)| ((g + 1) as i128, site_blocks[&g].check))
            .collect();
        cases.insert(0, (0, entry_piece));
        new_blocks[dispatch.0 as usize].terminator = Some(Terminator::Switch {
            value: disc_tmp,
            cases,
            default: entry_piece,
        });
    }

    func.blocks = new_blocks;
    func.entry = dispatch;
    func.ret = MirTy::Int;
    func.symbol = format!("{}#poll", func.symbol);
    program.functions[func_index] = func;
}

fn collect_captures(stmt: &Stmt, out: &mut HashSet<usize>) {
    if let Stmt::Assign {
        value: Rvalue::ClosureCap { index, .. },
        ..
    } = stmt
        && *index >= 1
    {
        out.insert(index - 1);
    }
}
