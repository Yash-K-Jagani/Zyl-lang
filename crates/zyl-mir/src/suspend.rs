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
        Rvalue::EnumPayload { value, .. } => {
            out.insert(*value);
        }
        Rvalue::ArenaNew | Rvalue::Const(_) => {}
    }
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
