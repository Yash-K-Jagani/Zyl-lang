use zyl_interp::Interpreter;
use zyl_mir::{Program, lower_graph};
use zyl_sema::module::ModuleGraph;

fn run(source: &str, input: &str) -> (String, i32, Option<String>) {
    let (graph, _) = ModuleGraph::from_single("t.zyl", source);
    let program: Program = lower_graph(&graph).expect("lowering");
    let mut interp = Interpreter::new(&program, input.as_bytes());
    let outcome = interp.run_entry();
    (
        outcome.stdout,
        outcome.exit_code,
        outcome.panic.map(|panic| panic.message),
    )
}

#[test]
fn runs_a_function_and_prints() {
    let (stdout, exit, panic) = run("fn main() -> () { print(40 + 2); print(\"\\n\"); }", "");
    assert_eq!(exit, 0, "{panic:?}");
    assert_eq!(stdout, "42\n");
}

#[test]
fn checked_overflow_panics() {
    let source = "fn f() -> int { let big: int = 9223372036854775807; big + 1 }\nfn main() -> () { print(f()); }";
    let (_, exit, panic) = run(source, "");
    assert_eq!(exit, 1);
    assert_eq!(panic.as_deref(), Some("integer overflow in `+`"));
}

#[test]
fn division_by_zero_panics() {
    let (_, _, panic) = run(
        "fn f() -> int { 1 / 0 }\nfn main() -> () { print(f()); }",
        "",
    );
    assert!(panic.unwrap().contains("division by zero"));
}

#[test]
fn bounds_check_panics_with_index_and_length() {
    let source = "fn main() -> () { let xs: [int; 2] = [10, 20]; print(xs[5]); }";
    let (_, _, panic) = run(source, "");
    assert_eq!(
        panic.as_deref(),
        Some("index out of bounds: index 5, length 2")
    );
}

#[test]
fn loops_slices_and_match_evaluate() {
    let source = "\
fn total(xs: &[int]) -> int {
    let mut sum = 0;
    let mut i = 0;
    while i < xs.len() { sum += xs[i]; i += 1; }
    match sum { 0 => 0, v => v }
}
fn main() -> () {
    let xs = read_ints();
    print(total(&xs));
    print(\"\\n\");
}
";
    let (stdout, exit, panic) = run(source, "1 2 3 4");
    assert_eq!(exit, 0, "{panic:?}");
    assert_eq!(stdout, "10\n");
}

/// Snapshot borrow cells are keyed by address in the slot write-back
/// registry. A freed cell's address is routinely reused by the next
/// borrow of the same shape, so a stale mapping used to make an
/// ordinary `&field`/`&index` read from an unrelated (still alive)
/// container — the nondeterministic `std/json` failures. Rebuilding a
/// container per iteration reuses those addresses immediately.
#[test]
fn repeated_field_borrows_see_fresh_containers() {
    let source = "\
struct Bag { pairs: Vec<(string, int)> }
impl Bag {
    fn at(&self, i: int) -> &int { &self.pairs[i].1 }
}
fn main() -> () {
    let mut round = 0;
    while round < 40 {
        let mut pairs: Vec<(string, int)> = Vec::new();
        pairs.push((\"a\", round * 10));
        pairs.push((\"b\", round * 10 + 7));
        let bag = Bag { pairs: pairs };
        print(*bag.at(1));
        print(\"\\n\");
        round = round + 1;
    }
}
";
    let (stdout, exit, panic) = run(source, "");
    assert_eq!(exit, 0, "{panic:?}");
    let expected: String = (0..40)
        .map(|round| format!("{}\n", round * 10 + 7))
        .collect();
    assert_eq!(stdout, expected);
}

#[test]
fn evaluator_program_runs() {
    let source = std::fs::read_to_string("tests/check/good/evaluator.zyl").unwrap_or_else(|_| {
        std::fs::read_to_string("../../tests/check/good/evaluator.zyl").unwrap()
    });
    let (graph, _) = ModuleGraph::from_single("evaluator.zyl", &source);
    let program = lower_graph(&graph).expect("lowering");
    let mut interp = Interpreter::new(&program, b"1 2 3");
    let outcome = interp.run_entry();
    assert_eq!(outcome.exit_code, 0, "{:?}", outcome.panic);
    // ops 1,2,3: acc = 6, steps = 3, total 9.
    assert!(outcome.stdout.contains("9"), "stdout: {:?}", outcome.stdout);
}
