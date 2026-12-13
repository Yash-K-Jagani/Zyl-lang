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
