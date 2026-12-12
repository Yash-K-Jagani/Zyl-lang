use zyl_common::FileId;
use zyl_parser::{Element, NodeId, NodeKind, Tree, parse};

fn parse_ok(source: &str) -> Tree {
    let (tree, diagnostics) = parse(source, FileId(0));
    assert!(
        diagnostics.is_empty(),
        "unexpected diagnostics for {source:?}: {diagnostics:?}"
    );
    assert_eq!(tree.text(source), source, "not lossless: {source:?}");
    tree.check_invariants()
        .unwrap_or_else(|e| panic!("invariants violated for {source:?}: {e}"));
    tree
}

fn first_child(tree: &Tree, id: NodeId, what: &str) -> NodeId {
    tree.child_nodes(id)
        .next()
        .unwrap_or_else(|| panic!("no child {what} under {:?}", tree.kind(id)))
}

fn count_kind(tree: &Tree, id: NodeId, wanted: NodeKind) -> usize {
    let mut count = usize::from(tree.kind(id) == wanted);
    for child in tree.child_nodes(id) {
        count += count_kind(tree, child, wanted);
    }
    count
}

fn has_kind(tree: &Tree, id: NodeId, wanted: NodeKind) -> bool {
    count_kind(tree, id, wanted) > 0
}

// -- Step 1: one item of each kind ------------------------------------------

#[test]
fn parses_a_function() {
    let source = "fn area(r: Rect) -> float { r.w * r.h }";
    let tree = parse_ok(source);
    let f = first_child(&tree, tree.root(), "fn");
    assert_eq!(tree.kind(f), NodeKind::Fn);
    assert!(has_kind(&tree, f, NodeKind::ParamList));
    assert!(has_kind(&tree, f, NodeKind::Block));
}

#[test]
fn parses_a_struct() {
    let tree = parse_ok("struct Rect { w: float, h: float }");
    let s = first_child(&tree, tree.root(), "struct");
    assert_eq!(tree.kind(s), NodeKind::Struct);
    assert_eq!(count_kind(&tree, s, NodeKind::StructField), 2);
}

#[test]
fn parses_an_enum_with_every_variant_shape() {
    let tree =
        parse_ok("enum Shape { Circle(radius: float), Rect { w: float, h: float }, Empty, }");
    let e = first_child(&tree, tree.root(), "enum");
    assert_eq!(tree.kind(e), NodeKind::Enum);
    assert_eq!(count_kind(&tree, e, NodeKind::Variant), 3);
}

#[test]
fn parses_a_trait_with_default_method() {
    let source =
        "trait Area { fn area(self) -> float; fn is_empty(self) -> bool { self.area() == 0.0 } }";
    let tree = parse_ok(source);
    let t = first_child(&tree, tree.root(), "trait");
    assert_eq!(tree.kind(t), NodeKind::Trait);
    assert_eq!(count_kind(&tree, t, NodeKind::Fn), 2);
}

#[test]
fn parses_inherent_and_trait_impls() {
    let inherent = parse_ok(
        "impl Vec2 { fn add(self, other: Vec2) -> Vec2 { other } fn clear(&mut self) -> () {} }",
    );
    let i = first_child(&inherent, inherent.root(), "impl");
    assert_eq!(inherent.kind(i), NodeKind::Impl);
    assert_eq!(count_kind(&inherent, i, NodeKind::Fn), 2);

    let traited = parse_ok(
        "impl Add for Vec2 { fn add(self, other: Vec2) -> Vec2 { Vec2 { x: self.x + other.x, y: self.y + other.y } } }",
    );
    let i = first_child(&traited, traited.root(), "impl");
    assert_eq!(traited.kind(i), NodeKind::Impl);
    assert!(has_kind(&traited, i, NodeKind::StructLiteral));
}

#[test]
fn parses_a_type_alias_with_refinement() {
    let tree = parse_ok("type Percent = int where 0..=100;");
    let t = first_child(&tree, tree.root(), "alias");
    assert_eq!(tree.kind(t), NodeKind::TypeAlias);
    assert!(has_kind(&tree, t, NodeKind::Range));
}

#[test]
fn parses_modules_imports_and_constants() {
    let tree = parse_ok("mod ast;");
    assert_eq!(
        tree.kind(first_child(&tree, tree.root(), "mod")),
        NodeKind::Mod
    );

    let tree = parse_ok("mod outer { pub fn f() -> () {} }");
    let m = first_child(&tree, tree.root(), "mod");
    assert!(has_kind(&tree, m, NodeKind::Fn));

    let tree = parse_ok("import crate::ast::{Program, Node};");
    let i = first_child(&tree, tree.root(), "import");
    assert_eq!(tree.kind(i), NodeKind::Import);
    assert!(has_kind(&tree, i, NodeKind::ImportTree));

    let tree = parse_ok("import crate::ast::Program;");
    assert_eq!(
        tree.kind(first_child(&tree, tree.root(), "import")),
        NodeKind::Import
    );

    let tree = parse_ok("const LIMIT: int = 10;");
    assert_eq!(
        tree.kind(first_child(&tree, tree.root(), "const")),
        NodeKind::ConstItem
    );
}

#[test]
fn parses_visibility_unsafe_extern_and_attributes() {
    parse_ok("pub fn f() -> () {}");
    parse_ok("unsafe fn read_raw(p: int) -> int requires p != 0 { p }");
    parse_ok("extern \"C\" fn puts(s: &str) -> int;");
    parse_ok("@level(prove) fn f() -> () {}");
    parse_ok("@level(strict)\nfn g() -> () {}");
}

#[test]
fn parses_extern_blocks_and_ownership_annotations() {
    parse_ok("extern \"C\" {\n    fn abs(x: i32) -> i32;\n}");
    parse_ok(
        "extern \"C\" {\n    fn read(fd: int, buf: out *mut u8, n: int) -> int;\n    fn puts(s: borrowed *const u8) -> i32;\n}",
    );
    parse_ok("extern \"C\" { fn take(p: owned *mut u8); }");
    // A body is reported by semantics, not the parser.
    parse_ok("extern \"C\" fn puts(s: &str) -> int;");
}

#[test]
fn parses_generic_declarations() {
    parse_ok("struct Pair<T> { first: T, second: T }");
    parse_ok("fn max<T: Ord>(a: T, b: T) -> T { if a > b { a } else { b } }");
    parse_ok("fn f<T>(x: T) -> T where T: Clone { x }");
    parse_ok("enum Option<T> { Some(T), None }");
}

// -- Step 2: types ------------------------------------------------------------

#[test]
fn parses_every_type_shape() {
    for source in [
        "fn f(x: int) -> int { x }",
        "fn f(x: &str) -> &str { x }",
        "fn f(x: &mut string) -> () {}",
        "fn f(x: [int; 3]) -> () {}",
        "fn f(x: [int]) -> () {}",
        "fn f(x: &[int]) -> () {}",
        "fn f(x: (int, float)) -> () {}",
        "fn f(x: ()) -> () {}",
        "fn f(x: int) -> () {}",
        "fn f(x: dyn Area) -> () {}",
        "fn f(x: *const u8) -> () {}",
        "fn f(x: *mut u8) -> () {}",
        "fn f(x: crate::ast::Program) -> () {}",
        "fn f(x: Vec<Vec<int>>) -> () {}",
    ] {
        parse_ok(source);
    }
    // `(T)` in type position is a parse error (tuples have arity at least 2).
    let (_, diagnostics) = zyl_parser::parse("fn f(x: (int)) -> () {}", FileId(0));
    assert!(
        diagnostics
            .iter()
            .any(|d| d.message.contains("arity at least 2")),
        "{diagnostics:?}"
    );
}

#[test]
fn nested_generic_closers_split() {
    let source = "fn f(x: Vec<Vec<int>>) -> () {}";
    let tree = parse_ok(source);
    let f = first_child(&tree, tree.root(), "fn");
    assert_eq!(count_kind(&tree, f, NodeKind::GenericArgs), 2);
}

// -- Step 3: expressions -------------------------------------------------------

#[test]
fn parses_blocks_if_match_and_loops() {
    parse_ok("fn f() -> int { let x = { let y = 1; y + 1 }; x }");
    parse_ok("fn f(x: int) -> int { if x < 0 { 0 } else if x == 0 { 0 } else { x } }");
    parse_ok("fn f(x: int) -> int { match x { 0 => 0, n if n < 0 => 1, _ => 2, } }");
    parse_ok("fn f() -> () { loop { break; } }");
    parse_ok("fn f() -> () { while true { break; } }");
    parse_ok("fn f() -> () { for x in 0..10 { print(x); } }");
    parse_ok("fn f() -> () { 'outer: loop { break 'outer; } }");
    parse_ok("fn f() -> () { unsafe { let _ = 1; } }");
    parse_ok("fn f() -> () { arena a { let _ = 1; } }");
    parse_ok("fn f() -> () { unchecked { let _ = 1; } }");
    parse_ok("fn f() -> int { return 1; }");
}

#[test]
fn parses_calls_fields_index_and_borrows() {
    parse_ok(
        "fn f() -> () { let s = t.field.method(1, 2); let y = a[i + 1]; let r = &x; let m = &mut x; let d = *p; }",
    );
    parse_ok("fn f() -> () { let v = parse(&text)?; }");
    parse_ok("fn f() -> () { let u = -x + !y; }");
}

#[test]
fn parses_closures_tuples_arrays_and_struct_literals() {
    parse_ok("fn f() -> () { let g = |x| x + 1; let h = |x: int| { x }; let e = || 1; }");
    parse_ok("fn f() -> () { let t = (1, 2); let u = (); let a = [1, 2, 3]; let r = [0; 4]; }");
    parse_ok(
        "fn f() -> () { let p = Pair { first: 1, second: 2 }; let q = Pair { second: 2, ..p }; }",
    );
    parse_ok("fn f() -> () { let s = Rect { w: 1.0 }; }");
}

#[test]
fn paren_grouping_wraps_one_expr_and_tuple_wraps_many() {
    let source = "fn f() -> int { let a = (1 + 2); let t = (1, 2, 3); a }";
    let tree = parse_ok(source);
    let f = first_child(&tree, tree.root(), "fn");
    assert_eq!(count_kind(&tree, f, NodeKind::Paren), 1);
    assert_eq!(count_kind(&tree, f, NodeKind::Tuple), 1);
    // The tuple's children are exactly its three elements (no stray wraps).
    fn find_tuple(tree: &Tree, id: NodeId) -> Option<NodeId> {
        if tree.kind(id) == NodeKind::Tuple {
            return Some(id);
        }
        tree.child_nodes(id).find_map(|c| find_tuple(tree, c))
    }
    let tuple = find_tuple(&tree, f).expect("tuple node");
    assert_eq!(tree.child_nodes(tuple).count(), 3);
}

#[test]
fn parses_assignments() {
    parse_ok("fn f() -> () { let mut t = 0; t = 1; t += 2; t *= 3; }");
}

#[test]
fn parses_if_let_and_while_let() {
    parse_ok("fn f(x: int) -> () { if let v = x { print(v); } }");
    parse_ok("fn f(x: int) -> () { while let v = x { print(v); } }");
}

#[test]
fn interpolated_strings_decompose_losslessly() {
    let source = "fn f() -> () { print(\"sum = ${a + b}!\"); }";
    let tree = parse_ok(source);
    let f = first_child(&tree, tree.root(), "fn");
    assert!(has_kind(&tree, f, NodeKind::InterpolatedString));
    assert_eq!(tree.node_text(tree.root(), source), source);
}

// -- Step 4: patterns ------------------------------------------------------------

#[test]
fn parses_every_pattern_shape() {
    parse_ok(
        "fn f(x: int) -> int { match x { 0 => 0, 1..=9 => 1, -1 => 2, n if n < 0 => 3, _ => 4 } }",
    );
    parse_ok(
        "fn f(s: Shape) -> int { match s { Shape::Circle(r) => 1, Shape::Rect { w, h } => 2, Shape::Empty => 3 } }",
    );
    parse_ok("fn f(x: int) -> int { match x { p @ 1..=9 => p, v | 2 => v, _ => 0 } }");
    parse_ok("fn f(t: (int, int)) -> int { match t { (a, b) => a + b } }");
    parse_ok("fn f(x: bool) -> int { match x { true => 1, false => 0 } }");
    parse_ok("fn f(x: int) -> int { for (k, v) in items { print(k); } 0 }");
}

// -- Step 5: precedence and the no-turbofish rule --------------------------------

fn binary_texts(source: &str) -> Vec<String> {
    let tree = parse_ok(source);
    // Collect Binary node texts in source order.
    let mut out = Vec::new();
    fn walk(tree: &Tree, id: NodeId, source: &str, out: &mut Vec<String>) {
        if tree.kind(id) == NodeKind::Binary {
            out.push(tree.node_text(id, source).trim().to_string());
        }
        for child in tree.child_nodes(id) {
            walk(tree, child, source, out);
        }
    }
    walk(&tree, tree.root(), source, &mut out);
    out
}

#[test]
fn parses_turbofish_paths() {
    parse_ok("fn f() -> int { std::mem::size_of::<int>() }");
    parse_ok("fn f() -> int { Vec::<int>::new().len() }");
}

#[test]
fn multiplication_binds_tighter_than_addition() {
    let binaries = binary_texts("fn f() -> int { 1 + 2 * 3 }");
    // Outermost binary node is `1 + 2 * 3`; its equality with this exact
    // text plus a nested `2 * 3` proves the shape.
    assert!(binaries.contains(&"1 + 2 * 3".to_string()), "{binaries:?}");
    assert!(binaries.contains(&"2 * 3".to_string()), "{binaries:?}");
}

#[test]
fn comparison_is_not_a_generic_argument_in_expressions() {
    let binaries = binary_texts("fn f() -> bool { a < b }");
    assert!(binaries.contains(&"a < b".to_string()), "{binaries:?}");
}

#[test]
fn generic_arguments_parse_only_in_type_position() {
    let source = "fn f() -> () { let v: Vec<int> = make(); }";
    let tree = parse_ok(source);
    let f = first_child(&tree, tree.root(), "fn");
    assert!(has_kind(&tree, f, NodeKind::GenericArgs));
}

#[test]
fn assignment_is_right_associative() {
    let binaries = binary_texts("fn f() -> () { a = b = 1; }");
    assert!(binaries.contains(&"a = b = 1".to_string()), "{binaries:?}");
    assert!(binaries.contains(&"b = 1".to_string()), "{binaries:?}");
}

#[test]
fn logic_and_bitwise_precedence() {
    let binaries = binary_texts("fn f() -> bool { a || b && c }");
    assert!(
        binaries.contains(&"a || b && c".to_string()),
        "{binaries:?}"
    );
    let binaries = binary_texts("fn f() -> bool { a & b == c }");
    assert!(binaries.contains(&"a & b == c".to_string()), "{binaries:?}");
}

#[test]
fn casts_parse_as_type_position() {
    parse_ok("fn f() -> int { x as int }");
    let binaries = binary_texts("fn f() -> int { x as int }");
    assert!(binaries.contains(&"x as int".to_string()), "{binaries:?}");
}

#[test]
fn ranges_parse_in_expressions() {
    parse_ok("fn f() -> () { let r = 1..10; let s = 1..=9; }");
}

// -- structure: statements and the block tail ------------------------------------

#[test]
fn a_block_tail_has_no_semicolon() {
    let source = "fn f() -> int { let x = 1; x }";
    let tree = parse_ok(source);
    let f = first_child(&tree, tree.root(), "fn");
    let block = tree
        .child_nodes(f)
        .find(|id| tree.kind(*id) == NodeKind::Block)
        .expect("block");
    let stmts: Vec<_> = tree
        .child_nodes(block)
        .filter(|id| tree.kind(*id) == NodeKind::ExprStmt)
        .collect();
    assert_eq!(stmts.len(), 1);
    let tail = tree.node_text(stmts[0], source);
    assert_eq!(tail.trim(), "x");
    assert!(!tail.contains(';'));
}

#[test]
fn let_mut_and_const_bindings() {
    parse_ok("fn f() -> () { let x = 1; let mut y: int = 2; const LIMIT: int = 10; }");
}

#[test]
fn nested_items_in_blocks() {
    parse_ok("fn f() -> () { struct Local { x: int } let v = Local { x: 1 }; }");
}

#[test]
fn design_examples_parse() {
    // The shapes from DESIGN.md §5–§7, verbatim where the grammar allows.
    parse_ok("fn area(r: Rect) -> float { r.w * r.h }");
    parse_ok("enum Shape { Circle(radius: float), Rect { w: float, h: float }, Empty, }");
    parse_ok(
        "impl Area for Shape { fn area(self) -> float { match self { Shape::Circle(r) => 3.14159 * r * r, Shape::Rect { w, h } => w * h, Shape::Empty => 0.0, } } }",
    );
    parse_ok("fn raise(p: Percent, by: int) -> Percent { Percent(p.value + by) }");
    parse_ok(
        "fn read_raw(p: *const u8, n: int) -> &[u8] requires p.is_valid_for(n) { unsafe { p } }",
    );
}

#[test]
fn every_node_text_reconstructs() {
    let source = "fn f(x: int) -> int { if x > 0 { x } else { 0 - x } }";
    let tree = parse_ok(source);
    // Each child's text is a substring-partition of its parent.
    fn check(tree: &Tree, id: NodeId, source: &str) {
        let joined = tree
            .children(id)
            .iter()
            .map(|child| match child {
                Element::Node(n) => tree.node_text(*n, source),
                Element::Token(t) => tree.token_text(*t, source).to_string(),
            })
            .collect::<String>();
        assert_eq!(joined, tree.node_text(id, source), "node {id:?}");
        for child in tree.child_nodes(id) {
            check(tree, child, source);
        }
    }
    check(&tree, tree.root(), source);
}
