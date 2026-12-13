use zyl_mir::{
    BinOp, LocalId, Place, Program, Rvalue, Stmt, SuspendKind, analyze_suspends, lower_graph,
};
use zyl_sema::module::ModuleGraph;

fn lower_with_std(source: &str) -> Program {
    let (mut graph, _) = ModuleGraph::from_single("t.zyl", source);
    graph.add_std_modules(&zyl_stdlib::sources());
    match lower_graph(&graph) {
        Ok(program) => program,
        Err(diagnostics) => panic!("lowering failed: {diagnostics:?}"),
    }
}

/// The (single) async clone carrying a suspend of `kind`.
fn func_with_site(program: &Program, kind: SuspendKind) -> (usize, zyl_mir::AsyncSuspends) {
    let facts = analyze_suspends(program);
    let entry = facts
        .iter()
        .find(|f| f.sites.iter().any(|s| s.kind == kind))
        .unwrap_or_else(|| panic!("no {kind:?} suspend site in {facts:?}"))
        .clone();
    (entry.func, entry)
}

fn find_local(program: &Program, func: usize, probe: fn(&Rvalue) -> bool) -> LocalId {
    program.functions[func]
        .blocks
        .iter()
        .flat_map(|b| b.stmts.iter())
        .find_map(|stmt| match stmt {
            Stmt::Assign {
                place: Place::Local(id),
                value,
                ..
            } if probe(value) => Some(*id),
            _ => None,
        })
        .expect("probe local not found")
}

#[test]
fn await_site_carries_pre_await_locals() {
    let program = lower_with_std(
        "async fn inner(x: int) -> int { x }\n\
         async fn outer(x: int) -> int {\n    let a = x + 1;\n    let h = inner(a);\n    let b = h.await;\n    b + a\n}\n\
         fn main() -> () { let _n: std::thread::Nursery<int> = std::thread::Nursery::new(); print(outer(1).await); }",
    );
    let (outer, entry) = func_with_site(&program, SuspendKind::AwaitJoin);
    assert_eq!(entry.sites.len(), 1, "{entry:?}");
    let site = &entry.sites[0];
    // `a` (the Add result) is used after the await: live across.
    let a = find_local(&program, outer, |v| {
        matches!(v, Rvalue::Binary { op: BinOp::Add, .. })
    });
    assert!(
        site.live_across.contains(&a),
        "a={a:?} must be live across the await: {site:?}"
    );
    // The `x` capture is read (ClosureCap) — recorded as capture 0.
    assert_eq!(entry.captures, vec![0], "{entry:?}");
    // Inner's async clone is site-free (no await inside it).
    let facts = analyze_suspends(&program);
    let site_free: Vec<_> = facts
        .iter()
        .filter(|f| f.sites.is_empty() && f.func != outer)
        .collect();
    assert!(
        !site_free.is_empty(),
        "expected a site-free async clone: {facts:?}"
    );
}

#[test]
fn sleep_site_carries_locals_used_after() {
    let program = lower_with_std(
        "async fn nap(x: int) -> int {\n    let y = x + 1;\n    std::thread::sleep_ms(1);\n    y\n}\n\
         fn main() -> () { let _n: std::thread::Nursery<int> = std::thread::Nursery::new(); print(nap(1).await); }",
    );
    let (nap, entry) = func_with_site(&program, SuspendKind::Sleep);
    assert_eq!(entry.sites.len(), 1, "{entry:?}");
    let y = find_local(&program, nap, |v| {
        matches!(v, Rvalue::Binary { op: BinOp::Add, .. })
    });
    assert!(
        entry.sites[0].live_across.contains(&y),
        "y={y:?} must be live across the sleep: {entry:?}"
    );
}

#[test]
fn poll_transform_rewrites_async_clones_into_state_machines() {
    use zyl_mir::{Rvalue, Terminator, poll_transform};

    let program = lower_with_std(
        "async fn inner(x: int) -> int { x * 2 }\n\
         async fn outer(x: int) -> int {\n    let a = x + 1;\n    let h = inner(a);\n    let b = h.await;\n    b + a\n}\n\
         fn main() -> () { let _n: std::thread::Nursery<int> = std::thread::Nursery::new(); print(outer(20).await); }",
    );
    let transformed = poll_transform(&program);
    assert!(!transformed.poll_infos.is_empty(), "expected poll metadata");
    let (idx, info) = transformed.poll_infos.iter().next().unwrap();
    let func = &transformed.functions[*idx];
    assert!(func.symbol.contains("#poll"), "{}", func.symbol);
    assert_eq!(func.ret, zyl_mir::MirTy::Int, "poll fn returns 0/1");
    // Entry is a discriminant dispatch switch.
    let entry = &func.blocks[func.entry.0 as usize];
    assert!(
        matches!(entry.terminator, Some(Terminator::Switch { .. })),
        "entry must dispatch on discriminant: {:?}",
        entry.terminator
    );
    // A TryJoin probe exists and the state ADT carries the layout.
    let has_try_join = func.blocks.iter().any(|b| {
        b.stmts.iter().any(|s| {
            matches!(
                s,
                Stmt::Assign {
                    value: Rvalue::TryJoin { .. },
                    ..
                }
            )
        })
    });
    assert!(has_try_join, "expected a TryJoin probe");
    let adt = transformed.adt(info.state_adt).unwrap();
    let names: Vec<&str> = adt.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names[info.disc_field], "disc");
    assert_eq!(names[info.result_field], "result");
    assert_eq!(names[info.deadline_field], "deadline");
    assert_eq!(names[0], "cap0");
    // The untransformed program is untouched.
    assert!(program.poll_infos.is_empty());
    assert!(
        !program.functions[*idx].symbol.contains("#poll"),
        "original must not be mutated"
    );
}

#[test]
fn poll_transform_leaves_plain_programs_alone() {
    use zyl_mir::poll_transform;

    let program =
        lower_with_std("fn plain(x: int) -> int { x + 1 }\nfn main() -> () { print(plain(1)); }");
    let transformed = poll_transform(&program);
    assert!(transformed.poll_infos.is_empty());
    assert_eq!(transformed.functions.len(), program.functions.len());
    assert!(
        transformed
            .functions
            .iter()
            .all(|f| !f.symbol.contains("#poll"))
    );
}

#[test]
fn plain_functions_are_not_analyzed() {
    let program = lower_with_std(
        "fn plain(x: int) -> int { x + 1 }\n\
         fn main() -> () { print(plain(1)); }",
    );
    let facts = analyze_suspends(&program);
    assert!(facts.is_empty(), "{facts:?}");
}
