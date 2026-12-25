use zyl_borrow::check_program;
use zyl_mir::lower_graph;
use zyl_sema::module::ModuleGraph;

fn borrow_diags(source: &str) -> Vec<zyl_common::Diagnostic> {
    let (graph, _) = ModuleGraph::from_single("t.zyl", source);
    let program = lower_graph(&graph).unwrap_or_else(|d| panic!("lowering: {d:?}"));
    check_program(&program)
}

fn codes(source: &str) -> Vec<String> {
    borrow_diags(source)
        .iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.0.to_string())
        .collect()
}

#[test]
fn moving_non_copy_field_twice_is_e4001() {
    let source = "\
struct S { text: string }
fn f(x: S) -> int {
    let a = x.text;
    let b = x.text;
    print(a);
    print(b);
    0
}
";
    let diagnostics = borrow_diags(source);
    assert!(
        diagnostics.iter().any(|d| d.code.0 == "E4001"),
        "{diagnostics:?}"
    );
}

#[test]
fn moving_distinct_fields_of_one_struct_is_fine() {
    let source = "\
struct S { a: string, b: string }
fn f(x: S) -> int {
    let a = x.a;
    let b = x.b;
    print(a);
    print(b);
    0
}
";
    assert!(codes(source).is_empty(), "{:?}", borrow_diags(source));
}

#[test]
fn moving_field_out_of_borrowed_struct_is_e4005() {
    let source = "\
struct S { text: string }
fn take(s: &S) -> string { s.text }
";
    let diagnostics = borrow_diags(source);
    assert!(
        diagnostics.iter().any(|d| d.code.0 == "E4005"),
        "{diagnostics:?}"
    );
}

#[test]
fn copying_field_out_of_borrowed_struct_is_fine() {
    let source = "\
struct S { n: int }
fn take(s: &S) -> int { s.n }
";
    assert!(codes(source).is_empty(), "{:?}", borrow_diags(source));
}

#[test]
fn moving_field_out_of_locally_borrowed_struct_is_e4005() {
    let source = "\
struct S { text: string }
fn f(x: S) -> string {
    let view = &x;
    let owned = x.text;
    print(view);
    owned
}
";
    let diagnostics = borrow_diags(source);
    assert!(
        diagnostics.iter().any(|d| d.code.0 == "E4005"),
        "{diagnostics:?}"
    );
}

#[test]
fn use_after_move_is_e4001_with_both_spans() {
    let source = "\
fn f(text: string) -> int {
    let owned = text;
    print(text);
    0
}
";
    let diagnostics = borrow_diags(source);
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert_eq!(diagnostics[0].code.0, "E4001");
    assert_eq!(diagnostics[0].secondary.len(), 1, "move span is secondary");
    assert!(
        diagnostics[0]
            .help
            .as_deref()
            .is_some_and(|help| help.contains("borrow")),
        "{diagnostics:?}"
    );
}

#[test]
fn borrowed_use_after_move_is_fine() {
    let source = "\
fn f(text: &str) -> int {
    let view = text;
    print(view);
    0
}
";
    assert!(codes(source).is_empty(), "{:?}", borrow_diags(source));
}

#[test]
fn mutable_borrow_while_shared_is_e4003() {
    let source = "\
fn f() -> int {
    let mut data: [int; 3] = [1, 2, 3];
    let view = &data;
    data[0] = 9;
    view[0]
}
";
    let diagnostics = borrow_diags(source);
    assert!(
        diagnostics.iter().any(|d| d.code.0 == "E4003"),
        "{diagnostics:?}"
    );
}

#[test]
fn shared_borrow_after_mutable_ends_is_fine() {
    // Non-lexical: the mutable borrow's last use precedes the shared one.
    let source = "\
fn f() -> int {
    let mut data: [int; 3] = [1, 2, 3];
    let m = &mut data;
    m[0] = 9;
    let view = &data;
    view[0]
}
";
    assert!(codes(source).is_empty(), "{:?}", borrow_diags(source));
}

#[test]
fn two_mutable_borrows_conflict() {
    let source = "\
fn f() -> int {
    let mut data: [int; 3] = [1, 2, 3];
    let a = &mut data;
    let b = &mut data;
    a[0] + b[0]
}
";
    assert!(
        codes(source).contains(&"E4003".to_string()),
        "{:?}",
        codes(source)
    );
}

#[test]
fn shared_borrow_while_mutably_borrowed_is_e4004() {
    let source = "\
fn f() -> int {
    let mut data: [int; 3] = [1, 2, 3];
    let m = &mut data;
    m[0] = 9;
    let view = &data;
    m[0] + view[0]
}
";
    assert!(
        codes(source).contains(&"E4004".to_string()),
        "{:?}",
        codes(source)
    );
}

#[test]
fn two_phase_borrow_push_len_is_fine() {
    // The shared borrow for `v.len()` ends before the `&mut v` receiver
    // borrow for `push` begins (arguments evaluate first), so this is
    // the classic two-phase pattern and must not be E4003.
    let source = "\
fn f() -> int {
    let mut v = Vec::new();
    v.push(v.len());
    v.len()
}
";
    assert!(codes(source).is_empty(), "{:?}", borrow_diags(source));
}

#[test]
fn closure_capture_loan_blocks_mutation_until_last_use() {
    // The closure captures `x` by shared borrow; mutating `x` while the
    // closure is still callable must be E4003.
    let source = "\
fn f() -> int {
    let mut x = 1;
    let c = || x;
    x = 2;
    c()
}
";
    assert!(
        codes(source).contains(&"E4003".to_string()),
        "{:?}",
        codes(source)
    );
}

#[test]
fn closure_capture_loan_ends_after_last_call() {
    let source = "\
fn f() -> int {
    let mut x = 1;
    let c = || x;
    let first = c();
    x = 2;
    first + x
}
";
    assert!(codes(source).is_empty(), "{:?}", borrow_diags(source));
}

#[test]
fn borrowed_field_loan_blocks_mutation_while_struct_alive() {
    let source = "\
struct S { r: &int }
fn f() -> int {
    let mut x = 1;
    let s = S { r: &x };
    x = 2;
    *s.r
}
";
    assert!(
        codes(source).contains(&"E4003".to_string()),
        "{:?}",
        codes(source)
    );
}

#[test]
fn returning_struct_with_borrowed_local_field_is_e4006() {
    let source = "\
struct S { r: &int }
fn make() -> S {
    let x = 1;
    S { r: &x }
}
";
    assert!(
        codes(source).contains(&"E4006".to_string()),
        "{:?}",
        codes(source)
    );
}

#[test]
fn borrowed_field_from_parameter_is_fine() {
    let source = "\
struct S { r: &int }
fn get(s: &S) -> int {
    *s.r
}
fn f(x: &int) -> int {
    let s = S { r: x };
    get(&s)
}
";
    assert!(codes(source).is_empty(), "{:?}", borrow_diags(source));
}

#[test]
fn move_out_of_borrowed_is_e4005() {
    let source = "\
fn take(s: string) -> int { 0 }
fn f(text: string) -> int {
    let view = &text;
    let n = take(text);
    print(view);
    n
}
";
    let diagnostics = borrow_diags(source);
    assert!(
        diagnostics.iter().any(|d| d.code.0 == "E4005"),
        "{diagnostics:?}"
    );
}

#[test]
fn returning_borrow_of_local_is_e4006() {
    let source = "\
fn f() -> &int {
    let x = 41;
    &x
}
";
    let diagnostics = borrow_diags(source);
    assert!(
        diagnostics.iter().any(|d| d.code.0 == "E4006"),
        "{diagnostics:?}"
    );
}

#[test]
fn returning_reborrow_of_param_is_fine() {
    let source = "\
fn f(xs: &[int]) -> &int {
    &xs[0]
}
";
    assert!(codes(source).is_empty(), "{:?}", borrow_diags(source));
}

#[test]
fn no_message_suggests_annotations() {
    let sources = [
        "fn f(t: string) -> int { let o = t; print(t); 0 }",
        "fn f() -> int { let mut d: [int; 2] = [1, 2]; let v = &d; d[0] = 3; v[0] }",
        "fn f() -> &int { let x = 1; &x }",
    ];
    for source in sources {
        for diagnostic in borrow_diags(source) {
            let mut text = diagnostic.message.clone();
            if let Some(help) = &diagnostic.help {
                text.push_str(help);
            }
            let text = text.to_lowercase();
            assert!(
                !text.contains("lifetime") && !text.contains("'a") && !text.contains("annotate"),
                "forbidden suggestion wording in: {text} (source: {source})"
            );
        }
    }
}

#[test]
fn drop_is_inserted_for_owned_locals() {
    let source = "\
struct Guard { n: int }
impl Guard {
    fn drop(self) -> () { print(self.n); }
    fn get(&self) -> int { self.n }
}
fn f() -> int {
    let g = Guard { n: 7 };
    g.get()
}
";
    let (graph, _) = ModuleGraph::from_single("t.zyl", source);
    let program = lower_graph(&graph).expect("lowering");
    let has_drop = program.functions.iter().any(|func| {
        func.blocks.iter().any(|block| {
            block
                .stmts
                .iter()
                .any(|stmt| matches!(stmt, zyl_mir::Stmt::Drop { .. }))
        })
    });
    assert!(has_drop, "expected an inserted Drop");
    assert!(codes(source).is_empty(), "{:?}", borrow_diags(source));
}

#[test]
fn bound_payload_read_in_a_loop_is_initialized() {
    // Regression: a match payload bound before a loop must not poison
    // the loop header's join (the backedge never reassigns it).
    let source = "\
fn f(r: Result<int, int>) -> int {
    match r {
        Result::Ok(n) => {
            let mut i = 0;
            let mut total = 0;
            while i < n {
                total = total + i;
                i = i + 1;
            }
            total
        }
        Result::Err(_) => 0,
    }
}
";
    assert!(codes(source).is_empty(), "{:?}", borrow_diags(source));
}

#[test]
fn arena_return_escape_is_e4007() {
    let source = "\
fn escape() -> &mut int {
    arena a {
        let x = new_in(&a, 42);
        x
    }
}
";
    assert!(
        codes(source).contains(&"E4007".to_string()),
        "{:?}",
        borrow_diags(source)
    );
}

#[test]
fn arena_vec_return_escape_is_e4007() {
    let source = "\
fn escape() -> ArenaVec<int> {
    arena a {
        let mut v: ArenaVec<int> = ArenaVec::new_in(&a);
        v.push(1);
        v
    }
}
";
    assert!(
        codes(source).contains(&"E4007".to_string()),
        "{:?}",
        borrow_diags(source)
    );
}

#[test]
fn arena_use_after_block_is_e4007() {
    let source = "\
fn f() -> int {
    let mut held = 0;
    arena a {
        let x = new_in(&a, 42);
        held = *x;
    }
    held
}
";
    // Reading through the copy (`*x`) inside the block is fine; the
    // value must not be read after the block frees the arena.
    assert!(codes(source).is_empty(), "{:?}", borrow_diags(source));

    let after = "\
fn f() -> int {
    let mut slot: &mut int = &mut 0;
    let _u = arena a {
        let x = new_in(&a, 42);
        slot = x;
    };
    *slot
}
";
    assert!(
        codes(after).contains(&"E4007".to_string()),
        "{:?}",
        borrow_diags(after)
    );
}

#[test]
fn arena_copy_out_with_to_owned_is_fine() {
    let source = "\
fn f() -> int {
    arena a {
        let x = new_in(&a, 42);
        x.to_owned()
    }
}
";
    assert!(codes(source).is_empty(), "{:?}", borrow_diags(source));
}

#[test]
fn unsafe_does_not_disable_the_borrow_checker() {
    let source = "\
fn f(text: string) -> int {
    unsafe {
        let owned = text;
        print(text);
    }
    0
}
";
    assert!(
        codes(source).contains(&"E4001".to_string()),
        "{:?}",
        borrow_diags(source)
    );
}
