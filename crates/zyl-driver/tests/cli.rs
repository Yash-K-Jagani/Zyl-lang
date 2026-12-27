use std::path::PathBuf;
use std::process::Command;

fn zyl() -> Command {
    Command::new(env!("CARGO_BIN_EXE_zyl"))
}

#[test]
fn test_command_runs_directory_programs() {
    let dir = tempdir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ok.zyl"), "fn main() -> () { print(1); }\n").unwrap();
    std::fs::write(
        dir.join("bad.zyl"),
        "fn main() -> () { let x: int = \"s\"; }\n",
    )
    .unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["test", "--engine=interp", "."])
        .output()
        .expect("run zyl test");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("pass "), "{stdout}");
    assert!(stdout.contains("FAIL "), "{stdout}");
    assert!(stdout.contains("1 passed, 1 failed"), "{stdout}");

    std::fs::remove_file(dir.join("bad.zyl")).unwrap();
    let output = zyl()
        .current_dir(&dir)
        .args(["test", "--engine=interp", "."])
        .output()
        .expect("run zyl test clean");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("1 passed, 0 failed"), "{stdout}");
}

#[test]
fn workers_1_and_4_produce_the_same_trace_under_interp() {
    let dir = tempdir();
    std::fs::write(
        dir.join("a.zyl"),
        "fn main() -> () {\n    let mut n: std::thread::Nursery<int> = std::thread::Nursery::new();\n    n.spawn(|| 1);\n    n.spawn(|| 2);\n    n.spawn(|| 3);\n    n.spawn(|| 4);\n    let results = n.join_all();\n    let mut total = 0;\n    let mut i = 0;\n    while i < results.len() {\n        total = total + results[i];\n        print(results[i]);\n        i = i + 1;\n    }\n    print(total);\n}\n",
    )
    .unwrap();

    let mut traces = Vec::new();
    for workers in ["1", "4"] {
        let output = zyl()
            .current_dir(&dir)
            .args([
                "run",
                "--engine=interp",
                &format!("--workers={workers}"),
                "a.zyl",
            ])
            .output()
            .expect("run zyl with workers");
        assert_eq!(output.status.code(), Some(0), "workers={workers}");
        traces.push(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    assert_eq!(traces[0], traces[1], "traces differ: {traces:?}");
    assert_eq!(traces[0], "123410");

    // The flag is interp-only: native scheduling is the OS's.
    let output = zyl()
        .current_dir(&dir)
        .args(["run", "--workers=2", "a.zyl"])
        .output()
        .expect("run zyl native with workers");
    assert_eq!(output.status.code(), Some(2));
    // And the value is validated.
    let output = zyl()
        .current_dir(&dir)
        .args(["run", "--engine=interp", "--workers=0", "a.zyl"])
        .output()
        .expect("run zyl with workers=0");
    assert_eq!(output.status.code(), Some(2));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn jit_engine_runs_a_program_in_process() {
    let dir = tempdir();
    std::fs::write(
        dir.join("a.zyl"),
        "fn main() -> () {\n    let mut v: Vec<int> = Vec::new();\n    let mut i = 0;\n    while i < 5 {\n        v.push(i);\n        i = i + 1;\n    }\n    print(v.len());\n    print(v[4]);\n}\n",
    )
    .unwrap();
    let output = zyl()
        .current_dir(&dir)
        .args(["run", "--engine=jit", "a.zyl"])
        .output()
        .expect("run zyl jit");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stdout} {stderr}");
    assert_eq!(stdout, "54");
    assert!(!stderr.contains("note:"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn eprint_formats_like_print_on_stderr_without_a_newline() {
    let dir = tempdir();
    std::fs::write(
        dir.join("a.zyl"),
        "fn main() -> () {\n    print(\"out\");\n    eprint(\"i=\");\n    eprint(42);\n    eprint(\" u=\");\n    let u: u32 = 7;\n    eprint(u);\n    eprint(\" f=\");\n    eprint(1.5);\n    eprint(\" b=\");\n    eprint(true);\n    eprint(\" c=\");\n    eprint('x');\n    eprint(\"\\n\");\n}\n",
    )
    .unwrap();
    for engine in ["interp", "native", "jit"] {
        let output = zyl()
            .current_dir(&dir)
            .args(["run", &format!("--engine={engine}"), "a.zyl"])
            .output()
            .expect("run zyl");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{engine}: {stderr}");
        assert_eq!(stdout, "out", "{engine} stdout");
        assert_eq!(stderr, "i=42 u=7 f=1.5 b=true c=x\n", "{engine} stderr");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pgo_generate_and_consume_round_trip() {
    let dir = tempdir();
    std::fs::write(
        dir.join("a.zyl"),
        // The loop bound comes from stdin at runtime (EOF in this
        // harness, so 10) — a constant bound would be folded away
        // by O2 before the branch_weights assertion below could
        // see main's switches.
        "fn main() -> () {\n    let mut n = 10;\n    match std::io::read_line() {\n        Option::Some(s) => { n = s.len(); }\n        Option::None => {}\n    }\n    let mut s = 0;\n    let mut i = 0;\n    while i < n {\n        s = s + i;\n        i = i + 1;\n    }\n    print(s);\n}\n",
    )
    .unwrap();
    let exe = dir.join("loop.exe");
    let prof = dir.join("prof.txt");

    // Missing profile: a clear error, not a silent no-op.
    let output = zyl()
        .current_dir(&dir)
        .args([
            "build",
            &format!("--pgo={}", prof.display()),
            "a.zyl",
            "-o",
            "x.exe",
        ])
        .output()
        .expect("run zyl build with missing profile");
    assert_ne!(output.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cannot read PGO profile"), "{stderr}");

    // Instrumented build + run writes a profile with loop counts.
    let output = zyl()
        .current_dir(&dir)
        .args([
            "build",
            &format!("--pgo-generate={}", prof.display()),
            "a.zyl",
            "-o",
            &exe.display().to_string(),
        ])
        .output()
        .expect("run zyl build --pgo-generate");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let run = Command::new(&exe).output().expect("run instrumented");
    assert_eq!(run.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&run.stdout), "45");
    let text = std::fs::read_to_string(&prof).expect("profile written");
    assert!(text.contains("crate.main#"), "{text}");

    // Consuming the profile attaches branch weights to the IR.
    let output = zyl()
        .current_dir(&dir)
        .args([
            "build",
            "--emit=llvm-ir",
            &format!("--pgo={}", prof.display()),
            "a.zyl",
        ])
        .output()
        .expect("run zyl build --pgo");
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let ir = String::from_utf8_lossy(&output.stdout);
    assert!(ir.contains("branch_weights"), "{ir}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn panic_runs_drop_innermost_first_on_all_engines() {
    let dir = tempdir();
    std::fs::write(
        dir.join("a.zyl"),
        "struct Guard { c: char }\nimpl Drop for Guard { fn drop(&mut self) -> () { print(self.c); } }\nfn boom(v: Vec<int>) -> int {\n    let inner = Guard { c: 'b' };\n    v[99]\n}\nfn main() -> () {\n    let outer = Guard { c: 'a' };\n    let v: Vec<int> = Vec::new();\n    print(boom(v));\n}\n",
    )
    .unwrap();
    for engine in ["interp", "native", "jit"] {
        let output = zyl()
            .current_dir(&dir)
            .args(["run", &format!("--engine={engine}"), "a.zyl"])
            .output()
            .expect("run panic-drop program");
        assert_eq!(output.status.code(), Some(1), "{engine}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "ba",
            "{engine}: drops must run innermost first"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("panic: index out of bounds"),
            "{engine}: {stderr}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn panic_after_overwrite_drops_each_value_once_on_all_engines() {
    let dir = tempdir();
    std::fs::write(
        dir.join("a.zyl"),
        "struct D { id: int }\nimpl Drop for D { fn drop(&mut self) -> () { print(\"D\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let mut x = D { id: 1 };\n    x = D { id: 2 };\n    print(\"before \");\n    let zero = 0;\n    let v = 10 / zero;\n    print(v);\n}\n",
    )
    .unwrap();
    for engine in ["interp", "native", "jit"] {
        let output = zyl()
            .current_dir(&dir)
            .args(["run", &format!("--engine={engine}"), "a.zyl"])
            .output()
            .expect("run overwrite-panic program");
        assert_eq!(output.status.code(), Some(1), "{engine}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "D1 before D2 ",
            "{engine}: drop-on-assign and unwind must each drop once"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("panic: division by zero"),
            "{engine}: {stderr}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn assert_panic_drops_once_all_engines(name: &str, source: &str, expected_stdout: &str) {
    let dir = tempdir();
    std::fs::write(dir.join("a.zyl"), source).unwrap();
    for engine in ["interp", "native", "jit"] {
        let output = zyl()
            .current_dir(&dir)
            .args(["run", &format!("--engine={engine}"), "a.zyl"])
            .output()
            .expect("run panic-drop program");
        assert_eq!(
            output.status.code(),
            Some(1),
            "{name} [{engine}]: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            expected_stdout,
            "{name} [{engine}]: moved value must drop exactly once"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("panic: division by zero"),
            "{name} [{engine}]: {stderr}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn panic_after_struct_field_move_drops_moved_value_once() {
    assert_panic_drops_once_all_engines(
        "struct-field-move",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nstruct S { g: G }\nfn main() -> () {\n    let s = S { g: G { id: 4 } };\n    let g = s.g;\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v + g.id);\n}\n",
        "after G4 ",
    );
}

#[test]
fn panic_after_enum_payload_move_drops_moved_value_once() {
    assert_panic_drops_once_all_engines(
        "enum-payload-move",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let x: Option<G> = Option::Some(G { id: 7 });\n    let g = match x { Option::Some(v) => v, Option::None => G { id: 9 } };\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v + g.id);\n}\n",
        "after G7 ",
    );
}

#[test]
fn panic_after_large_array_element_move_drops_moved_value_once() {
    assert_panic_drops_once_all_engines(
        "array-element-move",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let a: [G; 2048] = [G { id: 8 }; 2048];\n    let g = a[10];\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v + g.id);\n}\n",
        "after G8 ",
    );
}

#[test]
fn panic_in_mut_ref_method_drops_owner_once() {
    assert_panic_drops_once_all_engines(
        "mut-ref-method",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nimpl G {\n    fn boom(&mut self) -> int {\n        print(\"in \");\n        let zero = 0;\n        10 / zero\n    }\n}\nfn main() -> () {\n    let mut g = G { id: 5 };\n    print(g.boom());\n    print(\"after \");\n}\n",
        "in G5 ",
    );
}

#[test]
fn panic_after_consuming_call_arg_drops_once() {
    assert_panic_drops_once_all_engines(
        "call-arg",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn boom(g: G) -> int {\n    print(\"in \");\n    let zero = 0;\n    g.id + 10 / zero\n}\nfn main() -> () {\n    let g = G { id: 5 };\n    print(boom(g));\n}\n",
        "in G5 ",
    );
}

#[test]
fn panic_during_later_argument_drops_earlier_temp_once() {
    assert_panic_drops_once_all_engines(
        "arg-order",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn f(g: G, x: int) -> int {\n    print(\"in \");\n    g.id + x\n}\nfn main() -> () {\n    print(\"start \");\n    let zero = 0;\n    let n = f(G { id: 5 }, 10 / zero);\n    print(n);\n}\n",
        "start G5 ",
    );
}

#[test]
fn panic_after_compound_reassignment_drops_result_once() {
    assert_panic_drops_once_all_engines(
        "compound-reassign",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"D\"); print(self.id); print(\" \"); } }\nimpl Add for G { fn add(self, other: G) -> G { G { id: self.id + other.id } } }\nfn main() -> () {\n    let mut g = G { id: 5 };\n    g += G { id: 6 };\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v + g.id);\n}\n",
        "D6 D5 after D11 ",
    );
}

#[test]
fn panic_after_vec_push_drops_element_once() {
    assert_panic_drops_once_all_engines(
        "vec-push",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let mut v: Vec<G> = Vec::new();\n    v.push(G { id: 1 });\n    print(\"before \");\n    let zero = 0;\n    let v2 = 10 / zero;\n    print(v2);\n}\n",
        "before G1 ",
    );
}

#[test]
fn panic_after_partial_tuple_move_drops_moved_value_once() {
    assert_panic_drops_once_all_engines(
        "partial-tuple-move",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let t = (G { id: 1 }, G { id: 2 });\n    let g = t.0;\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v + g.id);\n}\n",
        "after G1 G2 ",
    );
}

#[test]
fn panic_drops_untouched_tuple_fields_once() {
    assert_panic_drops_once_all_engines(
        "untouched-tuple",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let t = (G { id: 1 }, G { id: 2 });\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v);\n}\n",
        "after G1 G2 ",
    );
}

#[test]
fn panic_after_whole_tuple_move_drops_once() {
    assert_panic_drops_once_all_engines(
        "whole-tuple-move",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let t = (G { id: 1 }, G { id: 2 });\n    let u = t;\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v);\n}\n",
        "after G1 G2 ",
    );
}

#[test]
fn panic_after_tuple_literal_consumption_drops_once() {
    assert_panic_drops_once_all_engines(
        "tuple-literal-consumption",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let t = (G { id: 1 }, G { id: 2 });\n    let u = (t, G { id: 3 });\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v);\n}\n",
        "after G1 G2 G3 ",
    );
}

#[test]
fn panic_after_nested_tuple_field_move_drops_live_leaves_once() {
    assert_panic_drops_once_all_engines(
        "nested-tuple-field-move",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let t = ((G { id: 1 }, G { id: 2 }), G { id: 3 });\n    let pair = t.0;\n    let x = pair.1;\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v + x.id);\n}\n",
        "after G2 G1 G3 ",
    );
}

#[test]
fn panic_after_tuple_partial_move_and_replacement_drops_once() {
    assert_panic_drops_once_all_engines(
        "tuple-partial-replace",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn take(x: G) -> () {}\nfn main() -> () {\n    let mut t = (G { id: 1 }, G { id: 2 });\n    take(t.1);\n    t = (G { id: 3 }, G { id: 4 });\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v);\n}\n",
        "G2 G1 after G3 G4 ",
    );
}

#[test]
fn panic_drops_tuple_fields_in_declaration_order() {
    assert_panic_drops_once_all_engines(
        "tuple-declaration-order",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let t = (G { id: 1 }, G { id: 2 });\n    let later = G { id: 3 };\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v + later.id);\n}\n",
        "after G3 G1 G2 ",
    );
}

#[test]
fn panic_after_destructuring_wildcard_drops_each_live_value_once() {
    assert_panic_drops_once_all_engines(
        "destructure-wildcard",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let t = (G { id: 1 }, G { id: 2 });\n    let (a, _) = t;\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v + a.id);\n}\n",
        "after G2 G1 ",
    );
}

#[test]
fn panic_after_let_wildcard_drops_temp_once() {
    assert_panic_drops_once_all_engines(
        "let-wildcard",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let _ = G { id: 9 };\n    print(\"after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v);\n}\n",
        "after G9 ",
    );
}

#[test]
fn panic_in_match_arm_drops_binding_once() {
    assert_panic_drops_once_all_engines(
        "match-arm-panic",
        "struct G { id: int }\nimpl Drop for G { fn drop(&mut self) -> () { print(\"G\"); print(self.id); print(\" \"); } }\nenum E { V(G), W }\nfn main() -> () {\n    let e: E = E::V(G { id: 4 });\n    match e { E::V(a) => { print(\"arm \"); let zero = 0; let v = 1 / zero; print(v + a.id); }, E::W => {} }\n    print(\"after \");\n}\n",
        "arm G4 ",
    );
}

#[test]
fn panic_after_closure_capture_alias_drops_once() {
    let dir = tempdir();
    std::fs::write(
        dir.join("a.zyl"),
        "struct D { id: int }\nimpl Drop for D { fn drop(&mut self) -> () { print(\"D\"); print(self.id); print(\" \"); } }\nfn main() -> () {\n    let d = D { id: 1 };\n    let f = || { d.id };\n    print(\"call \");\n    print(f());\n    print(\" after \");\n    let zero = 0;\n    let v = 1 / zero;\n    print(v);\n}\n",
    )
    .unwrap();
    for engine in ["interp", "native", "jit"] {
        let output = zyl()
            .current_dir(&dir)
            .args(["run", &format!("--engine={engine}"), "a.zyl"])
            .output()
            .expect("run closure-capture panic program");
        assert_eq!(output.status.code(), Some(1), "{engine}");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "call 1 after D1 ",
            "{engine}: capture alias must not double-drop"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("panic: division by zero"),
            "{engine}: {stderr}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn doc_check_requires_doc_comments() {
    let dir = tempdir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("a.zyl"),
        "/// Documented.\npub fn documented() -> () {}\n\npub fn bare() -> () {}\n",
    )
    .unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["doc", "--check", "."])
        .output()
        .expect("run zyl doc --check");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{stdout} {stderr}");
    assert!(stderr.contains("bare"), "{stderr}");

    std::fs::write(
        dir.join("a.zyl"),
        "/// Documented.\npub fn documented() -> () {}\n\n/// Also documented.\npub fn bare() -> () {}\n",
    )
    .unwrap();
    let output = zyl()
        .current_dir(&dir)
        .args(["doc", "--check", "."])
        .output()
        .expect("run zyl doc --check clean");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("2 documented items"), "{stdout}");
}

#[test]
fn doctor_reports_the_toolchain_and_exits_zero() {
    let output = zyl().arg("doctor").output().expect("run zyl doctor");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "doctor failed: {stdout}");
    assert!(stdout.contains("zyl 1.0.0"));
    assert!(stdout.contains("target  "));
    assert!(stdout.contains("llvm    "));
    assert!(stdout.contains("(linked, in-process)"));
    assert!(stdout.contains("data layout:"));
    assert!(stdout.contains("clang   optional"));
}

#[test]
fn doctor_json_is_one_line() {
    let output = zyl()
        .args(["doctor", "--json"])
        .output()
        .expect("run zyl doctor --json");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(stdout.lines().count(), 1);
    assert!(stdout.contains("\"zyl\":\"1.0.0\""));
    assert!(stdout.contains("\"pinned\":\"23\""));
    assert!(stdout.contains("\"linked\":true"));
    assert!(stdout.contains("\"target_machine\":"));
}

#[test]
fn bindgen_generates_checkable_declarations() {
    let dir = tempdir();
    std::fs::write(
        dir.join("mini.h"),
        "typedef struct Point { int x; int y; } Point;\nint mini_add(int a, int b);\nconst char *mini_name(void);\n",
    )
    .unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["bindgen", "mini.h"])
        .output()
        .expect("run zyl bindgen");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("pub struct Point {"), "{stdout}");
    assert!(stdout.contains("x: i32,"), "{stdout}");
    assert!(
        stdout.contains("fn mini_add(a: i32, b: i32) -> i32;"),
        "{stdout}"
    );
    assert!(stdout.contains("fn mini_name() -> *const u8;"), "{stdout}");

    // The generated declarations must pass the checker unchanged.
    std::fs::write(dir.join("mini.zyl"), stdout.as_ref()).unwrap();
    let check = zyl()
        .current_dir(&dir)
        .args(["check", "mini.zyl"])
        .output()
        .expect("run zyl check");
    let check_stdout = String::from_utf8_lossy(&check.stdout);
    assert_eq!(check.status.code(), Some(0), "{check_stdout}");
}

#[test]
fn bindgen_rejects_macros_with_a_diagnostic() {
    let dir = tempdir();
    std::fs::write(dir.join("bad.h"), "#define ANSWER 42\nint f(void);\n").unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["bindgen", "bad.h"])
        .output()
        .expect("run zyl bindgen");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("error[E5011]"), "{stdout}");
    assert!(stdout.contains("`#define`"), "{stdout}");
}

#[test]
fn check_empty_file_is_a_valid_empty_module() {
    let dir = tempdir();
    let file = dir.join("empty.zyl");
    std::fs::write(&file, "").unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["check", "empty.zyl"])
        .output()
        .expect("run zyl check");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert_eq!(stdout.trim(), "checked 1 file, 0 errors, 0 warnings");
}

#[test]
fn check_json_carries_the_code_and_span() {
    let dir = tempdir();
    std::fs::write(dir.join("bad.zyl"), "let x = 1;\n").unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["check", "bad.zyl", "--json"])
        .output()
        .expect("run zyl check --json");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout.contains("\"code\":\"E0001\""));
    assert!(stdout.contains("\"file\":\"bad.zyl\""));
    assert!(stdout.contains("\"start\":0"));
}

#[test]
fn invalid_utf8_is_a_diagnostic_not_a_panic() {
    let dir = tempdir();
    std::fs::write(dir.join("bad.zyl"), [0xff, 0xfe, 0x00]).unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["check", "bad.zyl"])
        .output()
        .expect("run zyl check");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout.contains("error[E0001]: cannot read file"));
    assert!(!stderr.contains("panicked"));
}

#[test]
fn check_json_is_one_object_per_line() {
    let dir = tempdir();
    std::fs::write(dir.join("bad.zyl"), "fn f() -> int { missing }\n").unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["check", "bad.zyl", "--json"])
        .output()
        .expect("run zyl check --json");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    assert!(stdout.starts_with('{') && stdout.trim_end().ends_with('}'));
    assert!(stdout.contains("\"code\":\"E1002\""), "{stdout}");
}

#[test]
fn check_multiple_files_and_warning_count() {
    let dir = tempdir();
    std::fs::write(dir.join("a.zyl"), "fn a() -> int { 1 }\n").unwrap();
    std::fs::write(
        dir.join("b.zyl"),
        "enum E { A, B }\nfn b(e: E) -> int { match e { E::A => 1, _ => 2 } }\n",
    )
    .unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["check", "a.zyl", "b.zyl"])
        .output()
        .expect("run zyl check on two files");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(
        stdout.contains("checked 2 files, 0 errors, 1 warnings"),
        "{stdout}"
    );
}

#[test]
fn warm_cache_covers_every_file_in_a_crate() {
    let dir = tempdir();
    let src = dir.join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        dir.join("zyl.toml"),
        "name = \"multi\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    std::fs::write(
        src.join("main.zyl"),
        "mod math;\nfn main() -> () {\n    print(math::twice(21));\n}\n",
    )
    .unwrap();
    std::fs::write(
        src.join("math.zyl"),
        "pub fn twice(x: int) -> int {\n    x * 2\n}\n",
    )
    .unwrap();
    let cache = dir.join("cache");

    for pass in ["cold", "warm"] {
        let output = zyl()
            .current_dir(&dir)
            .env("ZYL_CACHE_DIR", &cache)
            .args(["check", "."])
            .output()
            .expect("run zyl check");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.code(), Some(0), "{pass}: {stdout}");
    }

    // A body-only edit in a non-root module must be caught by the warm
    // path: the skeleton is unchanged, so only the body fingerprints
    // decide what gets rechecked.
    std::fs::write(
        src.join("math.zyl"),
        "pub fn twice(x: int) -> int {\n    x * true\n}\n",
    )
    .unwrap();
    let output = zyl()
        .current_dir(&dir)
        .env("ZYL_CACHE_DIR", &cache)
        .args(["check", "."])
        .output()
        .expect("run zyl check after edit");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("E2002"), "{stdout}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fmt_stdout_prints_the_canonical_form() {
    let dir = tempdir();
    std::fs::write(dir.join("a.zyl"), "fn f(x:int)->int{x}").unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["fmt", "a.zyl", "--stdout"])
        .output()
        .expect("run zyl fmt --stdout");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert_eq!(stdout, "fn f(x: int) -> int {\n    x\n}\n");
    // --stdout must not modify the file.
    assert_eq!(
        std::fs::read_to_string(dir.join("a.zyl")).unwrap(),
        "fn f(x:int)->int{x}"
    );
}

#[test]
fn fmt_check_exits_one_and_reports_hunks() {
    let dir = tempdir();
    std::fs::write(dir.join("a.zyl"), "fn f(x:int)->int{x}").unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["fmt", "a.zyl", "--check"])
        .output()
        .expect("run zyl fmt --check");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("a.zyl: would reformat ("), "{stdout}");
    assert!(stdout.contains("hunks)"), "{stdout}");
}

#[test]
fn fmt_rewrites_in_place_then_check_passes() {
    let dir = tempdir();
    let file = dir.join("a.zyl");
    std::fs::write(&file, "fn f(x:int)->int{x}").unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["fmt", "a.zyl"])
        .output()
        .expect("run zyl fmt");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("formatted 1 file"), "{stdout}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "fn f(x: int) -> int {\n    x\n}\n"
    );

    let check = zyl()
        .current_dir(&dir)
        .args(["fmt", "a.zyl", "--check"])
        .output()
        .expect("run zyl fmt --check after fmt");
    assert_eq!(check.status.code(), Some(0));
}

#[test]
fn fmt_broken_file_is_a_diagnostic_not_a_rewrite() {
    let dir = tempdir();
    let file = dir.join("bad.zyl");
    let source = "fn f() -> () { let x = ; }";
    std::fs::write(&file, source).unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["fmt", "bad.zyl"])
        .output()
        .expect("run zyl fmt on broken file");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("error[E"), "{stdout}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), source);
}

#[test]
fn fmt_directory_formats_every_file() {
    let dir = tempdir();
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.zyl"), "fn f(x:int)->int{x}").unwrap();
    std::fs::write(dir.join("sub/b.zyl"), "fn g(y:int)->int{y}").unwrap();
    std::fs::write(dir.join("notes.txt"), "not zyl").unwrap();

    // --check over the directory reports the unformatted files.
    let output = zyl()
        .current_dir(&dir)
        .args(["fmt", "--check", "."])
        .output()
        .expect("run zyl fmt --check on directory");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("a.zyl: would reformat ("), "{stdout}");
    assert!(stdout.contains("b.zyl: would reformat ("), "{stdout}");

    // In-place formatting rewrites both, then --check passes.
    let output = zyl()
        .current_dir(&dir)
        .args(["fmt", "."])
        .output()
        .expect("run zyl fmt on directory");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("formatted 2 files"), "{stdout}");
    assert_eq!(
        std::fs::read_to_string(dir.join("a.zyl")).unwrap(),
        "fn f(x: int) -> int {\n    x\n}\n"
    );
    let check = zyl()
        .current_dir(&dir)
        .args(["fmt", "--check", "."])
        .output()
        .expect("run zyl fmt --check after directory fmt");
    assert_eq!(check.status.code(), Some(0));

    // --stdout with a directory is a usage error, not a concat.
    let output = zyl()
        .current_dir(&dir)
        .args(["fmt", "--stdout", "."])
        .output()
        .expect("run zyl fmt --stdout on directory");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn unknown_command_is_usage() {
    let output = zyl().arg("nope").output().expect("run zyl nope");
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn run_on_a_missing_file_is_a_diagnostic() {
    let output = zyl()
        .args(["run", "nope.zyl"])
        .output()
        .expect("run zyl run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("error[E"), "{stdout}");
}

#[test]
fn explain_prints_the_contract_row_and_refuses_unknown_codes() {
    let output = zyl()
        .args(["explain", "E2002"])
        .output()
        .expect("run explain");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("E2002"), "{stdout}");
    assert!(stdout.contains("Operator operands"), "{stdout}");

    let output = zyl()
        .args(["explain", "E9999"])
        .output()
        .expect("run explain unknown");
    assert_eq!(output.status.code(), Some(1));
}

#[test]
fn fix_applies_the_structured_fix_then_checks_clean() {
    let dir = tempdir();
    let file = dir.join("seeded.zyl");
    std::fs::write(
        &file,
        "fn f() -> int {\n    let x = 1;\n    x;\n}\nfn main() -> () { print(f()); }\n",
    )
    .unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["fix", "seeded.zyl"])
        .output()
        .expect("run zyl fix");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stdout} {stderr}");
    let fixed = std::fs::read_to_string(&file).unwrap();
    assert!(fixed.contains("    x\n"), "{fixed}");

    let output = zyl()
        .current_dir(&dir)
        .args(["check", "seeded.zyl"])
        .output()
        .expect("run zyl check after fix");
    assert_eq!(output.status.code(), Some(0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fix_refuses_paths_outside_the_workspace() {
    let dir = tempdir();
    let other = tempdir();
    let file = other.join("seeded.zyl");
    std::fs::write(&file, "fn main() -> () {}\n").unwrap();

    let output = zyl()
        .current_dir(&dir)
        .arg("fix")
        .arg(&file)
        .output()
        .expect("run zyl fix outside");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("outside the workspace"), "{stderr}");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&other);
}

#[test]
fn fix_application_refuses_stale_text() {
    use zyl_common::{Edit, FileId, Fix, Span};
    let fix = Fix {
        description: "remove the ;".to_string(),
        edits: vec![Edit {
            span: Span::new(FileId(0), 5, 6),
            expected: ";".to_string(),
            replacement: String::new(),
        }],
    };
    // The file changed since the check: `;` became `:` at the span.
    let stale = "let y:";
    let error = zyl_driver::fix::apply_fix(stale, &fix).expect_err("must refuse");
    assert!(error.contains("expected"), "{error}");
    // Matching text applies cleanly.
    let fresh = zyl_driver::fix::apply_fix("let x;", &fix).expect("applies");
    assert_eq!(fresh, "let x");
}

#[test]
fn query_callers_impls_effects_and_type() {
    let dir = tempdir();
    std::fs::write(
        dir.join("probe.zyl"),
        concat!(
            "trait Greeter { fn greet(&self) -> int; }\n",
            "struct Loud { }\n",
            "impl Greeter for Loud { fn greet(&self) -> int { 7 } }\n",
            "unsafe fn dangerous() -> int requires true { 1 }\n",
            "fn parse() -> int { 3 }\n",
            "fn use_it() -> int { let g = Loud { }; g.greet() + parse() }\n",
            "fn main() -> () { print(use_it()); print(parse()); }\n",
        ),
    )
    .unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["query", "callers", "parse", "probe.zyl", "--json"])
        .output()
        .expect("run query callers");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(
        stdout.contains("\"span\":{\"file\":\"probe.zyl\""),
        "{stdout}"
    );
    assert!(stdout.contains("crate.use_it"), "{stdout}");
    assert!(stdout.contains("crate.main"), "{stdout}");

    let output = zyl()
        .current_dir(&dir)
        .args(["query", "impls", "Greeter", "probe.zyl"])
        .output()
        .expect("run query impls");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("Loud impl Greeter"), "{stdout}");

    let output = zyl()
        .current_dir(&dir)
        .args(["query", "effects", "dangerous", "probe.zyl", "--json"])
        .output()
        .expect("run query effects");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("unsafe=true"), "{stdout}");
    assert!(stdout.contains("requires=true"), "{stdout}");

    // Byte offset of `parse()` call inside use_it.
    let text = std::fs::read_to_string(dir.join("probe.zyl")).unwrap();
    let offset = text.rfind("parse()").unwrap();
    let target = format!("probe.zyl:{offset}");
    let output = zyl()
        .current_dir(&dir)
        .args(["query", "type", &target, "--json"])
        .output()
        .expect("run query type");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("\"detail\":\"int\""), "{stdout}");

    let output = zyl()
        .current_dir(&dir)
        .args(["query", "callers", "nope", "probe.zyl"])
        .output()
        .expect("run query unknown");
    assert_eq!(output.status.code(), Some(1));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn json_surfaces_for_run_test_and_build() {
    let dir = tempdir();
    std::fs::write(dir.join("ok.zyl"), "fn main() -> () { print(1); }\n").unwrap();
    std::fs::write(
        dir.join("bad.zyl"),
        "fn main() -> () { let x: int = \"s\"; }\n",
    )
    .unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["run", "--engine=interp", "--json", "ok.zyl"])
        .output()
        .expect("run --json");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("\"exit_code\":0"), "{stdout}");
    assert!(stdout.contains("\"schema\":1"), "{stdout}");

    let output = zyl()
        .current_dir(&dir)
        .args(["test", "--engine=interp", "--json", "."])
        .output()
        .expect("test --json");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(stdout.starts_with('['), "{stdout}");
    assert!(stdout.contains("\"pass\":true"), "{stdout}");
    assert!(stdout.contains("\"diagnostics\":["), "{stdout}");

    if zyl_driver::link::native_link_available()
        && zyl_driver::link::find_runtime_archive().is_some()
    {
        let output = zyl()
            .current_dir(&dir)
            .args(["build", "--json", "ok.zyl", "-o", "ok.bin"])
            .output()
            .expect("build --json");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.code(), Some(0), "{stdout}");
        assert!(stdout.contains("\"schema\":1"), "{stdout}");
        assert!(stdout.contains("\"output\":"), "{stdout}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn completions_and_man_come_from_the_command_table() {
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let output = zyl()
            .args(["completions", shell])
            .output()
            .expect("run completions");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(output.status.code(), Some(0), "{shell}: {stdout}");
        for command in ["check", "query", "explain", "fix", "build"] {
            assert!(stdout.contains(command), "{shell}: {stdout}");
        }
    }
    let output = zyl()
        .args(["completions", "tcsh"])
        .output()
        .expect("run completions bad shell");
    assert_eq!(output.status.code(), Some(2));

    let output = zyl().args(["man"]).output().expect("run man");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.starts_with(".TH ZYL 1"), "{stdout}");
    assert!(stdout.contains("query"), "{stdout}");

    let output = zyl().args(["grammar"]).output().expect("run grammar");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("source.zyl"), "{stdout}");
    assert!(stdout.contains("unchecked"), "{stdout}");
    assert!(stdout.contains("i128"), "{stdout}");
}

#[test]
fn new_project_runs_and_builds_without_an_explicit_file() {
    let dir = tempdir();
    let created = zyl()
        .current_dir(&dir)
        .args(["new", "hello"])
        .output()
        .expect("run zyl new");
    assert_eq!(created.status.code(), Some(0));

    let project = dir.join("hello");
    for engine in ["native", "jit", "interp"] {
        let output = zyl()
            .current_dir(&project)
            .args(["run", &format!("--engine={engine}")])
            .output()
            .expect("run zyl run in new project");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{engine}: {stdout} {stderr}");
        assert_eq!(stdout, "hello, zyl", "{engine}: {stdout} {stderr}");
    }

    let formatted = zyl()
        .current_dir(&project)
        .args(["fmt", "--check", "src/main.zyl"])
        .output()
        .expect("check new project formatting");
    assert_eq!(
        formatted.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&formatted.stdout)
    );

    let built = zyl()
        .current_dir(&project)
        .args(["build", "--offline"])
        .output()
        .expect("run zyl build in new project");
    assert_eq!(
        built.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let exe = project.join(if cfg!(windows) { "main.exe" } else { "main" });
    assert!(exe.is_file(), "missing {}", exe.display());
    let output = Command::new(&exe).output().expect("run built hello");
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "hello, zyl");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn package_flow_new_add_lock_audit_and_drift() {
    let dir = tempdir();
    // A path dependency and a local registry entry.
    let lib = dir.join("libtext");
    std::fs::create_dir_all(lib.join("src")).unwrap();
    std::fs::write(
        lib.join("zyl.toml"),
        "[package]\nname = \"text\"\nversion = \"1.2\"\nedition = \"2027\"\n",
    )
    .unwrap();
    std::fs::write(
        lib.join("src").join("lib.zyl"),
        "pub fn shout() -> int { 1 }\n",
    )
    .unwrap();
    let registry_text = dir.join("registry").join("text").join("1.2");
    std::fs::create_dir_all(registry_text.join("src")).unwrap();
    std::fs::copy(lib.join("zyl.toml"), registry_text.join("zyl.toml")).unwrap();
    std::fs::copy(
        lib.join("src").join("lib.zyl"),
        registry_text.join("src").join("lib.zyl"),
    )
    .unwrap();

    let output = zyl()
        .current_dir(&dir)
        .args(["new", "demo"])
        .output()
        .expect("run new");
    assert_eq!(output.status.code(), Some(0));

    let demo = dir.join("demo");
    let env_registry = dir.join("registry");
    let run_in_demo = |args: &[&str]| {
        zyl()
            .current_dir(&demo)
            .env("ZYL_REGISTRY", &env_registry)
            .args(args)
            .output()
            .expect("run zyl in demo")
    };

    let output = run_in_demo(&["add", "text@1.2"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = run_in_demo(&["lock", "--check"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );

    // Tamper with the registry copy: the lock must drift.
    let lib_file = registry_text.join("src").join("lib.zyl");
    let original = std::fs::read_to_string(&lib_file).unwrap();
    std::fs::write(&lib_file, format!("{original}// tampered\n")).unwrap();
    let output = run_in_demo(&["lock", "--check"]);
    assert_eq!(output.status.code(), Some(1), "drift must fail");
    std::fs::write(&lib_file, &original).unwrap();

    let output = run_in_demo(&["audit"]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(demo.join("zyl.sbom.json").is_file());

    let output = run_in_demo(&["cache", "verify"]);
    assert_eq!(output.status.code(), Some(0));
    let output = run_in_demo(&["cache", "verify"]);
    assert_eq!(output.status.code(), Some(0), "second verify matches");

    let output = run_in_demo(&["remove", "text"]);
    assert_eq!(output.status.code(), Some(0));
    let lock = std::fs::read_to_string(demo.join("zyl.lock")).unwrap();
    assert!(!lock.contains("text"), "{lock}");

    // Dependency sources wire into builds: crate::<dep>::item resolves.
    let output = run_in_demo(&["add", "text@1.2"]);
    assert_eq!(output.status.code(), Some(0));
    std::fs::write(
        demo.join("src").join("main.zyl"),
        "fn main() -> () { print(crate::text::shout() + 41); }\n",
    )
    .unwrap();
    let output = run_in_demo(&["run", "--engine=interp", "src/main.zyl"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert_eq!(stdout, "42");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rc_capture_across_threads_is_e4011() {
    let dir = tempdir();
    let file = dir.join("race.zyl");
    std::fs::write(
        &file,
        "fn main() -> () {\n    let rc = std::rc::Rc::new(41);\n    let h = std::thread::spawn(|| *rc.get());\n    print(h.join());\n}\n",
    )
    .unwrap();
    let output = zyl()
        .current_dir(&dir)
        .args(["check", "race.zyl"])
        .output()
        .expect("run check race");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(stdout.contains("E4011"), "{stdout}");
    assert!(
        stdout.contains("cannot be sent between threads"),
        "{stdout}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn why_type_reports_annotation_and_inference() {
    let dir = tempdir();
    let source = "fn main() -> () {\n    let mut v: Vec<int> = Vec::new();\n    v.push(1);\n    let w = 2;\n    print(w + v.len());\n}\n";
    std::fs::write(dir.join("p.zyl"), source).unwrap();
    let run = |offset: usize| {
        let output = zyl()
            .current_dir(&dir)
            .args(["query", "why-type", &format!("p.zyl:{offset}"), "--json"])
            .output()
            .expect("run why-type");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    let push_at = source.find("v.push").unwrap();
    let out = run(push_at);
    assert!(out.contains("Vec<int>"), "{out}");
    assert!(out.contains("declared as `Vec<int>`"), "{out}");
    let w_at = source.rfind("print(w").unwrap();
    let out = run(w_at);
    assert!(out.contains("inferred"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn borrowed_string_methods_and_temporary_str_coercion_agree_across_engines() {
    let dir = tempdir();
    let source = r#"enum Tag {
    Text(string),
    Count(int),
}

fn make() -> string {
    let mut s = "ab".to_string();
    s.push('c');
    s
}

fn take(text: &str) -> int {
    text.len()
}

fn clone_tag(t: &Tag) -> string {
    match t {
        Tag::Text(s) => s.to_string(),
        Tag::Count(_) => "count".to_string(),
    }
}

fn main() -> () {
    print(take(make()));
    print("\n");
    let mut original = "x".to_string();
    original.push('y');
    let tag = Tag::Text(original);
    let mut copy = clone_tag(&tag);
    copy.push('!');
    print(copy.as_str());
    print(" ");
    match &tag {
        Tag::Text(s) => print(s.as_str()),
        Tag::Count(_) => print("count"),
    }
    print("\n");
    let owned = make();
    let view = owned.as_str();
    print(view.trim());
    print(" ");
    print(view.as_str().trim().len());
    print("\n");
    let mut source = "  hi  ".to_string();
    let mut trimmed = source.as_str().trim().to_string();
    trimmed.push('?');
    print(trimmed.as_str());
    print("\n");
}
"#;
    std::fs::write(dir.join("strings.zyl"), source).unwrap();
    let expected = "3\nxy! xy\nabc 3\nhi?\n";
    for engine in ["interp", "native", "jit"] {
        let output = zyl()
            .current_dir(&dir)
            .args(["run", &format!("--engine={engine}"), "strings.zyl"])
            .output()
            .expect("run borrowed-string program");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{engine}: {stdout} {stderr}");
        assert_eq!(stdout, expected, "{engine}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn map_string_keys_and_mutable_borrows_agree_across_engines() {
    let dir = tempdir();
    let source = r#"fn bump(map: &mut Map<string, int>, key: &str) -> () {
    match map.get(key.to_string()) {
        Option::Some(v) => {
            let next = *v + 1;
            map.insert(key.to_string(), next);
        }
        Option::None => {
            map.insert(key.to_string(), 1);
        }
    }
}

fn main() -> () {
    let mut m: Map<string, int> = Map::new();
    let mut k = "he".to_string();
    k.push_str("llo");
    m.insert(k, 1);
    let mut k2 = "hel".to_string();
    k2.push_str("lo");
    match m.insert(k2, 2) {
        Option::Some(v) => print(v),
        Option::None => print(0),
    }
    print(" ");
    let mut k3 = "".to_string();
    k3.push_str("hello");
    match m.get(k3) {
        Option::Some(v) => print(*v),
        Option::None => print(0),
    }
    print(" ");
    m.insert("".to_string(), 9);
    match m.get("".to_string()) {
        Option::Some(v) => print(*v),
        Option::None => print(0),
    }
    print(" ");
    let mut s: Map<string, int> = Map::new();
    bump(&mut s, "the");
    bump(&mut s, "cat");
    bump(&mut s, "the");
    print(s.len());
    print(" ");
    match s.get("the".to_string()) {
        Option::Some(v) => print(*v),
        Option::None => print(0),
    }
    print(" ");
    print(s.contains("cat".to_string()));
    print(" ");
    let mut v: Map<&str, int> = Map::new();
    let mut vk = "al".to_string();
    vk.push_str("pha");
    v.insert(vk, 7);
    let mut vp = "alph".to_string();
    vp.push_str("a");
    match v.get(vp) {
        Option::Some(x) => print(*x),
        Option::None => print(0),
    }
    print("\n");
}
"#;
    std::fs::write(dir.join("map_keys.zyl"), source).unwrap();
    let expected = "1 2 9 2 2 true 7\n";
    for engine in ["interp", "native", "jit"] {
        let output = zyl()
            .current_dir(&dir)
            .args(["run", &format!("--engine={engine}"), "map_keys.zyl"])
            .output()
            .expect("run map-key program");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{engine}: {stdout} {stderr}");
        assert_eq!(stdout, expected, "{engine}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn zjson_example_formats_queries_validates_and_rewrites() {
    let dir = tempdir();
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples/zjson");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    for name in ["zyl.toml", "sample.json"] {
        std::fs::copy(example.join(name), dir.join(name)).unwrap();
    }
    for name in ["main.zyl", "format.zyl", "query.zyl"] {
        std::fs::copy(example.join("src").join(name), dir.join("src").join(name)).unwrap();
    }

    let output = zyl()
        .current_dir(&dir)
        .args(["check", "src/main.zyl"])
        .output()
        .expect("check zjson");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(0), "{stdout}");
    assert!(stdout.contains("0 errors, 0 warnings"), "{stdout}");

    let pretty = "{\n  \"name\": \"zyl\",\n  \"version\": 1,\n  \"tags\": [\n    \"strict\",\n    \"verified\",\n    \"self-hosted\"\n  ],\n  \"owner\": {\n    \"name\": \"Yash\",\n    \"active\": true\n  },\n  \"items\": [\n    {\n      \"id\": 1,\n      \"ok\": true\n    },\n    {\n      \"id\": 2,\n      \"ok\": false\n    }\n  ],\n  \"empty\": [],\n  \"nothing\": null\n}\n";
    let compact = "{\"name\":\"zyl\",\"version\":1,\"tags\":[\"strict\",\"verified\",\"self-hosted\"],\"owner\":{\"name\":\"Yash\",\"active\":true},\"items\":[{\"id\":1,\"ok\":true},{\"id\":2,\"ok\":false}],\"empty\":[],\"nothing\":null}\n";

    let run_zjson = |args: &[&str]| {
        let mut command = zyl();
        command
            .current_dir(&dir)
            .args(["run", "--engine=native", "src/main.zyl", "--"])
            .args(args);
        command.output().expect("run zjson")
    };

    let output = run_zjson(&["format", "sample.json"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), pretty);

    let output = run_zjson(&["minify", "sample.json"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), compact);

    let output = run_zjson(&["get", "owner.name", "sample.json"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "\"Yash\"\n");

    let output = run_zjson(&["get", "items[1].id", "sample.json"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "2\n");

    let output = run_zjson(&["validate", "sample.json"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");

    let output = run_zjson(&["get", "owner.missing", "sample.json"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("no value at `owner.missing`"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run_zjson(&["validate", "missing.json"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("cannot read `missing.json`"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run_zjson(&[]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("usage: zjson"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    std::fs::write(dir.join("bad.json"), "{\"a\":}").unwrap();
    let output = run_zjson(&["validate", "bad.json"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("invalid JSON: unexpected character"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let output = run_zjson(&["format", "--write", "sample.json"]);
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "");
    assert_eq!(
        std::fs::read_to_string(dir.join("sample.json")).unwrap(),
        pretty
    );

    if zyl_driver::link::native_link_available()
        && zyl_driver::link::find_runtime_archive().is_some()
    {
        let exe = dir.join(if cfg!(windows) {
            "zjson-test.exe"
        } else {
            "zjson-test"
        });
        let output = zyl()
            .current_dir(&dir)
            .args([
                "build",
                "--offline",
                "src/main.zyl",
                "-o",
                exe.to_string_lossy().as_ref(),
            ])
            .output()
            .expect("build zjson");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{stderr}");
        let output = Command::new(&exe)
            .current_dir(&dir)
            .args(["format", "sample.json"])
            .output()
            .expect("run built zjson");
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(String::from_utf8_lossy(&output.stdout), pretty);
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn map_swiss_fixture_agrees_across_engines_including_jit() {
    let program = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/std/map_swiss.zyl");
    let expected = std::fs::read(program.with_extension("out")).unwrap();
    for engine in ["interp", "native", "jit"] {
        let output = zyl()
            .args([
                "run",
                &format!("--engine={engine}"),
                program.to_str().unwrap(),
            ])
            .output()
            .expect("run map swiss fixture");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{engine}: {stdout} {stderr}");
        assert_eq!(output.stdout, expected, "{engine} stdout");
    }
}

#[test]
fn sort_stability_agrees_across_engines() {
    let program = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/std/sort_stability.zyl");
    let expected = std::fs::read(program.with_extension("out")).unwrap();
    for engine in ["interp", "native", "jit"] {
        let output = zyl()
            .args([
                "run",
                &format!("--engine={engine}"),
                program.to_str().unwrap(),
            ])
            .output()
            .expect("run sort stability program");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{engine}: {stdout} {stderr}");
        assert_eq!(output.stdout, expected, "{engine} stdout");
    }
}

fn tempdir() -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let base = std::env::temp_dir().join(format!(
        "zyl-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&base).unwrap();
    base
}
