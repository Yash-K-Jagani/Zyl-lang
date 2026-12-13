use zyl_mir::{
    BinOp, BlockId, Constant, LocalId, Place, Program, Rvalue, Stmt, analyze_ranges, lower_graph,
};

fn binary_sites(program: &Program, func: usize) -> Vec<(BinOp, bool)> {
    program.functions[func]
        .blocks
        .iter()
        .flat_map(|block| block.stmts.iter())
        .filter_map(|stmt| match stmt {
            Stmt::Assign {
                value: Rvalue::Binary { op, checked, .. },
                ..
            } => Some((*op, *checked)),
            _ => None,
        })
        .collect()
}
use zyl_sema::module::ModuleGraph;

fn lower(source: &str) -> Program {
    let (graph, _) = ModuleGraph::from_single("t.zyl", source);
    match lower_graph(&graph) {
        Ok(program) => program,
        Err(diagnostics) => panic!("lowering failed: {diagnostics:?}"),
    }
}

/// Locals initialized with `const value` in the entry block, in
/// statement order (let-locals are unnamed in MIR; tests declare the
/// counters they track first, in a known order).
fn const_initialized_locals(program: &Program, func: usize, value: u128) -> Vec<LocalId> {
    let f = &program.functions[func];
    let entry = &f.blocks[f.entry.0 as usize];
    entry
        .stmts
        .iter()
        .filter_map(|stmt| match stmt {
            Stmt::Assign {
                place: Place::Local(id),
                value: Rvalue::Const(Constant::Int { value: v, .. }),
                ..
            } if *v == value => Some(*id),
            _ => None,
        })
        .collect()
}

/// Intervals at entry of every block except the entry block (whose
/// entry state is pre-initialization top).
fn non_entry_intervals(
    program: &Program,
    func: usize,
    local: LocalId,
) -> Vec<(BlockId, zyl_mir::Interval)> {
    let facts = analyze_ranges(program);
    let f = &program.functions[func];
    f.blocks
        .iter()
        .filter(|block| block.id != f.entry)
        .filter_map(|block| facts.at(func, block.id, local).map(|iv| (block.id, iv)))
        .collect()
}

#[test]
fn affine_loop_counters_are_bounded_by_the_guard() {
    let program = lower(
        "fn f() -> int {\n    let mut s = 0;\n    let mut i = 0;\n    while i < 63 { s += 1; i += 1; }\n    s\n}",
    );
    let counters = const_initialized_locals(&program, 0, 0);
    assert_eq!(
        counters.len(),
        2,
        "expected s and i initializers: {counters:?}"
    );
    let (s, i) = (counters[0], counters[1]);
    for (_, iv) in non_entry_intervals(&program, 0, i) {
        assert!(iv.lo >= 0 && iv.hi <= 63, "i escaped its guard: {iv:?}");
    }
    // s tracks i relationally (s <= i); plain intervals cannot state
    // that, so s widens to the type top. Pinned until a relational
    // domain or invariants land (stage 2+).
    let s_his: Vec<i128> = non_entry_intervals(&program, 0, s)
        .iter()
        .map(|(_, iv)| iv.hi)
        .collect();
    assert!(
        s_his.contains(&(i64::MAX as i128)),
        "interval-only s should widen to the top: {s_his:?}"
    );
}

#[test]
fn conditional_counter_is_bounded_by_the_trip_count() {
    // The shape LLVM cannot prove: increments depend on the data, so
    // only trip-count reasoning (threshold widening) bounds s.
    let program = lower(
        "fn f() -> int {\n    let bytes: [u8; 63] = [34; 63];\n    let mut s = 0;\n    let mut i = 0;\n    while i < bytes.len() {\n        if bytes[i] == 34 { s += 1; }\n        i += 1;\n    }\n    s\n}",
    );
    let counters = const_initialized_locals(&program, 0, 0);
    assert_eq!(
        counters.len(),
        2,
        "expected s and i initializers: {counters:?}"
    );
    let (s, i) = (counters[0], counters[1]);
    for (_, iv) in non_entry_intervals(&program, 0, i) {
        assert!(iv.lo >= 0 && iv.hi <= 63, "i escaped its guard: {iv:?}");
    }
    // Same relational limitation as the affine case: s <= i needs a
    // difference domain or invariants; intervals alone widen to ⊤.
    let s_his: Vec<i128> = non_entry_intervals(&program, 0, s)
        .iter()
        .map(|(_, iv)| iv.hi)
        .collect();
    assert!(
        s_his.contains(&(i64::MAX as i128)),
        "interval-only s should widen to the top: {s_his:?}"
    );
}

#[test]
fn unbounded_counter_widens_to_the_type_top() {
    let program = lower("fn f() -> int {\n    let mut s = 0;\n    loop { s += 1; }\n    s\n}");
    let counters = const_initialized_locals(&program, 0, 0);
    assert_eq!(counters.len(), 1, "expected s initializer: {counters:?}");
    let s = counters[0];
    let ivs = non_entry_intervals(&program, 0, s);
    assert!(
        ivs.iter().any(|(_, iv)| iv.hi == i64::MAX as i128),
        "unbounded s must widen to the type top: {ivs:?}"
    );
}

#[test]
fn induction_increment_elides_conditional_counter_does_not() {
    let program = lower(
        "fn f() -> int {\n    let bytes: [u8; 63] = [34; 63];\n    let mut s = 0;\n    let mut i = 0;\n    while i < bytes.len() {\n        if bytes[i] == 34 { s += 1; }\n        i += 1;\n    }\n    s\n}",
    );
    let sites = binary_sites(&program, 0);
    let adds: Vec<bool> = sites
        .iter()
        .filter(|(op, _)| *op == BinOp::Add)
        .map(|(_, checked)| *checked)
        .collect();
    assert!(
        adds.contains(&false),
        "induction increment should be elided (checked=false): {sites:?}"
    );
    assert!(
        adds.contains(&true),
        "conditional counter increment must stay checked: {sites:?}"
    );
}

#[test]
fn overflowing_mul_loop_stays_checked() {
    let program = lower("fn f() -> int {\n    let mut x = 2;\n    loop { x *= 2; }\n    x\n}");
    let sites = binary_sites(&program, 0);
    let muls: Vec<bool> = sites
        .iter()
        .filter(|(op, _)| *op == BinOp::Mul)
        .map(|(_, checked)| *checked)
        .collect();
    assert!(!muls.is_empty(), "expected a mul site: {sites:?}");
    assert!(
        muls.iter().all(|&checked| checked),
        "mul loop must stay checked (it overflows at runtime): {sites:?}"
    );
}

fn sites_for(program: &Program, func: usize, wanted: BinOp) -> Vec<bool> {
    binary_sites(program, func)
        .into_iter()
        .filter(|(op, _)| *op == wanted)
        .map(|(_, checked)| checked)
        .collect()
}

#[test]
fn div_and_rem_elide_only_without_the_min_neg_one_pair() {
    // Divisor is a positive constant: (MIN, -1) impossible.
    let program = lower("fn f(a: int) -> int { a / 2 }");
    let divs = sites_for(&program, 0, BinOp::Div);
    assert!(
        divs.iter().all(|c| !c),
        "a / 2 should elide the overflow branch: {divs:?}"
    );
    let program = lower("fn f(a: int) -> int { a % 7 }");
    let rems = sites_for(&program, 0, BinOp::Rem);
    assert!(
        rems.iter().all(|c| !c),
        "a % 7 should elide the overflow branch: {rems:?}"
    );
    // Both operands unconstrained: MIN / -1 can occur, stay checked.
    let program = lower("fn f(a: int, b: int) -> int { a / b }");
    let divs = sites_for(&program, 0, BinOp::Div);
    assert!(
        !divs.is_empty() && divs.iter().all(|c| *c),
        "a / b must stay checked: {divs:?}"
    );
    // A guard excluding MIN proves the pair away on the taken branch.
    let program = lower("fn f(a: int) -> int { if a > 0 { a / -1 } else { 0 } }");
    let divs = sites_for(&program, 0, BinOp::Div);
    assert!(
        divs.iter().all(|c| !c),
        "guarded a / -1 should elide: {divs:?}"
    );
}

#[test]
fn div_shift_and_bitwise_transfers_bound_results() {
    // x halves toward zero from 100: its interval must stay within
    // [0, 100], not havoc to the type top.
    let program =
        lower("fn f() -> int {\n    let mut x = 100;\n    while x > 0 { x = x / 2; }\n    x\n}");
    let xs = const_initialized_locals(&program, 0, 100);
    assert_eq!(xs.len(), 1, "expected x initializer: {xs:?}");
    let ivs = non_entry_intervals(&program, 0, xs[0]);
    assert!(!ivs.is_empty());
    assert!(
        ivs.iter().all(|(_, iv)| iv.lo >= 0 && iv.hi <= 100),
        "x escaped [0, 100] through division: {ivs:?}"
    );

    // (a & 255) << 2 stays within [0, 1020] on every path.
    let program =
        lower("fn f(a: int) -> int { let y = (a & 255) << 2; if y > 0 { y } else { 0 } }");
    let f = &program.functions[0];
    let y = f
        .blocks
        .iter()
        .flat_map(|b| b.stmts.iter())
        .find_map(|stmt| match stmt {
            Stmt::Assign {
                place: Place::Local(id),
                value: Rvalue::Binary { op: BinOp::Shl, .. },
                ..
            } => Some(*id),
            _ => None,
        })
        .expect("shift result local");
    let ivs = non_entry_intervals(&program, 0, y);
    assert!(!ivs.is_empty());
    assert!(
        ivs.iter().all(|(_, iv)| iv.lo >= 0 && iv.hi <= 1020),
        "masked shift escaped [0, 1020]: {ivs:?}"
    );
}

#[test]
fn loop_invariant_refines_the_counter_so_its_increment_elides() {
    // Stage 4: `invariant s <= i;` is a runtime ContractCheck at the
    // statement point; the analysis refines `s` by `i`'s guard bound
    // there, so the conditional increment — unprovable relationally
    // without it — elides. The invariant check itself stays.
    let program = lower(
        "fn f() -> int {\n    let bytes: [u8; 63] = [34; 63];\n    let mut s = 0;\n    let mut i = 0;\n    while i < bytes.len() {\n        invariant s <= i;\n        if bytes[i] == 34 { s += 1; }\n        i += 1;\n    }\n    s\n}",
    );
    let sites = binary_sites(&program, 0);
    let adds: Vec<bool> = sites
        .iter()
        .filter(|(op, _)| *op == BinOp::Add)
        .map(|(_, checked)| *checked)
        .collect();
    assert!(
        adds.iter().all(|c| !c),
        "invariant-bounded increments should elide: {sites:?}"
    );
    let checks = program.functions[0]
        .blocks
        .iter()
        .flat_map(|b| b.stmts.iter())
        .filter(|s| matches!(s, Stmt::ContractCheck { .. }))
        .count();
    assert!(
        checks >= 1,
        "the invariant runtime check must remain in MIR"
    );

    // An invariant that does not bound the counter changes nothing.
    let program = lower(
        "fn f() -> int {\n    let bytes: [u8; 63] = [34; 63];\n    let mut s = 0;\n    let mut i = 0;\n    while i < bytes.len() {\n        invariant s >= 0;\n        if bytes[i] == 34 { s += 1; }\n        i += 1;\n    }\n    s\n}",
    );
    let sites = binary_sites(&program, 0);
    let adds: Vec<bool> = sites
        .iter()
        .filter(|(op, _)| *op == BinOp::Add)
        .map(|(_, checked)| *checked)
        .collect();
    assert!(
        adds.contains(&true),
        "unbounding invariant must not elide the counter: {sites:?}"
    );
}

#[test]
fn discharged_invariant_emits_assume_and_refines() {
    // The compound `requires` entry check is an `&&` temp the edge
    // refinement cannot decompose, so without the invariant `x + 1`
    // would stay checked. The invariant discharges from `requires`
    // at `@level(prove)`, lowering emits `Assume` (no runtime
    // check), and ranges refines `x <= 100` from it in the body.
    let program = lower(
        "@level(prove)\nfn f(x: int) -> int requires x >= 0 && x <= 100 {\n    let mut s = 0;\n    while s < 3 {\n        invariant x <= 100;\n        s = x + 1;\n    }\n    s\n}",
    );
    let assumes = program.functions[0]
        .blocks
        .iter()
        .flat_map(|b| b.stmts.iter())
        .filter(|s| matches!(s, Stmt::Assume { .. }))
        .count();
    assert!(assumes >= 1, "discharged invariant must emit Assume");
    let sites = binary_sites(&program, 0);
    let adds: Vec<bool> = sites
        .iter()
        .filter(|(op, _)| *op == BinOp::Add)
        .map(|(_, checked)| *checked)
        .collect();
    assert!(
        adds.iter().all(|c| !c),
        "x + 1 under the assumed bound should elide: {sites:?}"
    );
}

#[test]
fn intrinsic_stub_functions_do_not_panic_the_analysis() {
    // Extern/intrinsic stubs have no blocks; elision runs inside
    // lowering, so merely lowering this program exercises the guard.
    let program = lower("fn main() -> () { print(1); }");
    let _ = analyze_ranges(&program);
}

#[test]
fn call_havocs_address_taken_locals() {
    let program = lower(
        "fn inc(p: &mut int) -> () { *p = *p + 1; }\nfn f() -> int {\n    let mut x = 5;\n    inc(&mut x);\n    if x > 0 { x } else { 0 }\n}",
    );
    // f is function index 1 (inc is 0).
    let xs = const_initialized_locals(&program, 1, 5);
    assert_eq!(xs.len(), 1, "expected x initializer: {xs:?}");
    let x = xs[0];
    let ivs = non_entry_intervals(&program, 1, x);
    assert!(
        ivs.iter()
            .any(|(_, iv)| iv.lo == i64::MIN as i128 && iv.hi == i64::MAX as i128),
        "x must be havoced to the full range after the call: {ivs:?}"
    );
}
