use zyl_mir::{Callee, Function, Program, Rvalue, Stmt, lower_graph};
use zyl_sema::module::ModuleGraph;

fn lower(source: &str) -> Program {
    let (graph, _) = ModuleGraph::from_single("t.zyl", source);
    match lower_graph(&graph) {
        Ok(program) => program,
        Err(diagnostics) => panic!("lowering failed: {diagnostics:?}"),
    }
}

#[test]
fn lowers_a_function_to_blocks() {
    let program = lower("fn add(a: int, b: int) -> int { a + b }");
    assert_eq!(program.functions.len(), 1);
    let func = &program.functions[0];
    assert_eq!(func.symbol, "crate.add");
    assert!(!func.blocks.is_empty());
    assert!(func.locals.len() >= 2);
}

#[test]
fn lowers_control_flow_to_multiple_blocks() {
    let program = lower("fn f(x: int) -> int { if x > 0 { x } else { 0 - x } }");
    let func = &program.functions[0];
    assert!(
        func.blocks.len() > 1,
        "branches need blocks: {:?}",
        func.blocks.len()
    );
}

#[test]
fn lowers_loops_and_match() {
    let program = lower(
        "fn f(n: int) -> int {\n    let mut total = 0;\n    let mut i = 0;\n    while i < n { total += i; i += 1; }\n    match total { 0 => 1, _ => total }\n}\n",
    );
    let func = &program.functions[0];
    assert!(func.blocks.len() >= 4);
}

#[test]
fn arena_break_and_continue_free_before_jumping() {
    // `break`/`continue` leaving an `arena` block used to leak every
    // chunk until process exit. Each exit path must free the arena
    // first: the normal block exit, the `continue` jump and the
    // `break` jump — hence three `free_arena` statements here.
    let program = lower(
        "fn f(n: int) -> int {\n    let mut total = 0;\n    let mut i = 0;\n    while i < n {\n        arena a {\n            let p = new_in(&a, i);\n            total += *p;\n            if *p == 2 { continue; }\n            if *p > 5 { break; }\n        }\n        i += 1;\n    }\n    total\n}",
    );
    let text = program.to_text();
    let frees = text.matches("free_arena").count();
    assert!(
        frees >= 3,
        "break/continue paths must free the arena (found {frees}):\n{text}"
    );
}

#[test]
fn interpolated_strings_lower_to_concatenation() {
    // `"...${expr}..."` must not collapse to "" (the old stub): the
    // lowering concatenates literal chunks with `to_string()` parts.
    let program = lower("fn f(x: int) -> string {\n    \"x=${x + 1}!\"\n}");
    let text = program.to_text();
    assert!(
        text.contains("to_string") && text.contains("str_push_str"),
        "interpolation must lower to to_string + concatenation:\\n{text}"
    );
    assert!(
        !text.contains("const \"\""),
        "interpolation must not lower to an empty string:\\n{text}"
    );
}

fn replace_calls(func: &mut Function, from: &Callee, to: &Callee) -> bool {
    let mut changed = false;
    for block in &mut func.blocks {
        for stmt in &mut block.stmts {
            if let Stmt::Assign {
                value: Rvalue::Call { callee, .. },
                ..
            } = stmt
                && callee == from
            {
                *callee = to.clone();
                changed = true;
            }
        }
    }
    changed
}

#[test]
fn reads_stdin_tracks_entry_reachable_calls() {
    let print_only = lower("fn main() -> () { print(1); }");
    assert!(!print_only.reads_stdin());

    let mut direct = print_only.clone();
    assert!(replace_calls(
        &mut direct.functions[0],
        &Callee::Print,
        &Callee::ReadLine
    ));
    assert!(direct.reads_stdin());

    // A helper that reads stdin, called from main, counts.
    let mut helper = print_only.clone();
    let mut dead = helper.functions[0].clone();
    dead.symbol = "crate.helper".to_string();
    assert!(replace_calls(&mut dead, &Callee::Print, &Callee::ReadLine));
    let helper_index = helper.functions.len();
    helper.functions.push(dead);
    assert!(replace_calls(
        &mut helper.functions[0],
        &Callee::Print,
        &Callee::Fn(helper_index)
    ));
    assert!(helper.reads_stdin());

    // An unreachable helper that reads stdin must not make a print-only
    // entry point wait for stdin.
    let mut unreachable = print_only.clone();
    let mut dead = unreachable.functions[0].clone();
    dead.symbol = "crate.dead".to_string();
    assert!(replace_calls(&mut dead, &Callee::Print, &Callee::ReadLine));
    unreachable.functions.push(dead);
    assert!(!unreachable.reads_stdin());
}

#[test]
fn lowering_refuses_error_programs() {
    let (graph, _) = ModuleGraph::from_single("t.zyl", "fn f() -> int { missing }");
    let result = lower_graph(&graph);
    assert!(result.is_err());
}

#[test]
fn printed_mir_reparses_to_the_same_text() {
    let sources = [
        "fn add(a: int, b: int) -> int { a + b }",
        "struct P { x: int, y: int }\nfn f(p: P) -> int { p.x + p.y }",
        "enum E { A(int), B }\nfn f(e: E) -> int { match e { E::A(v) => v, E::B => 0 } }",
        "fn f(n: int) -> int { if n > 0 { n } else { 0 - n } }",
        "fn f(xs: &[int]) -> int { xs[0] + xs[1] }",
        "trait Shape { fn area(&self) -> float; } struct C { r: float } impl Shape for C { fn area(&self) -> float { self.r } } fn f(s: &dyn Shape) -> float { s.area() } fn g() -> float { let c = C { r: 2.0 }; f(&c as &dyn Shape) }",
        "trait Shape { fn area(&self) -> float; } struct C { r: float } impl Shape for C { fn area(&self) -> float { self.r } } fn f(s: Box<dyn Shape>) -> float { s.area() } fn g() -> float { let c = C { r: 2.0 }; f(c as Box<dyn Shape>) }",
        "fn f() -> int { arena a { let x = new_in(&a, 40); let y = new_in(&a, 2); *x + *y } }",
        "fn div(a: int, b: int) -> int requires b != 0 ensures result >= 0 { a / b } fn g() -> int { div(10, 2) }",
        "fn f() -> int { let mut v: Vec<int> = Vec::new(); v.push(1); v.push(2); match v.pop() { Option::Some(x) => x + v.len(), Option::None => 0 } }",
        "fn f() -> int { let mut m: Map<int, int> = Map::new(); m.insert(1, 2); match m.get(1) { Option::Some(x) => *x, Option::None => 0 } }",
        "fn f() -> int { let base = 40; let g = |x: int| x + base; g(2) }",
    ];
    for source in sources {
        let program = lower(source);
        let text = program.to_text();
        let reparsed = Program::parse(&text)
            .unwrap_or_else(|error| panic!("reparse failed for {source:?}: {error}\n{text}"));
        assert_eq!(
            reparsed.to_text(),
            text,
            "round-trip changed shape for {source:?}"
        );
        assert_eq!(reparsed.functions.len(), program.functions.len());
        assert_eq!(reparsed.adts.len(), program.adts.len());
        for (before, after) in program.functions.iter().zip(reparsed.functions.iter()) {
            assert_eq!(
                before.blocks.len(),
                after.blocks.len(),
                "block count for {source:?}"
            );
            assert_eq!(before.locals.len(), after.locals.len());
        }
    }
}

#[test]
fn entry_point_is_marked() {
    let program = lower("fn main() -> () {}");
    assert_eq!(program.entry, Some(0));
    assert_eq!(program.functions[0].symbol, "crate.main");
}

const GROWING: &str = "\
struct Wrap<T> { item: T }
fn wrap<T>(x: T) -> Wrap<T> { Wrap { item: x } }
fn grow<T>(x: T) -> int { grow(wrap(x)) }
fn main() -> () { print(grow(1)); }
";

#[test]
fn monomorphization_stops_at_the_cap() {
    let (graph, _) = ModuleGraph::from_single("t.zyl", GROWING);
    let diagnostics = zyl_mir::lower_graph_with_cap(&graph, 24).expect_err("cap must trip");
    assert!(
        diagnostics.iter().any(|d| d.code.0 == "E3010"),
        "expected E3010, got {diagnostics:?}"
    );
}

#[test]
fn generic_instances_are_shared_and_mangled() {
    let (graph, _) = ModuleGraph::from_single(
        "t.zyl",
        "fn id<T>(x: T) -> T { x }\nfn main() -> () { print(id(1)); print(id(2)); print(id(true)); }\n",
    );
    let program = lower_graph(&graph).expect("lowering");
    let names: Vec<&str> = program
        .functions
        .iter()
        .map(|function| function.symbol.as_str())
        .collect();
    // `main` plus two instantiations: `id<int>` (shared twice) and `id<bool>`.
    assert_eq!(program.functions.len(), 3, "{names:?}");
    assert!(names.contains(&"crate.id__int"), "{names:?}");
    assert!(names.contains(&"crate.id__bool"), "{names:?}");
}
