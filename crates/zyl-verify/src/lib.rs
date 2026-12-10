//! zyl-verify: the contract solver for `@level(prove)`.
//!
//! One solver, written in-house, no external SMT dependency. The
//! decidable fragment is deliberately small (DESIGN §10): boolean
//! structure (`&&`/`||`/`!`) over linear integer comparisons. Anything
//! the translator cannot express (nonlinear terms, calls, floats,
//! field access) becomes an opaque atom *before* it reaches this
//! crate, or stays a runtime check at lower levels.
//!
//! Decision procedure: boolean case-split (bounded) over hypotheses,
//! then Fourier–Motzkin elimination over the rationals for the linear
//! core. Strict integer inequalities use the `+1` form, which is exact
//! for integers. A fuel counter bounds every decision; exhaustion
//! reports `Unknown`, never a hang and never a guessed proof.

use std::collections::BTreeMap;

/// A linear form over named integer variables: `Σ coeff·var + konst`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lin {
    pub terms: BTreeMap<String, i128>,
    pub konst: i128,
}

impl Lin {
    pub fn constant(value: i128) -> Self {
        Lin {
            terms: BTreeMap::new(),
            konst: value,
        }
    }

    pub fn var(name: impl Into<String>) -> Self {
        let mut terms = BTreeMap::new();
        terms.insert(name.into(), 1);
        Lin { terms, konst: 0 }
    }

    fn normalized(mut self) -> Self {
        self.terms.retain(|_, coeff| *coeff != 0);
        self
    }

    /// `self + other`, `None` on coefficient overflow.
    pub fn add(&self, other: &Lin) -> Option<Lin> {
        let mut terms = self.terms.clone();
        for (name, coeff) in &other.terms {
            let entry = terms.entry(name.clone()).or_insert(0);
            *entry = entry.checked_add(*coeff)?;
        }
        Some(Lin {
            terms,
            konst: self.konst.checked_add(other.konst)?,
        })
    }

    pub fn neg(&self) -> Option<Lin> {
        let mut terms = BTreeMap::new();
        for (name, coeff) in &self.terms {
            terms.insert(name.clone(), coeff.checked_neg()?);
        }
        Some(Lin {
            terms,
            konst: self.konst.checked_neg()?,
        })
    }

    pub fn sub(&self, other: &Lin) -> Option<Lin> {
        self.add(&other.neg()?)
    }

    /// `k · self` for a small integer `k`.
    pub fn scale(&self, k: i128) -> Option<Lin> {
        let mut terms = BTreeMap::new();
        for (name, coeff) in &self.terms {
            terms.insert(name.clone(), coeff.checked_mul(k)?);
        }
        Some(Lin {
            terms,
            konst: self.konst.checked_mul(k)?,
        })
    }

    pub fn is_zero(&self) -> bool {
        self.terms.is_empty() && self.konst == 0
    }

    /// Coefficient of `var` (0 if absent).
    pub fn coeff(&self, var: &str) -> i128 {
        self.terms.get(var).copied().unwrap_or(0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
}

/// A proposition in the decidable fragment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prop {
    Const(bool),
    And(Box<Prop>, Box<Prop>),
    Or(Box<Prop>, Box<Prop>),
    Not(Box<Prop>),
    Cmp(Lin, CmpOp, Lin),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The hypotheses entail the goal.
    Proved,
    /// The hypotheses entail the goal's negation.
    Disproved,
    /// Fuel exhausted (or arithmetic overflow): no verdict. Callers at
    /// `prove` treat this as undischarged; at lower levels the clause
    /// stays a runtime check.
    Unknown,
}

/// Default decision fuel: bounds case splits and FM combinations.
pub const DEFAULT_FUEL: u64 = 4096;

/// Cap on boolean case-split branches from hypothesis disjunctions and
/// disequality hypotheses.
const MAX_BRANCHES: u32 = 64;

/// Prove `goal` from `hyps`, or report why not. Total: always returns.
pub fn prove(hyps: &[Prop], goal: &Prop) -> Outcome {
    let mut fuel = DEFAULT_FUEL;
    prove_fueled(hyps, goal, &mut fuel)
}

pub fn prove_fueled(hyps: &[Prop], goal: &Prop, fuel: &mut u64) -> Outcome {
    // Split disjunctive hypotheses (bounded) until the core is convex.
    for (index, hyp) in hyps.iter().enumerate() {
        if let Prop::Or(a, b) = hyp {
            if *fuel == 0 {
                return Outcome::Unknown;
            }
            *fuel -= 1;
            let mut outcomes = [Outcome::Unknown, Outcome::Unknown];
            for (slot, branch) in [&**a, &**b].iter().enumerate() {
                let mut rest: Vec<Prop> = hyps.to_vec();
                rest[index] = (*branch).clone();
                outcomes[slot] = prove_fueled(&rest, goal, fuel);
            }
            return match outcomes {
                [Outcome::Proved, Outcome::Proved] => Outcome::Proved,
                [Outcome::Disproved, Outcome::Disproved] => Outcome::Disproved,
                // One branch proves, the other is undecided: not entailed
                // on every branch, so not proved overall.
                _ if outcomes.contains(&Outcome::Proved) => Outcome::Unknown,
                _ => Outcome::Unknown,
            };
        }
    }
    prove_core(hyps, goal, fuel)
}

fn prove_core(hyps: &[Prop], goal: &Prop, fuel: &mut u64) -> Outcome {
    match goal {
        Prop::Const(true) => Outcome::Proved,
        Prop::Const(false) => {
            // Proved only if the hypotheses are themselves infeasible.
            match feasible(hyps, fuel) {
                Some(false) => Outcome::Proved,
                Some(true) => Outcome::Disproved,
                None => Outcome::Unknown,
            }
        }
        Prop::And(a, b) => {
            let left = prove_fueled(hyps, a, fuel);
            if left == Outcome::Disproved {
                return Outcome::Disproved;
            }
            let right = prove_fueled(hyps, b, fuel);
            match (left, right) {
                (Outcome::Proved, Outcome::Proved) => Outcome::Proved,
                (Outcome::Disproved, _) | (_, Outcome::Disproved) => Outcome::Disproved,
                _ => Outcome::Unknown,
            }
        }
        Prop::Or(a, b) => {
            let left = prove_fueled(hyps, a, fuel);
            if left == Outcome::Proved {
                return Outcome::Proved;
            }
            let right = prove_fueled(hyps, b, fuel);
            match (left, right) {
                (Outcome::Proved, _) | (_, Outcome::Proved) => Outcome::Proved,
                (Outcome::Disproved, Outcome::Disproved) => Outcome::Disproved,
                _ => Outcome::Unknown,
            }
        }
        Prop::Not(inner) => match prove_fueled(hyps, &negate(inner), fuel) {
            Outcome::Proved => Outcome::Disproved,
            Outcome::Disproved => Outcome::Proved,
            Outcome::Unknown => Outcome::Unknown,
        },
        Prop::Cmp(lhs, op, rhs) => prove_cmp(hyps, lhs, *op, rhs, fuel),
    }
}

/// Push negation inward: `¬(a < b)` is `b <= a`, `¬(a == b)` is `a != b`,
/// `¬(a && b)` is `¬a || ¬b`, and so on.
fn negate(prop: &Prop) -> Prop {
    match prop {
        Prop::Const(b) => Prop::Const(!b),
        Prop::And(a, b) => Prop::Or(Box::new(negate(a)), Box::new(negate(b))),
        Prop::Or(a, b) => Prop::And(Box::new(negate(a)), Box::new(negate(b))),
        Prop::Not(inner) => (**inner).clone(),
        Prop::Cmp(lhs, op, rhs) => {
            let flipped = match op {
                CmpOp::Eq => CmpOp::Ne,
                CmpOp::Ne => CmpOp::Eq,
                CmpOp::Lt => CmpOp::Le,
                CmpOp::Le => CmpOp::Lt,
            };
            if matches!(op, CmpOp::Lt | CmpOp::Le) {
                Prop::Cmp(rhs.clone(), flipped, lhs.clone())
            } else {
                Prop::Cmp(lhs.clone(), flipped, rhs.clone())
            }
        }
    }
}

/// Prove a comparison by contradiction: infeasibility of
/// hypotheses + negated goal proves it; infeasibility of
/// hypotheses + goal disproves it.
fn prove_cmp(hyps: &[Prop], lhs: &Lin, op: CmpOp, rhs: &Lin, fuel: &mut u64) -> Outcome {
    let goal = Prop::Cmp(lhs.clone(), op, rhs.clone());
    let negated = negate(&goal);
    match feasible_with(hyps, &negated, fuel) {
        Some(false) => return Outcome::Proved,
        Some(true) => {}
        None => return Outcome::Unknown,
    }
    match feasible_with(hyps, &goal, fuel) {
        Some(false) => Outcome::Disproved,
        Some(true) => Outcome::Unknown,
        None => Outcome::Unknown,
    }
}

/// Feasibility of hypotheses plus one extra proposition. `None` means
/// the decision ran out of fuel.
fn feasible_with(hyps: &[Prop], extra: &Prop, fuel: &mut u64) -> Option<bool> {
    let mut all: Vec<Prop> = hyps.to_vec();
    all.push(extra.clone());
    feasible(&all, fuel)
}

/// Collect `≤ 0` constraints from convex hypotheses. `Or` hypotheses
/// were split by the caller; disequalities split here (bounded).
fn feasible(hyps: &[Prop], fuel: &mut u64) -> Option<bool> {
    let mut constraints: Vec<Lin> = Vec::new();
    for hyp in hyps {
        if !collect(hyp, &mut constraints, fuel, 0)? {
            return Some(false);
        }
    }
    fourier_motzkin(&constraints, fuel)
}

/// Append constraints for `prop` (meaning `prop` holds). Returns
/// `false` when `prop` is an outright false constant or an empty
/// disjunction branch; `None` on fuel exhaustion.
fn collect(prop: &Prop, out: &mut Vec<Lin>, fuel: &mut u64, depth: u32) -> Option<bool> {
    match prop {
        Prop::Const(true) => Some(true),
        Prop::Const(false) => Some(false),
        Prop::And(a, b) => {
            let left = collect(a, out, fuel, depth + 1)?;
            if !left {
                return Some(false);
            }
            collect(b, out, fuel, depth + 1)
        }
        Prop::Not(inner) => collect(&negate(inner), out, fuel, depth + 1),
        Prop::Or(_, _) => {
            // Unreachable after splitting; treat conservatively as
            // "no information" rather than guessing.
            Some(true)
        }
        Prop::Cmp(lhs, op, rhs) => {
            let diff = lhs.sub(rhs)?;
            match op {
                CmpOp::Le => {
                    out.push(diff.normalized());
                    Some(true)
                }
                CmpOp::Lt => {
                    // Integer strictness: a < b  ⇔  a - b + 1 ≤ 0.
                    let mut diff = diff;
                    diff.konst = diff.konst.checked_add(1)?;
                    out.push(diff.normalized());
                    Some(true)
                }
                CmpOp::Eq => {
                    let neg = diff.neg()?;
                    out.push(diff.normalized());
                    out.push(neg.normalized());
                    Some(true)
                }
                CmpOp::Ne => {
                    // Split into a < b or a > b (bounded branches).
                    if depth > MAX_BRANCHES || *fuel == 0 {
                        return None;
                    }
                    *fuel -= 1;
                    let lt = Prop::Cmp(lhs.clone(), CmpOp::Lt, rhs.clone());
                    let gt = Prop::Cmp(rhs.clone(), CmpOp::Lt, lhs.clone());
                    let mut left: Vec<Lin> = Vec::new();
                    let mut right: Vec<Lin> = Vec::new();
                    let left_ok = collect(&lt, &mut left, fuel, depth + 1)?;
                    let right_ok = collect(&gt, &mut right, fuel, depth + 1)?;
                    // Feasible iff either branch is feasible with out.
                    let mut base = out.clone();
                    let mut feasible_any = false;
                    for branch in [left, right] {
                        if branch.is_empty() && !left_ok && !right_ok {
                            continue;
                        }
                        let mut trial = base.clone();
                        trial.extend(branch.iter().cloned());
                        match fourier_motzkin(&trial, fuel) {
                            Some(true) => {
                                feasible_any = true;
                                base = trial;
                                break;
                            }
                            Some(false) => continue,
                            None => return None,
                        }
                    }
                    if feasible_any {
                        *out = base;
                        Some(true)
                    } else {
                        Some(false)
                    }
                }
            }
        }
    }
}

/// Fourier–Motzkin elimination: `Some(false)` when the constraints are
/// infeasible, `Some(true)` when a model exists, `None` on fuel
/// exhaustion or overflow.
fn fourier_motzkin(constraints: &[Lin], fuel: &mut u64) -> Option<bool> {
    let mut current: Vec<Lin> = constraints.iter().map(|c| c.clone().normalized()).collect();
    while let Some(var) = current.iter().flat_map(|c| c.terms.keys()).next().cloned() {
        let (with, without): (Vec<&Lin>, Vec<&Lin>) =
            current.iter().partition(|c| c.coeff(&var) != 0);
        let mut next: Vec<Lin> = without.into_iter().cloned().collect();
        for pos in with.iter().filter(|c| c.coeff(&var) > 0) {
            for neg in with.iter().filter(|c| c.coeff(&var) < 0) {
                if *fuel == 0 {
                    return None;
                }
                *fuel -= 1;
                // (-neg_coeff)·pos + (pos_coeff)·neg eliminates `var`.
                let a = pos.scale(neg.coeff(&var).checked_neg()?)?;
                let b = neg.scale(pos.coeff(&var))?;
                next.push(a.add(&b)?.normalized());
            }
        }
        current = next;
        if current.len() > 512 {
            return None;
        }
    }
    // Only constants remain: infeasible iff some constant is positive.
    Some(current.iter().all(|c| c.konst <= 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(name: &str) -> Prop {
        Prop::Cmp(Lin::var(name), CmpOp::Le, Lin::constant(0))
    }

    #[test]
    fn proves_from_bounds() {
        let hyps = vec![
            Prop::Cmp(Lin::constant(0), CmpOp::Le, Lin::var("x")),
            Prop::Cmp(Lin::var("x"), CmpOp::Le, Lin::constant(10)),
            Prop::Cmp(Lin::var("y"), CmpOp::Le, Lin::var("x")),
        ];
        // y <= x <= 10.
        assert_eq!(
            prove(
                &hyps,
                &Prop::Cmp(Lin::var("y"), CmpOp::Le, Lin::constant(10))
            ),
            Outcome::Proved
        );
        // But nothing lower-bounds y.
        assert_eq!(
            prove(
                &hyps,
                &Prop::Cmp(Lin::constant(0), CmpOp::Le, Lin::var("y"))
            ),
            Outcome::Unknown
        );
        let raised = vec![
            Prop::Cmp(Lin::constant(0), CmpOp::Le, Lin::var("x")),
            Prop::Cmp(Lin::var("x"), CmpOp::Le, Lin::var("y")),
        ];
        assert_eq!(
            prove(
                &raised,
                &Prop::Cmp(Lin::constant(0), CmpOp::Le, Lin::var("y"))
            ),
            Outcome::Proved
        );
    }

    #[test]
    fn disequality_goal() {
        let hyps = vec![Prop::Cmp(Lin::var("x"), CmpOp::Eq, Lin::constant(2))];
        assert_eq!(
            prove(
                &hyps,
                &Prop::Cmp(Lin::var("x"), CmpOp::Ne, Lin::constant(0))
            ),
            Outcome::Proved
        );
    }

    #[test]
    fn disjunctive_hypothesis_splits() {
        let hyps = vec![Prop::Or(
            Box::new(Prop::Cmp(Lin::var("x"), CmpOp::Le, Lin::constant(0))),
            Box::new(Prop::Cmp(Lin::constant(10), CmpOp::Le, Lin::var("x"))),
        )];
        // x <= 0 or x >= 10 does not decide x <= 5.
        assert_eq!(
            prove(
                &hyps,
                &Prop::Cmp(Lin::var("x"), CmpOp::Le, Lin::constant(5))
            ),
            Outcome::Unknown
        );
    }

    #[test]
    fn fuel_exhaustion_is_unknown_not_a_hang() {
        let hyps = vec![v("x")];
        let goal = Prop::Cmp(Lin::var("x"), CmpOp::Le, Lin::constant(3));
        let mut fuel = 0;
        assert_eq!(prove_fueled(&hyps, &goal, &mut fuel), Outcome::Unknown);
    }
}
