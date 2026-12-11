use zyl_codegen::emit::{CompileOptions, EmitKind, compile_to_file, compile_to_ir};
use zyl_common::SourceMap;
use zyl_mir::lower_graph;
use zyl_sema::module::ModuleGraph;

fn lower(source: &str) -> (ModuleGraph, zyl_mir::Program) {
    let (graph, _) = ModuleGraph::from_single("t.zyl", source);
    let program = lower_graph(&graph).expect("lowering");
    (graph, program)
}

#[test]
fn emits_ir_for_a_hello_program() {
    let (graph, program) = lower("fn main() -> () { print(\"hello\"); print(42); }");
    let ir = compile_to_ir(&program, &graph.source_map, &CompileOptions::default())
        .expect("compile to IR");
    assert!(ir.contains("zyl_print_str"), "{ir}");
    assert!(ir.contains("zyl_main"), "{ir}");
}

#[test]
fn debug_info_emits_compile_unit_subprogram_and_locations() {
    let (graph, program) = lower("fn main() -> () { print(\"hello\"); }");
    let options = CompileOptions {
        debug_info: true,
        ..Default::default()
    };
    let ir = compile_to_ir(&program, &graph.source_map, &options).expect("compile with debug info");
    assert!(ir.contains("!DICompileUnit"), "{ir}");
    assert!(ir.contains("!DISubprogram"), "{ir}");
    assert!(ir.contains("!DILocation"), "{ir}");
    assert!(ir.contains("!DIFile"), "{ir}");

    // And without the flag the module carries no debug metadata.
    let plain = compile_to_ir(&program, &graph.source_map, &CompileOptions::default())
        .expect("compile plain");
    assert!(!plain.contains("!DICompileUnit"), "{plain}");
}

#[test]
fn emits_an_object_file() {
    let (graph, program) =
        lower("fn add(a: int, b: int) -> int { a + b }\nfn main() -> () { print(add(1, 2)); }");
    let dir = std::env::temp_dir().join(format!("zyl-codegen-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let object = dir.join("add.o");
    let options = CompileOptions {
        kind: EmitKind::Object,
        ..Default::default()
    };
    compile_to_file(&program, &graph.source_map, &options, &object).expect("emit object");
    let bytes = std::fs::read(&object).unwrap();
    assert!(bytes.len() > 100, "object too small: {} bytes", bytes.len());
}

#[test]
fn checked_arithmetic_uses_overflow_intrinsics() {
    let (graph, program) =
        lower("fn f(a: int, b: int) -> int { a + b }\nfn main() -> () { print(f(1, 2)); }");
    let ir =
        compile_to_ir(&program, &graph.source_map, &CompileOptions::default()).expect("compile");
    assert!(ir.contains("sadd.with.overflow"), "{ir}");
    assert!(ir.contains("zyl_panic"), "{ir}");
}

#[test]
fn layout_sizes_match_mir_types() {
    // A struct local must be sized by LLVM's data layout, not zero.
    let (graph, program) = lower(
        "struct P { x: int, y: bool }\nfn f(p: P) -> int { p.x }\nfn main() -> () { print(f(P { x: 1, y: true })); }",
    );
    let ir =
        compile_to_ir(&program, &graph.source_map, &CompileOptions::default()).expect("compile");
    assert!(ir.contains("zyt_P"), "{ir}");
    assert!(ir.contains("{ i64, i1 }"), "{ir}");
    let _map = SourceMap::new();
}

#[test]
fn overflow_panic_survives_o3() {
    let (graph, program) = lower(
        "fn f(a: int, b: int) -> int { a + b }\nfn main() -> () { print(f(9223372036854775807, 1)); }",
    );
    let options = CompileOptions {
        opt: zyl_codegen::capi::OptLevel::O3,
        triple: None,
        kind: EmitKind::Ir,
        debug_info: false,
        pgo_generate: None,
        pgo_profile: None,
    };
    let ir = compile_to_ir(&program, &graph.source_map, &options).expect("compile O3");
    assert!(ir.contains("zyl_panic"), "panic call optimized away:\n{ir}");
}

#[test]
fn bounds_check_eliminated_in_index_loop() {
    let source = "\
fn sum(xs: &[int]) -> int {
    let mut total = 0;
    let mut i = 0;
    while i < xs.len() { total += xs[i]; i += 1; }
    total
}
fn main() -> () { print(sum(&[1, 2, 3])); }
";
    let (graph, program) = lower(source);
    let options = CompileOptions {
        opt: zyl_codegen::capi::OptLevel::O3,
        triple: None,
        kind: EmitKind::Ir,
        debug_info: false,
        pgo_generate: None,
        pgo_profile: None,
    };
    let ir = compile_to_ir(&program, &graph.source_map, &options).expect("compile O3");
    assert!(
        !ir.contains("zyl_panic_bounds"),
        "bounds check not eliminated:\n{ir}"
    );
}
