// Phase 13 conformance: one check per strictness rule not already
// pinned by the crate suites (R1-R7, R10, R11, R13-R15 live in
// zyl-sema/zyl-fmt/zyl-lexer tests), deterministic mutation
// never-panics, and the book examples agreeing across engines.

use std::path::{Path, PathBuf};

fn tempdir(tag: &str) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "zyl-conformance-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn check_errors(source: &str) -> Vec<String> {
    let (_map, diagnostics) = zyl_driver::check::check_source("t.zyl", source);
    diagnostics
        .iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.0.to_string())
        .collect()
}

/// The four codes with no surface syntax are pinned by name: they stay
/// documented as reserved and no new code can quietly join the set.
/// Every other documented code is asserted by a test elsewhere.
#[test]
fn reserved_diagnostic_codes_are_exactly_four() {
    const DOC: &str = include_str!("../../../docs/DIAGNOSTICS.md");
    let mut documented = 0usize;
    let mut reserved: Vec<&str> = Vec::new();
    for line in DOC.lines() {
        if !line.starts_with("| `E") {
            continue;
        }
        documented += 1;
        let code = line.split('`').nth(1).unwrap_or_default();
        if line.contains("Reserved") || line.contains("currently unused") {
            reserved.push(code);
        }
    }
    assert!(documented >= 90, "documented codes: {documented}");
    assert_eq!(reserved, ["E0000", "E4002", "E4008", "E5006"]);

    // `let` requires an initialiser, so source cannot reach the
    // defensive use-before-init rule (it is E0001, not E4002).
    let errors = check_errors("fn f() -> int { let x: int; x }");
    assert!(errors.iter().any(|code| code == "E0001"), "{errors:?}");
    assert!(!errors.iter().any(|code| code == "E4002"), "{errors:?}");
}

#[test]
fn r8_user_types_move_by_default() {
    let errors = check_errors(
        "struct P { x: int }\nfn main() -> () { let p = P { x: 1 }; let q = p; print(p.x); }\n",
    );
    assert!(errors.iter().any(|code| code == "E4001"), "{errors:?}");
}

#[test]
fn r9_checked_overflow_faults_unchecked_wraps() {
    let dir = tempdir("r9");
    let checked = dir.join("checked.zyl");
    std::fs::write(
        &checked,
        "fn main() -> () { let x = 9223372036854775807; print(x + 1); }\n",
    )
    .unwrap();
    let outcome = zyl_driver::run::run_path(&checked, zyl_driver::run::Engine::Interp, Some(&[]))
        .unwrap_or_else(|_| panic!("checked program must produce an outcome"));
    assert_ne!(outcome.exit_code, 0, "overflow must fault");

    let unchecked = dir.join("unchecked.zyl");
    std::fs::write(
        &unchecked,
        "fn main() -> () { let x = 9223372036854775807; unchecked { print(x + 1); } }\n",
    )
    .unwrap();
    let outcome = zyl_driver::run::run_path(&unchecked, zyl_driver::run::Engine::Interp, Some(&[]))
        .unwrap_or_else(|_| panic!("unchecked program must run"));
    assert_eq!(outcome.exit_code, 0, "unchecked must not fault");
    assert_eq!(outcome.stdout.as_deref(), Some("-9223372036854775808"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn checked_div_overflow_faults_and_elided_div_by_zero_still_faults() {
    // Stage-3 range elision removes only the `MIN / -1` branch, and
    // only where proven impossible. `x` here is exactly MIN at the
    // division, so the site must stay checked and fault.
    let dir = tempdir("divovf");
    let checked = dir.join("checked.zyl");
    std::fs::write(
        &checked,
        "fn main() -> () { let x = -9223372036854775807 - 1; print(x / -1); }\n",
    )
    .unwrap();
    let outcome = zyl_driver::run::run_path(&checked, zyl_driver::run::Engine::Interp, Some(&[]))
        .unwrap_or_else(|_| panic!("checked div program must produce an outcome"));
    assert_ne!(outcome.exit_code, 0, "MIN / -1 must fault when checked");

    // Division by zero panics regardless of `checked` (the elision
    // proof for this site holds: the dividend is a positive constant),
    // so the fault survives elision.
    let zero = dir.join("zero.zyl");
    std::fs::write(
        &zero,
        "fn main() -> () { let mut b = 1; b -= 1; print(10 / b); }\n",
    )
    .unwrap();
    let outcome = zyl_driver::run::run_path(&zero, zyl_driver::run::Engine::Interp, Some(&[]))
        .unwrap_or_else(|_| panic!("div-by-zero program must produce an outcome"));
    assert_ne!(outcome.exit_code, 0, "division by zero must fault");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn r10_string_indexing_is_rejected() {
    let errors = check_errors("fn main() -> () { let s = \"hi\"; print(s[0]); }\n");
    assert!(errors.iter().any(|code| code == "E2021"), "{errors:?}");
}

#[test]
fn r12_mutable_globals_do_not_exist() {
    let errors =
        check_errors("static mut COUNTER: int = 0;\nfn main() -> () { print(COUNTER); }\n");
    assert!(!errors.is_empty(), "mutable globals must be rejected");
}

#[test]
fn r14_non_ascii_identifiers_are_rejected() {
    let errors = check_errors("fn main() -> () { let café = 1; print(café); }\n");
    assert!(errors.iter().any(|code| code == "E0009"), "{errors:?}");
}

#[test]
fn mutations_never_panic_the_compiler() {
    // Deterministic pseudo-random mutations (LCG) of corpus inputs:
    // every mutated text must yield diagnostics (or a clean check),
    // never a panic, and every diagnostic must render.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let mut state: u64 = 0x1234_5678_9abc_def0;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize
    };
    let alphabet: &[u8] = b"{}();=+-<>:intfletmutreturn";
    let mut checked = 0usize;
    let mut entries: Vec<PathBuf> = std::fs::read_dir(&root)
        .expect("corpus")
        .flatten()
        .map(|entry| entry.path().join("input.zyl"))
        .filter(|path| path.is_file())
        .collect();
    entries.sort();
    for input in entries.iter().take(8) {
        let original = std::fs::read_to_string(input).expect("corpus input");
        for _ in 0..20 {
            let mut bytes = original.clone().into_bytes();
            let mutations = 1 + next() % 4;
            for _ in 0..mutations {
                if bytes.is_empty() {
                    break;
                }
                let position = next() % bytes.len();
                match next() % 3 {
                    0 => bytes[position] = alphabet[next() % alphabet.len()],
                    1 => {
                        bytes.remove(position);
                    }
                    _ => {
                        let ch = alphabet[next() % alphabet.len()];
                        bytes.insert(position, ch);
                    }
                }
            }
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let (map, diagnostics) = zyl_driver::check::check_source("mut.zyl", &text);
            for diagnostic in &diagnostics {
                let _ = zyl_common::render::render_human(diagnostic, &map);
            }
            checked += 1;
        }
    }
    assert_eq!(checked, 160);
}

fn book_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/book")
}

#[test]
fn book_examples_agree_across_engines() {
    for name in ["hello", "collections", "concurrency"] {
        let program = book_dir().join(format!("{name}.zyl"));
        assert!(program.is_file(), "book example {name} exists");
        let interp =
            zyl_driver::run::run_path(&program, zyl_driver::run::Engine::Interp, Some(&[]))
                .unwrap_or_else(|_| panic!("interp book example"));
        assert_eq!(interp.exit_code, 0, "{name}: {}", interp.stderr);
        // Native: build to a temp exe and capture its stdout.
        if zyl_driver::link::native_link_available()
            && zyl_driver::link::find_runtime_archive().is_some()
        {
            let exe = program.with_extension("bookexe");
            let built = zyl_driver::run::build_path(
                &program,
                zyl_driver::run::EmitMode::Binary,
                Some(exe.clone()),
                false,
                false,
                None,
                None,
                None,
            );
            assert!(built.is_ok(), "{name} native build");
            let output = std::process::Command::new(&exe)
                .output()
                .expect("run native book example");
            assert_eq!(output.status.code(), Some(0), "{name}");
            let expected = std::fs::read_to_string(book_dir().join(format!("{name}.out")))
                .expect("book expectation");
            assert_eq!(
                String::from_utf8_lossy(&output.stdout),
                expected.as_str(),
                "{name} native output"
            );
            let _ = std::fs::remove_file(&exe);
        }
        // Recorded expectations keep the book honest.
        let expected = std::fs::read_to_string(book_dir().join(format!("{name}.out")))
            .expect("book expectation");
        assert_eq!(
            interp.stdout.as_deref(),
            Some(expected.as_str()),
            "{name} output drifted from the book"
        );
    }
}
