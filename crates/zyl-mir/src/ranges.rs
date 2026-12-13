//! Interval range analysis over MIR — see
//! `docs/plans/2026-12-13-range-analysis.md` for the staging.
//!
//! Abstract interpretation with interval domain per local, joined at
//! merges and widened at loop heads with thresholds taken from the
//! function's constants. Branch edges refine through comparison
//! temporaries (`while i < 63` bounds `i` in the body), and emitted
//! contract checks refine the state at their statement point (loop
//! invariants, stage 4). Checked operations are elided only where
//! this analysis proves them in range, so every approximation here
//! must stay sound (over-approximate).

use std::collections::{HashMap, HashSet};

use crate::{
    BinOp, BlockId, Constant, Function, LocalId, MirTy, Place, Program, Rvalue, Stmt, Terminator,
    UnOp,
};

/// Inclusive integer interval. `lo > hi` is bottom (unreachable).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Interval {
    pub lo: i128,
    pub hi: i128,
}

impl Interval {
    pub const FULL: Interval = Interval {
        lo: i128::MIN,
        hi: i128::MAX,
    };

    pub fn single(value: i128) -> Interval {
        Interval {
            lo: value,
            hi: value,
        }
    }

    pub fn range(lo: i128, hi: i128) -> Interval {
        Interval { lo, hi }
    }

    pub fn is_bottom(&self) -> bool {
        self.lo > self.hi
    }

    /// Least upper bound (hull); bottom joins away.
    pub fn hull(&self, other: Interval) -> Interval {
        if self.is_bottom() {
            return other;
        }
        if other.is_bottom() {
            return *self;
        }
        Interval {
            lo: self.lo.min(other.lo),
            hi: self.hi.max(other.hi),
        }
    }

    /// Greatest lower bound; may become bottom.
    pub fn meet(&self, other: Interval) -> Interval {
        Interval {
            lo: self.lo.max(other.lo),
            hi: self.hi.min(other.hi),
        }
    }

    /// Clamp to a type range. A value wholly outside the range cannot
    /// occur for a well-typed local, so fall back to the full range
    /// rather than an empty meet.
    pub fn clamp(&self, range: Interval) -> Interval {
        let met = self.meet(range);
        if met.is_bottom() { range } else { met }
    }
}

/// Per-function block-entry intervals from `analyze_ranges`, plus the
/// checked-arithmetic sites the analysis proves cannot overflow
/// (`(function, block, statement)` indices into the analyzed program).
pub struct RangeFacts {
    funcs: Vec<BlockStates>,
    proven: HashSet<(usize, u32, u32)>,
}

type BlockStates = Vec<Option<Vec<Interval>>>;
type ProvenSites = HashSet<(u32, u32)>;

impl RangeFacts {
    /// Interval of `local` at entry to `block` in `program.functions[func]`.
    /// `None` when the block is unreachable.
    pub fn at(&self, func: usize, block: BlockId, local: LocalId) -> Option<Interval> {
        let states = self.funcs.get(func)?;
        let state = states.get(block.0 as usize)?.as_ref()?;
        state.get(local.0 as usize).copied()
    }
}

/// Run interval analysis over every function.
pub fn analyze_ranges(program: &Program) -> RangeFacts {
    let mut funcs = Vec::with_capacity(program.functions.len());
    let mut proven = HashSet::new();
    for (index, func) in program.functions.iter().enumerate() {
        let (states, func_proven) = analyze_func(program, func);
        funcs.push(states);
        proven.extend(
            func_proven
                .into_iter()
                .map(|(block, stmt)| (index, block, stmt)),
        );
    }
    RangeFacts { funcs, proven }
}

/// Stage-2a elision: flip `checked` off at every Binary arithmetic
/// site the analysis proves cannot overflow. Sound by construction —
/// unproven sites keep their checks and panic exactly as before.
/// Applied at the end of lowering so interpreter and codegen both
/// consume the elided program.
pub fn elide_proven_overflow(program: &mut Program) {
    let proven = analyze_ranges(program).proven;
    for (func, block, stmt) in proven {
        if let Some(stmt) = program
            .functions
            .get_mut(func)
            .and_then(|f| f.blocks.get_mut(block as usize))
            .and_then(|b| b.stmts.get_mut(stmt as usize))
            && let Stmt::Assign {
                value: Rvalue::Binary { checked, .. },
                ..
            } = stmt
        {
            *checked = false;
        }
    }
}

/// The representable range of an integral type, as i128 bounds.
/// `U128`'s top is clamped to `i128::MAX` (stage-1 limitation: no
/// elision may rely on `U128` intervals until the domain widens).
fn type_range(ty: &MirTy) -> Interval {
    match ty.deref_ref() {
        MirTy::Bool => Interval::range(0, 1),
        MirTy::I8 => Interval::range(i8::MIN as i128, i8::MAX as i128),
        MirTy::I16 => Interval::range(i16::MIN as i128, i16::MAX as i128),
        MirTy::I32 => Interval::range(i32::MIN as i128, i32::MAX as i128),
        MirTy::Int => Interval::range(i64::MIN as i128, i64::MAX as i128),
        MirTy::I128 => Interval::range(i128::MIN, i128::MAX),
        MirTy::U8 => Interval::range(0, u8::MAX as i128),
        MirTy::U16 => Interval::range(0, u16::MAX as i128),
        MirTy::U32 => Interval::range(0, u32::MAX as i128),
        MirTy::U64 => Interval::range(0, u64::MAX as i128),
        MirTy::U128 => Interval::range(0, i128::MAX),
        MirTy::Char => Interval::range(0, 0x10FFFF),
        _ => Interval::range(i64::MIN as i128, i64::MAX as i128),
    }
}

fn const_int_value(value: u128, ty: &MirTy) -> i128 {
    let bits = match ty.deref_ref() {
        MirTy::I8 | MirTy::U8 => 8,
        MirTy::I16 | MirTy::U16 => 16,
        MirTy::I32 | MirTy::U32 => 32,
        MirTy::Int | MirTy::U64 => 64,
        _ => 128,
    };
    let masked = if bits >= 128 {
        value
    } else {
        value & ((1u128 << bits) - 1)
    };
    if ty.is_signed() && bits < 128 && (masked >> (bits - 1)) & 1 == 1 {
        masked as i128 - (1i128 << bits)
    } else {
        masked as i128
    }
}

fn analyze_func(program: &Program, func: &Function) -> (BlockStates, ProvenSites) {
    // Extern/intrinsic stubs have no blocks to analyze.
    if func.blocks.is_empty() {
        return (Vec::new(), HashSet::new());
    }
    let top_state: Vec<Interval> = func
        .locals
        .iter()
        .map(|local| type_range(&local.ty))
        .collect();
    let thresholds = collect_thresholds(func);
    let loop_heads = loop_head_blocks(func);
    let taken_roots = address_taken_roots(func);

    let mut states: Vec<Option<Vec<Interval>>> = vec![None; func.blocks.len()];
    states[func.entry.0 as usize] = Some(top_state);
    // Bounded sweeps: widening guarantees termination well below this.
    for _ in 0..10_000 {
        let mut changed = false;
        for (index, block) in func.blocks.iter().enumerate() {
            let Some(in_state) = states[index].clone() else {
                continue;
            };
            let (out_state, defs, copies) =
                transfer(program, func, block, in_state, &taken_roots, None);
            for (succ, edge) in successors(block) {
                let refined = refine_edge(out_state.clone(), &defs, &copies, edge);
                let slot = &mut states[succ.0 as usize];
                match slot {
                    None => {
                        *slot = Some(refined);
                        changed = true;
                    }
                    Some(old) => {
                        let joined = if loop_heads.contains(&succ) {
                            widen(old, &refined, &thresholds, func)
                        } else {
                            hull_state(old, &refined)
                        };
                        if joined != *old {
                            *slot = Some(joined);
                            changed = true;
                        }
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    // Recording pass over converged states only: intervals grow during
    // the fixpoint, so a site proven early may be unproven at the end.
    let mut proven = HashSet::new();
    for (index, block) in func.blocks.iter().enumerate() {
        if let Some(in_state) = states[index].clone() {
            transfer(
                program,
                func,
                block,
                in_state,
                &taken_roots,
                Some(&mut proven),
            );
        }
    }
    (states, proven)
}

fn hull_state(a: &[Interval], b: &[Interval]) -> Vec<Interval> {
    a.iter().zip(b.iter()).map(|(x, y)| x.hull(*y)).collect()
}

fn widen(
    old: &[Interval],
    new: &[Interval],
    thresholds: &[i128],
    func: &Function,
) -> Vec<Interval> {
    old.iter()
        .zip(new.iter())
        .enumerate()
        .map(|(index, (o, n))| {
            let range = type_range(&func.locals[index].ty);
            let lo = if n.lo < o.lo {
                thresholds
                    .iter()
                    .rev()
                    .copied()
                    .find(|&t| t < o.lo)
                    .unwrap_or(range.lo)
            } else {
                o.lo
            };
            let hi = if n.hi > o.hi {
                thresholds
                    .iter()
                    .copied()
                    .find(|&t| t > o.hi)
                    .unwrap_or(range.hi)
            } else {
                o.hi
            };
            Interval::range(lo, hi)
        })
        .collect()
}

fn collect_thresholds(func: &Function) -> Vec<i128> {
    let mut set = HashSet::new();
    // Array lengths never appear as constants (`len` computes them),
    // but they are the thresholds loop guards compare against.
    for local in &func.locals {
        if let MirTy::Array(_, count) = local.ty.deref_ref() {
            let count = *count as i128;
            set.insert(count);
            set.insert(count.saturating_sub(1));
            set.insert(count.saturating_add(1));
        }
    }
    for block in &func.blocks {
        for stmt in &block.stmts {
            if let Stmt::Assign { value, .. } = stmt
                && let Rvalue::Const(Constant::Int { value, ty }) = value
            {
                let v = const_int_value(*value, ty);
                set.insert(v);
                set.insert(v.saturating_sub(1));
                set.insert(v.saturating_add(1));
            }
        }
    }
    let mut thresholds: Vec<i128> = set.into_iter().collect();
    thresholds.sort_unstable();
    thresholds
}

#[derive(Clone)]
enum Edge {
    Goto,
    Case { value: LocalId, case: i128 },
    Default { value: LocalId, cases: Vec<i128> },
}

fn successors(block: &crate::BasicBlock) -> Vec<(BlockId, Edge)> {
    match &block.terminator {
        Some(Terminator::Goto(target)) => vec![(*target, Edge::Goto)],
        Some(Terminator::Switch {
            value,
            cases,
            default,
        }) => cases
            .iter()
            .map(|(case, target)| {
                (
                    *target,
                    Edge::Case {
                        value: *value,
                        case: *case,
                    },
                )
            })
            .chain(std::iter::once((
                *default,
                Edge::Default {
                    value: *value,
                    cases: cases.iter().map(|(v, _)| *v).collect(),
                },
            )))
            .collect(),
        _ => Vec::new(),
    }
}

fn loop_head_blocks(func: &Function) -> HashSet<BlockId> {
    // A block is a loop head when some successor can reach back to it.
    let succs: Vec<Vec<BlockId>> = func
        .blocks
        .iter()
        .map(|block| successors(block).iter().map(|(t, _)| *t).collect())
        .collect();
    let reaches = |from: BlockId, to: BlockId| -> bool {
        let mut seen = HashSet::new();
        let mut stack = vec![from];
        while let Some(cur) = stack.pop() {
            if cur == to {
                return true;
            }
            if seen.insert(cur)
                && let Some(next) = succs.get(cur.0 as usize)
            {
                stack.extend(next.iter().copied());
            }
        }
        false
    };
    let mut heads = HashSet::new();
    for (index, block) in func.blocks.iter().enumerate() {
        for (succ, _) in successors(block) {
            if reaches(succ, BlockId(index as u32)) {
                heads.insert(succ);
            }
        }
    }
    heads
}

fn address_taken_roots(func: &Function) -> HashSet<LocalId> {
    let mut roots = HashSet::new();
    for block in &func.blocks {
        for stmt in &block.stmts {
            if let Stmt::Assign { value, .. } = stmt
                && let Rvalue::Ref { place, .. } = value
            {
                roots.insert(place.root());
            }
        }
    }
    roots
}

type Defs = HashMap<LocalId, (BinOp, LocalId, LocalId)>;

fn transfer(
    program: &Program,
    func: &Function,
    block: &crate::BasicBlock,
    mut state: Vec<Interval>,
    taken_roots: &HashSet<LocalId>,
    mut proven: Option<&mut HashSet<(u32, u32)>>,
) -> (Vec<Interval>, Defs, HashMap<LocalId, LocalId>) {
    let mut defs = HashMap::new();
    let mut copies: HashMap<LocalId, LocalId> = HashMap::new();
    for (stmt_index, stmt) in block.stmts.iter().enumerate() {
        match stmt {
            Stmt::Assign { place, value, .. } => {
                if matches!(value, Rvalue::Call { .. }) {
                    // A call may mutate anything whose address escaped.
                    for root in taken_roots {
                        state[root.0 as usize] = type_range(&func.locals[root.0 as usize].ty);
                    }
                }
                // Recording pass only (converged states): a checked
                // arithmetic site whose mathematical result interval
                // fits the type range cannot overflow on any path
                // reaching it.
                if let Some(proven) = proven.as_deref_mut()
                    && let Rvalue::Binary {
                        op,
                        lhs,
                        rhs,
                        checked: true,
                        ty,
                    } = value
                {
                    let l = state[lhs.0 as usize];
                    let r = state[rhs.0 as usize];
                    let range = type_range(ty);
                    // Add/Sub/Mul: the mathematical result fits the
                    // type range. Div/Rem: elision only removes the
                    // `MIN / -1` overflow branch (division by zero
                    // panics on every engine regardless of `checked`),
                    // so the proof is that the (MIN, -1) pair cannot
                    // occur — unsigned types have no such pair.
                    let proved = match op {
                        BinOp::Add | BinOp::Sub | BinOp::Mul => raw_binary_math(*op, l, r)
                            .is_some_and(|raw| raw.lo >= range.lo && raw.hi <= range.hi),
                        BinOp::Div | BinOp::Rem => l.lo > range.lo || r.lo > -1 || r.hi < -1,
                        _ => false,
                    };
                    if proved {
                        proven.insert((block.id.0, stmt_index as u32));
                    }
                }
                let interval = eval_rvalue(program, func, &state, value);
                match place {
                    Place::Local(id) => {
                        let range = type_range(&func.locals[id.0 as usize].ty);
                        state[id.0 as usize] = interval.clamp(range);
                        match value {
                            Rvalue::Binary { op, lhs, rhs, .. } if op.is_comparison() => {
                                defs.insert(*id, (*op, *lhs, *rhs));
                                copies.remove(id);
                            }
                            Rvalue::Use(src) => {
                                copies.insert(*id, *src);
                                defs.remove(id);
                            }
                            _ => {
                                defs.remove(id);
                                copies.remove(id);
                            }
                        }
                    }
                    // Writes through a place may change the aggregate's
                    // contents arbitrarily: havoc the root.
                    _ => {
                        let root = place.root();
                        state[root.0 as usize] = type_range(&func.locals[root.0 as usize].ty);
                    }
                }
            }
            Stmt::ContractCheck { cond, .. } => {
                // Stage 4 (invariants): a contract check that reaches
                // this point held — executions where it failed panicked
                // or exited. Refine the state with its comparison, so
                // loop invariants (`invariant s <= i;`) bound locals in
                // the body, including relational facts whose other side
                // is bounded at this point. Only checks actually emitted
                // as statements participate; prover-discharged clauses
                // emit none (and need no runtime fact).
                if let Some((op, lhs, rhs)) = defs.get(cond).copied() {
                    fn resolve(mut local: LocalId, copies: &HashMap<LocalId, LocalId>) -> LocalId {
                        let mut seen = HashSet::new();
                        while let Some(src) = copies.get(&local) {
                            if !seen.insert(local) {
                                break;
                            }
                            local = *src;
                        }
                        local
                    }
                    let (lhs, rhs) = (resolve(lhs, &copies), resolve(rhs, &copies));
                    refine_comparison(&mut state, op, lhs, rhs, true);
                }
            }
            Stmt::Drop {
                place: Place::Local(id),
                ..
            } => {
                state[id.0 as usize] = Interval::range(1, 0);
            }
            _ => {}
        }
    }
    (state, defs, copies)
}

fn refine_edge(
    mut state: Vec<Interval>,
    defs: &Defs,
    copies: &HashMap<LocalId, LocalId>,
    edge: Edge,
) -> Vec<Interval> {
    // Boolean-comparison temps dispatch as switch on 0/1: a case edge
    // also refines the comparison's operands (the loop-guard facts
    // that bound induction variables in the body). Operands are often
    // copy temps (`_2 = _1; _4 = _2 < _3`); chase copies back to the
    // underlying locals so the refinement lands where increments read.
    let resolve = |mut local: LocalId| -> LocalId {
        let mut seen = HashSet::new();
        while let Some(src) = copies.get(&local) {
            if !seen.insert(local) {
                break;
            }
            local = *src;
        }
        local
    };
    let refine_bool = |state: &mut Vec<Interval>, value: LocalId, truthy: bool| {
        if let Some((op, lhs, rhs)) = defs.get(&value) {
            refine_comparison(state, *op, resolve(*lhs), resolve(*rhs), truthy);
        }
    };
    match edge {
        Edge::Goto => {}
        Edge::Case { value, case } => {
            state[value.0 as usize] = state[value.0 as usize].meet(Interval::single(case));
            if case == 1 {
                refine_bool(&mut state, value, true);
            } else if case == 0 {
                refine_bool(&mut state, value, false);
            }
        }
        Edge::Default { value, cases } => {
            if cases.as_slice() == [1] {
                refine_bool(&mut state, value, false);
            } else if cases.as_slice() == [0] {
                refine_bool(&mut state, value, true);
            }
        }
    }
    state
}

fn refine_comparison(
    state: &mut Vec<Interval>,
    op: BinOp,
    lhs: LocalId,
    rhs: LocalId,
    truthy: bool,
) {
    if lhs == rhs {
        return;
    }
    let (l0, r0) = (state[lhs.0 as usize], state[rhs.0 as usize]);
    let (mut l, mut r) = (l0, r0);
    match (op, truthy) {
        (BinOp::Eq, true) | (BinOp::Ne, false) => {
            let m = l0.meet(r0);
            l = m;
            r = m;
        }
        (BinOp::Eq, false) | (BinOp::Ne, true) => {}
        (BinOp::Lt, true) => {
            l.hi = l.hi.min(r0.hi.saturating_sub(1));
            r.lo = r.lo.max(l0.lo.saturating_add(1));
        }
        (BinOp::Lt, false) => {
            l.lo = l.lo.max(r0.lo);
            r.hi = r.hi.min(l0.hi);
        }
        (BinOp::Le, true) => {
            l.hi = l.hi.min(r0.hi);
            r.lo = r.lo.max(l0.lo);
        }
        (BinOp::Le, false) => {
            l.lo = l.lo.max(r0.hi.saturating_add(1));
            r.hi = r.hi.min(l0.hi.saturating_sub(1));
        }
        (BinOp::Gt, t) => {
            refine_comparison(state, BinOp::Lt, rhs, lhs, t);
            return;
        }
        (BinOp::Ge, t) => {
            refine_comparison(state, BinOp::Le, rhs, lhs, t);
            return;
        }
        _ => {}
    }
    state[lhs.0 as usize] = l;
    state[rhs.0 as usize] = r;
}

fn eval_rvalue(program: &Program, func: &Function, state: &[Interval], value: &Rvalue) -> Interval {
    let get = |id: LocalId| state.get(id.0 as usize).copied().unwrap_or(Interval::FULL);
    match value {
        Rvalue::Use(id) => get(*id),
        Rvalue::Const(Constant::Bool(b)) => Interval::single(i128::from(*b)),
        Rvalue::Const(Constant::Int { value, ty }) => Interval::single(const_int_value(*value, ty)),
        Rvalue::Const(Constant::Char(c)) => Interval::single(*c as i128),
        Rvalue::Binary {
            op,
            lhs,
            rhs,
            checked,
            ty,
        } => eval_binary(*op, get(*lhs), get(*rhs), *checked, ty),
        Rvalue::Unary { op, operand, .. } => match op {
            UnOp::Neg => {
                let v = get(*operand);
                Interval::range(
                    v.hi.checked_neg().unwrap_or(i128::MAX),
                    v.lo.checked_neg().unwrap_or(i128::MIN),
                )
            }
            UnOp::Not => {
                let v = get(*operand);
                Interval::range(
                    v.hi.checked_neg().map(|x| x - 1).unwrap_or(i128::MIN),
                    v.lo.checked_neg().map(|x| x - 1).unwrap_or(i128::MAX),
                )
            }
        },
        Rvalue::Cast { operand, ty } => {
            let v = get(*operand);
            let range = type_range(ty);
            if v.lo >= range.lo && v.hi <= range.hi {
                v
            } else {
                range
            }
        }
        Rvalue::Len(place) => match place {
            Place::Local(id) => match func.locals[id.0 as usize].ty.deref_ref() {
                MirTy::Array(_, count) => Interval::single(*count as i128),
                _ => Interval::range(0, i64::MAX as i128),
            },
            _ => Interval::range(0, i64::MAX as i128),
        },
        Rvalue::EnumTag(id) => {
            let ty = func.locals[id.0 as usize].ty.deref_ref().clone();
            match ty.adt() {
                Some((adt, _)) => {
                    let count = program
                        .adts
                        .get(adt.0 as usize)
                        .map(|def| def.variants.len() as i128)
                        .unwrap_or(1);
                    Interval::range(0, count.saturating_sub(1))
                }
                None => Interval::range(0, 1),
            }
        }
        // Field/index/deref reads, calls, aggregates, references:
        // havoc (full range, clamped to the target by the caller).
        _ => Interval::FULL,
    }
}

fn eval_binary(op: BinOp, l: Interval, r: Interval, checked: bool, ty: &MirTy) -> Interval {
    let range = type_range(ty);
    // Checked ops continue only when the mathematical result is in
    // range (overflow panics), saturating ops clamp — intersecting is
    // sound for both. Unchecked ops wrap, so an out-of-range math
    // interval must become the full range.
    let saturating = matches!(op, BinOp::SatAdd | BinOp::SatSub | BinOp::SatMul);
    let full = |v: Interval| {
        if saturating || checked {
            v.clamp(range)
        } else if v.lo >= range.lo && v.hi <= range.hi {
            v
        } else {
            range
        }
    };
    match op {
        BinOp::Add | BinOp::SatAdd | BinOp::Sub | BinOp::SatSub | BinOp::Mul | BinOp::SatMul => {
            match raw_binary_math(op, l, r) {
                Some(v) => full(v),
                None => range,
            }
        }
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
            comparison_interval(op, l, r)
        }
        BinOp::Div => match div_interval(l, r) {
            Some(v) => full(v),
            None => range,
        },
        BinOp::Rem => match rem_interval(l, r) {
            Some(v) => full(v),
            None => range,
        },
        BinOp::Shl => match shift_interval(l, r, ty, true) {
            Some(v) => full(v),
            None => range,
        },
        BinOp::Shr => match shift_interval(l, r, ty, false) {
            Some(v) => full(v),
            None => range,
        },
        BinOp::BitAnd => full(bitand_interval(l, r)),
        BinOp::BitOr => full(bitor_interval(l, r)),
        BinOp::BitXor => full(bitxor_interval(l, r)),
    }
}

/// Candidate divisors for interval division: the endpoints, plus ±1
/// when in range (the closest-to-zero divisors maximize magnitude).
fn divisor_candidates(r: Interval) -> Vec<i128> {
    let mut out: Vec<i128> = Vec::new();
    for d in [r.lo, r.hi, 1, -1] {
        if d != 0 && d >= r.lo && d <= r.hi && !out.contains(&d) {
            out.push(d);
        }
    }
    out
}

/// Truncating-division interval over non-zero divisors; `None` when
/// every execution would panic on division by zero or i128 overflows
/// computing a corner (the caller then havocs to the type range).
fn div_interval(l: Interval, r: Interval) -> Option<Interval> {
    let divisors = divisor_candidates(r);
    if divisors.is_empty() || l.is_bottom() || r.is_bottom() {
        return None;
    }
    let (mut lo, mut hi) = (i128::MAX, i128::MIN);
    for a in [l.lo, l.hi] {
        for d in &divisors {
            let q = a.checked_div(*d)?;
            lo = lo.min(q);
            hi = hi.max(q);
        }
    }
    Some(Interval::range(lo, hi))
}

/// Remainder interval: magnitude below the largest divisor magnitude,
/// sign following the dividend (Rust `%` semantics).
fn rem_interval(l: Interval, r: Interval) -> Option<Interval> {
    if l.is_bottom() || r.is_bottom() {
        return None;
    }
    let mut max_abs: i128 = 0;
    let mut any_nonzero = false;
    for d in [r.lo, r.hi] {
        if d != 0 {
            any_nonzero = true;
            max_abs = max_abs.max(d.checked_abs()?);
        }
    }
    if !any_nonzero {
        return None; // every execution panics on division by zero
    }
    let bound = max_abs.saturating_sub(1);
    let (lo, hi) = if l.lo >= 0 {
        (0, bound)
    } else if l.hi <= 0 {
        (-bound, 0)
    } else {
        (-bound, bound)
    };
    Some(Interval::range(lo, hi))
}

/// Shift interval over the in-range shift amounts (out-of-range
/// shifts panic on the interpreter and are poison in LLVM, so
/// continuing executions have amounts in `[0, bits)`).
fn shift_interval(l: Interval, r: Interval, ty: &MirTy, left: bool) -> Option<Interval> {
    if l.is_bottom() || r.is_bottom() {
        return None;
    }
    let bits = ty.deref_ref().bits();
    let slo = r.lo.max(0);
    let shi = r.hi.min(bits as i128 - 1);
    if slo > shi {
        return None;
    }
    let (mut lo, mut hi) = (i128::MAX, i128::MIN);
    for a in [l.lo, l.hi] {
        for s in [slo, shi] {
            let v = if left {
                // `checked_shl` only guards the amount (results wrap),
                // so shift via a checked multiply by 2^s instead.
                a.checked_mul(1i128.checked_shl(s as u32)?)?
            } else {
                a.checked_shr(s as u32)?
            };
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    Some(Interval::range(lo, hi))
}

fn bitand_interval(l: Interval, r: Interval) -> Interval {
    // A non-negative single operand bounds the result to `[0, c]`
    // regardless of the other side's sign (result bits ⊆ c's bits).
    if r.lo == r.hi && r.lo >= 0 {
        return Interval::range(0, r.lo);
    }
    if l.lo == l.hi && l.lo >= 0 {
        return Interval::range(0, l.lo);
    }
    if l.lo >= 0 && r.lo >= 0 {
        return Interval::range(0, l.hi.min(r.hi));
    }
    Interval::FULL
}

fn bitor_interval(l: Interval, r: Interval) -> Interval {
    if l.lo >= 0 && r.lo >= 0 {
        return Interval::range(l.lo.max(r.lo), l.hi.saturating_add(r.hi));
    }
    Interval::FULL
}

fn bitxor_interval(l: Interval, r: Interval) -> Interval {
    if l.lo >= 0 && r.lo >= 0 {
        return Interval::range(0, l.hi.saturating_add(r.hi));
    }
    Interval::FULL
}

/// Mathematical (unclamped) interval result of an arithmetic op;
/// `None` when i128 itself would overflow computing the bounds.
fn raw_binary_math(op: BinOp, l: Interval, r: Interval) -> Option<Interval> {
    match op {
        BinOp::Add | BinOp::SatAdd => Some(Interval::range(
            l.lo.checked_add(r.lo)?,
            l.hi.checked_add(r.hi)?,
        )),
        BinOp::Sub | BinOp::SatSub => Some(Interval::range(
            l.lo.checked_sub(r.hi)?,
            l.hi.checked_sub(r.lo)?,
        )),
        BinOp::Mul | BinOp::SatMul => {
            let (mut lo, mut hi) = (i128::MAX, i128::MIN);
            for a in [l.lo, l.hi] {
                for b in [r.lo, r.hi] {
                    let p = a.checked_mul(b)?;
                    lo = lo.min(p);
                    hi = hi.max(p);
                }
            }
            Some(Interval::range(lo, hi))
        }
        _ => None,
    }
}

fn comparison_interval(op: BinOp, l: Interval, r: Interval) -> Interval {
    match decidable_comparison(op, l, r) {
        Some(true) => Interval::single(1),
        Some(false) => Interval::single(0),
        None => Interval::range(0, 1),
    }
}

fn decidable_comparison(op: BinOp, l: Interval, r: Interval) -> Option<bool> {
    match op {
        BinOp::Eq => {
            if l.hi < r.lo || r.hi < l.lo {
                Some(false)
            } else if l.lo == l.hi && r.lo == r.hi && l.lo == r.lo {
                Some(true)
            } else {
                None
            }
        }
        BinOp::Ne => decidable_comparison(BinOp::Eq, l, r).map(|eq| !eq),
        BinOp::Lt => {
            if l.hi < r.lo {
                Some(true)
            } else if l.lo >= r.hi {
                Some(false)
            } else {
                None
            }
        }
        BinOp::Le => {
            if l.hi <= r.lo {
                Some(true)
            } else if l.lo > r.hi {
                Some(false)
            } else {
                None
            }
        }
        BinOp::Gt => decidable_comparison(BinOp::Lt, r, l),
        BinOp::Ge => decidable_comparison(BinOp::Le, r, l),
        _ => None,
    }
}
