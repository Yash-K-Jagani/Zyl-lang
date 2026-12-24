//! Self-hosting bootstrap gate: the stage-1 lexer written in Zyl must
//! classify the same bytes as the stage-0 Rust lexer, token by token,
//! over the whole checked-in corpus.
//!
//! `bootstrap/src/lexer.zyl` prints `@@ path` then one
//! `Kind<TAB>start<TAB>end` line per token (including trivia and Eof).
//! This test lexes the same files with `zyl_lexer` and requires an
//! identical stream, so every token boundary and kind is pinned.

use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn corpus() -> Vec<PathBuf> {
    let mut files = Vec::new();
    for dir in ["tests/std", "crates/zyl-stdlib/src", "bootstrap/src"] {
        let dir = repo_root().join(dir);
        let mut entries: Vec<PathBuf> = std::fs::read_dir(&dir)
            .unwrap_or_else(|error| panic!("read_dir {}: {error}", dir.display()))
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|ext| ext == "zyl"))
            .collect();
        entries.sort();
        files.extend(entries);
    }
    files
}

fn expected_stream(path: &Path) -> String {
    let source = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let (tokens, diagnostics) = zyl_lexer::lex(&source, zyl_common::FileId(0));
    assert!(
        diagnostics.is_empty(),
        "corpus file {} does not lex cleanly: {diagnostics:?}",
        path.display()
    );
    let mut out = format!("@@ {}\n", path.display());
    for token in &tokens {
        out.push_str(&format!(
            "{:?}\t{}\t{}\n",
            token.kind, token.span.start, token.span.end
        ));
    }
    out
}

/// The first line where two streams disagree, with file context.
fn describe_mismatch(expected: &str, actual: &str) -> String {
    let mut file = "<before first header>";
    let expected_lines: Vec<&str> = expected.lines().collect();
    let actual_lines: Vec<&str> = actual.lines().collect();
    let shared = expected_lines.len().min(actual_lines.len());
    for (index, (want, got)) in expected_lines.iter().zip(actual_lines.iter()).enumerate() {
        if want.starts_with("@@ ") {
            file = want;
        }
        if want != got {
            let from = index.saturating_sub(4);
            let to = (index + 4).min(shared);
            return format!(
                "first mismatch for {file} at line {} (expected {} lines, actual {} lines)\n\
                 expected: {want}\n     got: {got}\n\
                 --- expected ---\n{}\n--- actual ---\n{}",
                index + 1,
                expected_lines.len(),
                actual_lines.len(),
                expected_lines[from..to].join("\n"),
                actual_lines[from..to].join("\n"),
            );
        }
    }
    if expected_lines.len() == actual_lines.len() {
        "streams are equal but text differs (line-ending difference?)".to_string()
    } else {
        format!(
            "prefix agrees; expected {} lines, actual {} lines (extra tail expected: {:?}, actual: {:?})",
            expected_lines.len(),
            actual_lines.len(),
            expected_lines.get(shared).copied(),
            actual_lines.get(shared).copied(),
        )
    }
}

/// Build a bootstrap program for the gate and return its executable path.
fn build_bootstrap(source: &str, name: &str) -> std::path::PathBuf {
    let program = repo_root().join(source);
    let dir = std::env::temp_dir().join("zyl-bootstrap-gate");
    std::fs::create_dir_all(&dir).expect("create bootstrap scratch dir");
    let exe = dir.join(if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    });
    match zyl_driver::run::build_path(
        &program,
        zyl_driver::run::EmitMode::Binary,
        Some(exe.clone()),
        false,
        false,
        None,
        None,
        None,
    ) {
        Ok(outcome) => assert_eq!(
            outcome.exit_code, 0,
            "bootstrap program {source} build failed:\n{}",
            outcome.stderr
        ),
        Err(zyl_driver::run::Failure::Diagnostics(_, diagnostics)) => {
            panic!("bootstrap program {source} does not check: {diagnostics:?}")
        }
        Err(zyl_driver::run::Failure::Internal(message)) => {
            panic!("bootstrap program {source} build: {message}")
        }
    }
    exe
}

fn run_bootstrap(exe: &Path, files: &[PathBuf]) -> String {
    let args: Vec<String> = files
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    let output = Command::new(exe)
        .args(&args)
        .output()
        .unwrap_or_else(|error| panic!("run {}: {error}", exe.display()));
    assert_eq!(
        output.status.code(),
        Some(0),
        "bootstrap program exited abnormally; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("bootstrap stdout is UTF-8")
}

/// Write both sides next to each other for offline diffing, then panic with
/// the first divergence.
fn report_mismatch(label: &str, expected: &str, actual: &str, dir_name: &str) -> ! {
    let dir = std::env::temp_dir().join(dir_name);
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("expected.txt"), expected);
    let _ = std::fs::write(dir.join("actual.txt"), actual);
    panic!(
        "bootstrap {label} diverges from stage 0:\n{}\nfull dumps: {}",
        describe_mismatch(expected, actual),
        dir.display()
    );
}

#[test]
fn bootstrap_lexer_matches_stage0() {
    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping bootstrap lexer gate: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping bootstrap lexer gate: runtime archive not built");
        return;
    }

    let files = corpus();
    assert!(
        files.len() >= 40,
        "bootstrap corpus unexpectedly small: {} files",
        files.len()
    );

    let exe = build_bootstrap("bootstrap/src/lexer.zyl", "lexer");
    let actual = run_bootstrap(&exe, &files);

    let mut expected = String::new();
    for path in &files {
        expected.push_str(&expected_stream(path));
    }

    if actual != expected {
        report_mismatch("lexer", &expected, &actual, "zyl-bootstrap-lexer-debug");
    }
}

fn dump_node(tree: &zyl_parser::Tree, id: zyl_parser::NodeId, depth: usize, out: &mut String) {
    let span = tree.span(id);
    out.push_str(&format!(
        "{} N {:?}\t{}\t{}\n",
        depth,
        tree.kind(id),
        span.start,
        span.end
    ));
    for child in tree.children(id) {
        match *child {
            zyl_parser::Element::Node(child) => dump_node(tree, child, depth + 1, out),
            zyl_parser::Element::Token(token) => {
                let token = tree.token(token);
                out.push_str(&format!(
                    "{} T {:?}\t{}\t{}\n",
                    depth + 1,
                    token.kind,
                    token.span.start,
                    token.span.end
                ));
            }
        }
    }
}

fn expected_parsed(path: &Path) -> String {
    let source = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let (tree, diagnostics) = zyl_parser::parse(&source, zyl_common::FileId(0));
    assert!(
        diagnostics.is_empty(),
        "corpus file {} does not parse cleanly: {diagnostics:?}",
        path.display()
    );
    let mut out = format!("@@ {}\n", path.display());
    dump_node(&tree, tree.root(), 0, &mut out);
    out
}

/// Stage 1b: the parser written in Zyl must rebuild the same lossless tree
/// as the stage-0 Rust parser, node for node and token for token, over the
/// whole checked-in corpus.
#[test]
fn bootstrap_parser_matches_stage0() {
    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping bootstrap parser gate: no linker path on this host");
        return;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping bootstrap parser gate: runtime archive not built");
        return;
    }

    let files = corpus();
    assert!(
        files.len() >= 40,
        "bootstrap corpus unexpectedly small: {} files",
        files.len()
    );

    let exe = build_bootstrap("bootstrap/src/parse_dump.zyl", "parse-dump");
    let actual = run_bootstrap(&exe, &files);

    let mut expected = String::new();
    for path in &files {
        expected.push_str(&expected_parsed(path));
    }

    if actual != expected {
        report_mismatch("parser", &expected, &actual, "zyl-bootstrap-parser-debug");
    }
}

/// Serialize stage-0 diagnostics in the canonical form
/// `bootstrap/src/check_dump.zyl` prints, keeping only the codes
/// `include` accepts.
fn expected_check_dump(
    header: &str,
    diagnostics: &[zyl_common::Diagnostic],
    include: &dyn Fn(&str) -> bool,
) -> String {
    let mut out = format!("@@ {header}\n");
    for diagnostic in diagnostics {
        if !include(diagnostic.code.0) {
            continue;
        }
        out.push_str(&format!(
            "{}\t{}\t{}\t{}\t{}\n",
            diagnostic.code.0,
            diagnostic.primary.span.start,
            diagnostic.primary.span.end,
            diagnostic.primary.message,
            diagnostic.message,
        ));
        for label in &diagnostic.secondary {
            out.push_str(&format!(
                "sec\t{}\t{}\t{}\n",
                label.span.start, label.span.end, label.message
            ));
        }
        if let Some(help) = &diagnostic.help {
            out.push_str(&format!("help\t{help}\n"));
        }
        if let Some(fix) = &diagnostic.fix {
            out.push_str(&format!("fix\t{}\n", fix.description));
            for edit in &fix.edits {
                out.push_str(&format!(
                    "edit\t{}\t{}\t{}\t{}\n",
                    edit.span.start, edit.span.end, edit.expected, edit.replacement
                ));
            }
        }
    }
    out
}

fn run_bootstrap_args(exe: &Path, args: &[String]) -> String {
    let output = Command::new(exe)
        .args(args)
        .output()
        .unwrap_or_else(|error| panic!("run {}: {error}", exe.display()));
    assert_eq!(
        output.status.code(),
        Some(0),
        "bootstrap program exited abnormally; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("bootstrap stdout is UTF-8")
}

fn bootstrap_gate_available() -> bool {
    if !zyl_driver::link::native_link_available() {
        eprintln!("skipping bootstrap check gate: no linker path on this host");
        return false;
    }
    if zyl_driver::link::find_runtime_archive().is_none() {
        eprintln!("skipping bootstrap check gate: runtime archive not built");
        return false;
    }
    true
}

/// Compare a `check-dump` filter over the diagnostic corpus and `tests/std`.
fn run_dump_gate(label: &str, only: &str, include: &dyn Fn(&str) -> bool) {
    // One executable per gate: concurrent gates must not link over a
    // binary another gate is running (Windows: "Permission denied").
    let exe = build_bootstrap(
        "bootstrap/src/check_dump.zyl",
        &format!("check-dump-{label}"),
    );
    let std_dir = repo_root().join("crates/zyl-stdlib/src");

    let mut files: Vec<PathBuf> = Vec::new();
    let mut expected = String::new();

    // The diagnostic corpus: cases whose diagnostics `include` accepts
    // must match exactly; every other case must produce none of its own.
    let corpus_root = repo_root().join("crates/zyl-sema/tests/corpus");
    let mut cases: Vec<PathBuf> = std::fs::read_dir(&corpus_root)
        .unwrap_or_else(|error| panic!("read_dir {}: {error}", corpus_root.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    cases.sort();
    for case in &cases {
        let input = case.join("input.zyl");
        let text = std::fs::read_to_string(&input)
            .unwrap_or_else(|error| panic!("read {}: {error}", input.display()));
        let (_, diagnostics) = zyl_sema::check_text("input.zyl", &text);
        expected.push_str(&expected_check_dump(
            &input.display().to_string(),
            &diagnostics,
            include,
        ));
        files.push(input);
    }

    // `tests/std`: every program checks clean in stage 0.
    let std_root = repo_root().join("tests/std");
    let mut std_files: Vec<PathBuf> = std::fs::read_dir(&std_root)
        .unwrap_or_else(|error| panic!("read_dir {}: {error}", std_root.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "zyl"))
        .collect();
    std_files.sort();
    assert!(
        std_files.len() >= 30,
        "tests/std unexpectedly small: {} files",
        std_files.len()
    );
    for path in &std_files {
        let (graph, _) = zyl_sema::load_with_std(path, &zyl_stdlib::sources());
        let diagnostics = zyl_sema::check_graph(&graph);
        let file_id = graph.file_of(graph.root).file_id;
        let own: Vec<zyl_common::Diagnostic> = diagnostics
            .into_iter()
            .filter(|diagnostic| diagnostic.primary.span.file == file_id)
            .collect();
        expected.push_str(&expected_check_dump(
            &path.display().to_string(),
            &own,
            include,
        ));
        files.push(path.clone());
    }

    let mut args: Vec<String> = vec![
        format!("--only={only}"),
        "--std".to_string(),
        std_dir.display().to_string(),
    ];
    args.extend(files.iter().map(|path| path.display().to_string()));
    let actual = run_bootstrap_args(&exe, &args);

    if actual != expected {
        report_mismatch(label, &expected, &actual, "zyl-bootstrap-check-debug");
    }
}

/// Stage 1f: the stage-1 lexer and parser must report the same E0001–E0013
/// diagnostics as stage 0 over the malformed-input error corpus, and none
/// over programs stage 0 accepts (the semantic corpus and `tests/std`).
#[test]
fn bootstrap_diagnostics_match_stage0() {
    if !bootstrap_gate_available() {
        return;
    }
    let codes = [
        "E0001", "E0002", "E0003", "E0004", "E0005", "E0006", "E0007", "E0008", "E0009", "E0010",
        "E0011", "E0012", "E0013",
    ];
    let include = |code: &str| {
        matches!(
            code,
            "E0001"
                | "E0002"
                | "E0003"
                | "E0004"
                | "E0005"
                | "E0006"
                | "E0007"
                | "E0008"
                | "E0009"
                | "E0010"
                | "E0011"
                | "E0012"
                | "E0013"
        )
    };
    let exe = build_bootstrap(
        "bootstrap/src/check_dump.zyl",
        "check-dump-diagnostics",
    );
    let std_dir = repo_root().join("crates/zyl-stdlib/src");

    let mut files: Vec<PathBuf> = Vec::new();
    let mut expected = String::new();
    let mut seen_codes = std::collections::BTreeSet::new();

    let error_root = repo_root().join("bootstrap/error-corpus");
    let mut error_files: Vec<PathBuf> = std::fs::read_dir(&error_root)
        .unwrap_or_else(|error| panic!("read_dir {}: {error}", error_root.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "zyl"))
        .collect();
    error_files.sort();
    assert!(
        error_files.len() >= 13,
        "bootstrap/error-corpus unexpectedly small: {} files",
        error_files.len()
    );
    for path in &error_files {
        let text = std::fs::read_to_string(path)
            .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
        let (_, diagnostics) = zyl_sema::check_text(&path.display().to_string(), &text);
        for diagnostic in &diagnostics {
            if include(diagnostic.code.0) {
                seen_codes.insert(diagnostic.code.0.to_string());
            }
        }
        expected.push_str(&expected_check_dump(
            &path.display().to_string(),
            &diagnostics,
            &include,
        ));
        files.push(path.clone());
    }
    for code in codes {
        assert!(
            seen_codes.contains(code),
            "bootstrap/error-corpus never exercises {code}"
        );
    }

    // Every semantic corpus case (including its valid programs) must agree,
    // and the stage-1 front end must not invent E0 diagnostics on valid code.
    let corpus_root = repo_root().join("crates/zyl-sema/tests/corpus");
    let mut cases: Vec<PathBuf> = std::fs::read_dir(&corpus_root)
        .unwrap_or_else(|error| panic!("read_dir {}: {error}", corpus_root.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    cases.sort();
    for case in &cases {
        let input = case.join("input.zyl");
        let text = std::fs::read_to_string(&input)
            .unwrap_or_else(|error| panic!("read {}: {error}", input.display()));
        let (_, diagnostics) = zyl_sema::check_text("input.zyl", &text);
        expected.push_str(&expected_check_dump(
            &input.display().to_string(),
            &diagnostics,
            &include,
        ));
        files.push(input);
    }

    let std_root = repo_root().join("tests/std");
    let mut std_files: Vec<PathBuf> = std::fs::read_dir(&std_root)
        .unwrap_or_else(|error| panic!("read_dir {}: {error}", std_root.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "zyl"))
        .collect();
    std_files.sort();
    assert!(
        std_files.len() >= 30,
        "tests/std unexpectedly small: {} files",
        std_files.len()
    );
    for path in &std_files {
        let (graph, _) = zyl_sema::load_with_std(path, &zyl_stdlib::sources());
        let diagnostics = zyl_sema::check_graph(&graph);
        let file_id = graph.file_of(graph.root).file_id;
        let own: Vec<zyl_common::Diagnostic> = diagnostics
            .into_iter()
            .filter(|diagnostic| diagnostic.primary.span.file == file_id)
            .collect();
        expected.push_str(&expected_check_dump(
            &path.display().to_string(),
            &own,
            &include,
        ));
        files.push(path.clone());
    }

    let mut args: Vec<String> = vec![
        "--only=E0001,E0002,E0003,E0004,E0005,E0006,E0007,E0008,E0009,E0010,E0011,E0012,E0013"
            .to_string(),
        "--std".to_string(),
        std_dir.display().to_string(),
    ];
    args.extend(files.iter().map(|path| path.display().to_string()));
    let actual = run_bootstrap_args(&exe, &args);

    if actual != expected {
        report_mismatch("diagnostics", &expected, &actual, "zyl-bootstrap-check-debug");
    }
}

/// Stage 1c-i: the name resolver written in Zyl must report the same E1xxx
/// diagnostics as stage 0 over the E1xxx corpus and report *no* E1xxx
/// diagnostics over programs stage 0 accepts (the rest of the corpus and
/// `tests/std`).
#[test]
fn bootstrap_resolver_matches_stage0() {
    if !bootstrap_gate_available() {
        return;
    }
    run_dump_gate("resolver", "E1", &|code| code.starts_with("E1"));
}

/// Stage 1c-ii[a]: the signature checker written in Zyl must report the
/// same E2004/E2013/E2014/E2015/E2016 diagnostics as stage 0 over the
/// corpus and report none over programs stage 0 accepts there or in
/// `tests/std`.
#[test]
fn bootstrap_signature_matches_stage0() {
    if !bootstrap_gate_available() {
        return;
    }
    run_dump_gate("signature", "E2004,E2013,E2014,E2015,E2016", &|code| {
        matches!(code, "E2004" | "E2013" | "E2014" | "E2015" | "E2016")
    });
}

/// Stage 1c-ii[b1]: the body checker written in Zyl must report the same
/// E2001/E2002/E2003/E2005/E2007/E2008/E2009/E2017/E2021 diagnostics as
/// stage 0 over the corpus and report none over programs stage 0 accepts
/// there or in `tests/std`.
#[test]
fn bootstrap_body1_matches_stage0() {
    if !bootstrap_gate_available() {
        return;
    }
    run_dump_gate(
        "body1",
        "E2001,E2002,E2003,E2005,E2007,E2008,E2009,E2017,E2021",
        &|code| {
            matches!(
                code,
                "E2001"
                    | "E2002"
                    | "E2003"
                    | "E2005"
                    | "E2007"
                    | "E2008"
                    | "E2009"
                    | "E2017"
                    | "E2021"
            )
        },
    );
}

/// Stage 1c-ii[b2]: calls, fields, methods and patterns written in Zyl
/// must report the same E2006/E2009/E2010/E2011/E2012/E2019/E7003/E8001–
/// E8005 diagnostics as stage 0 over the corpus and report none over
/// programs stage 0 accepts there or in `tests/std`.
#[test]
fn bootstrap_body2_matches_stage0() {
    if !bootstrap_gate_available() {
        return;
    }
    run_dump_gate(
        "body2",
        "E2006,E2009,E2010,E2011,E2012,E2019,E7003,E8001,E8002,E8003,E8004,E8005",
        &|code| {
            matches!(
                code,
                "E2006"
                    | "E2009"
                    | "E2010"
                    | "E2011"
                    | "E2012"
                    | "E2019"
                    | "E7003"
                    | "E8001"
                    | "E8002"
                    | "E8003"
                    | "E8004"
                    | "E8005"
            )
        },
    );
}

/// Stage 1d-i: the MIR lowering written in Zyl must render byte-identical
/// MIR text to stage 0's `--emit=mir` over the core corpus in
/// `bootstrap/mir-corpus` (the slice the stage-1d-i limits in
/// `docs/plans/2026-12-13-self-hosting-bootstrap.md` describe).
#[test]
fn bootstrap_mir_matches_stage0() {
    if !bootstrap_gate_available() {
        return;
    }
    let exe = build_bootstrap("bootstrap/src/mir_dump.zyl", "mir-dump");

    let corpus_root = repo_root().join("bootstrap/mir-corpus");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&corpus_root)
        .unwrap_or_else(|error| panic!("read_dir {}: {error}", corpus_root.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "zyl"))
        .collect();
    files.sort();
    assert!(
        files.len() >= 5,
        "bootstrap/mir-corpus unexpectedly small: {} files",
        files.len()
    );

    let mut expected = String::new();
    for path in &files {
        let outcome = zyl_driver::run::build_path(
            path,
            zyl_driver::run::EmitMode::Mir,
            None,
            false,
            false,
            None,
            None,
            None,
        )
        .unwrap_or_else(|_error| panic!("stage-0 --emit=mir failed on {}", path.display()));
        assert_eq!(
            outcome.exit_code, 0,
            "stage-0 --emit=mir failed on {}:\n{}",
            path.display(),
            outcome.stderr
        );
        let text = outcome
            .stdout
            .unwrap_or_else(|| panic!("stage-0 --emit=mir produced no output on {}", path.display()));
        assert!(!text.is_empty(), "empty stage-0 MIR for {}", path.display());
        expected.push_str(&text);
    }

    let std_dir = repo_root().join("crates/zyl-stdlib/src");
    let mut args: Vec<String> = vec![
        "--std".to_string(),
        std_dir.display().to_string(),
    ];
    args.extend(files.iter().map(|path| path.display().to_string()));
    let actual = run_bootstrap_args(&exe, &args);

    if actual != expected {
        report_mismatch("mir", &expected, &actual, "zyl-bootstrap-mir-debug");
    }
}

fn find_clang() -> Option<PathBuf> {
    let name = if cfg!(windows) { "clang.exe" } else { "clang" };
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn run_native(exe: &Path) -> (Option<i32>, String, String) {
    let output = Command::new(exe)
        .output()
        .unwrap_or_else(|error| panic!("run {}: {error}", exe.display()));
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

/// Stage 1e-a through 1e-o: the LLVM IR text emitted by
/// `bootstrap/src/llvm_dump.zyl` compiles with clang (the LLVM IR
/// parser `llc` also uses) and links against the runtime, and the
/// native binary behaves like the stage-0 native binary over
/// `bootstrap/llvm-corpus`. With `--debug-info`, the IR also carries
/// the compile-unit/subprogram/location metadata; the linked binary
/// behaves identically. With `-O0`, every definition is marked
/// `optnone noinline`; plain IR is compiled at clang `-O0`, `-O2`
/// and `-O3` and still matches stage 0.
#[test]
fn bootstrap_llvm_ir_compiles_and_runs() {
    if !bootstrap_gate_available() {
        return;
    }
    let clang = match find_clang() {
        Some(path) => path,
        None => {
            eprintln!("skipping bootstrap llvm gate: no clang on PATH");
            return;
        }
    };
    let exe = build_bootstrap("bootstrap/src/llvm_dump.zyl", "llvm-dump");

    let corpus_root = repo_root().join("bootstrap/llvm-corpus");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&corpus_root)
        .unwrap_or_else(|error| panic!("read_dir {}: {error}", corpus_root.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "zyl"))
        .collect();
    files.sort();
    assert!(
        files.len() >= 1,
        "bootstrap/llvm-corpus unexpectedly small: {} files",
        files.len()
    );

    let std_dir = repo_root().join("crates/zyl-stdlib/src");
    let scratch = std::env::temp_dir().join("zyl-bootstrap-llvm-gate");
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("create llvm gate scratch dir");

    for (index, path) in files.iter().enumerate() {
        let dump = |extra: &[&str]| -> String {
            let mut args = vec!["--std".to_string(), std_dir.display().to_string()];
            args.extend(extra.iter().map(|arg| arg.to_string()));
            args.push(path.display().to_string());
            run_bootstrap_args(&exe, &args)
        };
        let ir = dump(&[]);
        assert!(
            ir.contains("define "),
            "stage-1 LLVM IR for {} has no function definition:\n{ir}",
            path.display()
        );
        assert!(
            !ir.contains("!DICompileUnit") && !ir.contains("!DILocation"),
            "stage-1 LLVM IR for {} carries debug metadata without --debug-info:\n{ir}",
            path.display()
        );
        assert!(
            !ir.contains("optnone") && !ir.contains("noinline"),
            "stage-1 LLVM IR for {} (default O2) carries O0 attributes:\n{ir}",
            path.display()
        );

        let debug_ir = dump(&["--debug-info"]);
        for marker in [
            "!llvm.dbg.cu",
            "!DICompileUnit",
            "!DISubprogram",
            "!DILocation",
            "!DIFile",
            "!dbg !",
        ] {
            assert!(
                debug_ir.contains(marker),
                "stage-1 LLVM IR for {} with --debug-info lacks `{marker}`:\n{debug_ir}",
                path.display()
            );
        }
        assert!(
            !debug_ir.contains("optnone"),
            "stage-1 debug IR for {} (default O2) carries optnone:\n{debug_ir}",
            path.display()
        );

        let o0_ir = dump(&["-O0"]);
        assert!(
            o0_ir.contains("define ") && o0_ir.contains("optnone noinline"),
            "stage-1 LLVM IR for {} with -O0 lacks `optnone noinline`:\n{o0_ir}",
            path.display()
        );
        assert!(
            !o0_ir.contains("!DICompileUnit") && !o0_ir.contains("!DILocation"),
            "stage-1 -O0 LLVM IR for {} carries debug metadata without --debug-info:\n{o0_ir}",
            path.display()
        );
        if index == 0 {
            let release_ir = dump(&["--release"]);
            assert!(
                release_ir.contains("define ")
                    && !release_ir.contains("optnone")
                    && !release_ir.contains("noinline"),
                "stage-1 LLVM IR for {} with --release is not O3-shaped:\n{release_ir}",
                path.display()
            );
            assert_eq!(
                release_ir,
                ir,
                "--release (O3) and default (O2) should emit the same optimizable IR for {}",
                path.display()
            );
        }

        let dir = scratch.join(format!("case{index}"));
        std::fs::create_dir_all(&dir).expect("create llvm gate case dir");
        let run_ir = |label: &str, text: &str, opt: &str| -> (Option<i32>, String, String) {
            let ll = dir.join(format!("{label}.ll"));
            std::fs::write(&ll, text).expect("write stage-1 IR");
            let obj = dir.join(if cfg!(windows) {
                format!("{label}.obj")
            } else {
                format!("{label}.o")
            });
            let compile = Command::new(&clang)
                .arg(opt)
                .arg("-c")
                .arg(&ll)
                .arg("-o")
                .arg(&obj)
                .output()
                .unwrap_or_else(|error| panic!("run {}: {error}", clang.display()));
            assert!(
                compile.status.success(),
                "clang {opt} rejected stage-1 IR ({label}) for {}:\n{}\n--- IR ---\n{text}",
                path.display(),
                String::from_utf8_lossy(&compile.stderr)
            );

            let bin = dir.join(if cfg!(windows) {
                format!("stage1-{label}.exe")
            } else {
                format!("stage1-{label}")
            });
            zyl_driver::link::link(&obj, &bin, false).unwrap_or_else(|error| {
                panic!(
                    "link stage-1 binary ({label}) for {}: {error}",
                    path.display()
                )
            });
            run_native(&bin)
        };
        let stage1_plain_o0 = run_ir("plain-o0", &ir, "-O0");
        let stage1_plain_o2 = run_ir("plain-o2", &ir, "-O2");
        let stage1_plain_o3 = run_ir("plain-o3", &ir, "-O3");
        let stage1_debug_o0 = run_ir("debug-o0", &debug_ir, "-O0");
        let stage1_debug_o2 = run_ir("debug-o2", &debug_ir, "-O2");
        let stage1_optnone_o2 = run_ir("o0-o2", &o0_ir, "-O2");

        let stage0_bin = dir.join(if cfg!(windows) {
            "stage0.exe"
        } else {
            "stage0"
        });
        match zyl_driver::run::build_path(
            path,
            zyl_driver::run::EmitMode::Binary,
            Some(stage0_bin.clone()),
            false,
            false,
            None,
            None,
            None,
        ) {
            Ok(outcome) => assert_eq!(
                outcome.exit_code,
                0,
                "stage-0 build failed for {}:\n{}",
                path.display(),
                outcome.stderr
            ),
            Err(zyl_driver::run::Failure::Diagnostics(_, diagnostics)) => {
                panic!("stage-0 build of {}: {diagnostics:?}", path.display())
            }
            Err(zyl_driver::run::Failure::Internal(message)) => {
                panic!("stage-0 build of {}: {message}", path.display())
            }
        }
        let stage0 = run_native(&stage0_bin);

        for (label, stage1, shown) in [
            ("plain clang -O0", &stage1_plain_o0, &ir),
            ("plain clang -O2", &stage1_plain_o2, &ir),
            ("plain clang -O3", &stage1_plain_o3, &ir),
            ("debug clang -O0", &stage1_debug_o0, &debug_ir),
            ("debug clang -O2", &stage1_debug_o2, &debug_ir),
            ("-O0 IR clang -O2", &stage1_optnone_o2, &o0_ir),
        ] {
            assert_eq!(
                stage1.0,
                stage0.0,
                "exit code differs from stage 0 for {} ({label})\nstage-1 stderr: {}\nstage-0 stderr: {}",
                path.display(),
                stage1.2,
                stage0.2
            );
            assert_eq!(
                stage1.1,
                stage0.1,
                "stdout differs from stage 0 for {} ({label})\n--- stage-1 IR ---\n{shown}",
                path.display()
            );
        }
    }
}

fn find_path_tool(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for name in names {
            let file = if cfg!(windows) {
                format!("{name}.exe")
            } else {
                (*name).to_string()
            };
            let candidate = dir.join(file);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn run_stage2(exe: &Path, args: &[String], label: &str) {
    let output = Command::new(exe)
        .args(args)
        .current_dir(repo_root())
        .output()
        .unwrap_or_else(|error| panic!("run {} ({label}): {error}", exe.display()));
    assert_eq!(
        output.status.code(),
        Some(0),
        "stage-2 {label} failed:\n--- stdout ---\n{}\n--- stderr ---\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

/// Stage 2: the stage-2 driver in `bootstrap/src/main.zyl` must compile its
/// own source through B1 -> B2 -> B3, with B2 and B3 producing
/// byte-identical MIR on the corpus and on the expanded own source, and
/// corpus MIR matching stage 0.
#[test]
fn bootstrap_stage2_fixpoint() {
    if !bootstrap_gate_available() {
        return;
    }
    let clang = match find_clang() {
        Some(path) => path,
        None => {
            eprintln!("skipping bootstrap stage-2 gate: no clang on PATH");
            return;
        }
    };
    let Some(runtime) = zyl_driver::link::find_runtime_archive() else {
        eprintln!("skipping bootstrap stage-2 gate: no runtime archive");
        return;
    };
    let Some(linker) = find_path_tool(&["gcc", "cc", "clang"]) else {
        eprintln!("skipping bootstrap stage-2 gate: no linker driver on PATH");
        return;
    };

    let scratch = std::env::temp_dir().join("zyl-bootstrap-stage2");
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("create stage-2 scratch dir");
    let std_dir = repo_root().join("crates/zyl-stdlib/src");
    let std_arg = std_dir.display().to_string();
    let source = repo_root().join("bootstrap/src/main.zyl");
    let exe_suffix = if cfg!(windows) { ".exe" } else { "" };

    let b1 = build_bootstrap("bootstrap/src/main.zyl", "stage2-b1");
    let b2 = scratch.join(format!("b2{exe_suffix}"));
    let b3 = scratch.join(format!("b3{exe_suffix}"));
    let build_args = |out: &Path| -> Vec<String> {
        vec![
            "build".to_string(),
            "--std".to_string(),
            std_arg.clone(),
            "--runtime".to_string(),
            runtime.display().to_string(),
            "--cc".to_string(),
            clang.display().to_string(),
            "--ld".to_string(),
            linker.display().to_string(),
            "-o".to_string(),
            out.display().to_string(),
            source.display().to_string(),
        ]
    };
    run_stage2(&b1, &build_args(&b2), "B1 compiling own source to B2");
    assert!(b2.is_file(), "stage-2 B1 did not produce B2");
    run_stage2(&b2, &build_args(&b3), "B2 compiling own source to B3");
    assert!(b3.is_file(), "stage-2 B2 did not produce B3");

    // B2 and B3 must agree byte-for-byte on the expanded own source: both
    // the module expansion and the full MIR lowering.
    let b2_expanded = scratch.join("b2-self.expanded.zyl");
    let b3_expanded = scratch.join("b3-self.expanded.zyl");
    let b2_mir = scratch.join("b2-self.mir");
    let b3_mir = scratch.join("b3-self.mir");
    for (exe, expanded, mir, label) in [
        (&b2, &b2_expanded, &b2_mir, "B2"),
        (&b3, &b3_expanded, &b3_mir, "B3"),
    ] {
        let args = vec![
            "--std".to_string(),
            std_arg.clone(),
            "--emit=mir".to_string(),
            "--dump-expanded".to_string(),
            expanded.display().to_string(),
            "-o".to_string(),
            mir.display().to_string(),
            source.display().to_string(),
        ];
        run_stage2(exe, &args, &format!("{label} emitting own-source MIR"));
    }
    let expanded_b2 = std::fs::read(&b2_expanded).expect("read B2 expanded source");
    let expanded_b3 = std::fs::read(&b3_expanded).expect("read B3 expanded source");
    assert_eq!(
        expanded_b2, expanded_b3,
        "stage-2 B2 and B3 expand the bootstrap sources differently"
    );
    let mir_b2 = std::fs::read_to_string(&b2_mir).expect("read B2 self MIR");
    let mir_b3 = std::fs::read_to_string(&b3_mir).expect("read B3 self MIR");
    assert!(
        !mir_b2.is_empty(),
        "stage-2 B2 produced empty MIR for its own source"
    );
    if mir_b2 != mir_b3 {
        report_mismatch("stage-2 self MIR (B2 vs B3)", &mir_b2, &mir_b3, "zyl-stage2-self-debug");
    }

    // Corpus MIR: B2 and B3 must agree with each other and with stage 0.
    let corpus_root = repo_root().join("bootstrap/mir-corpus");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&corpus_root)
        .unwrap_or_else(|error| panic!("read_dir {}: {error}", corpus_root.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "zyl"))
        .collect();
    files.sort();
    assert!(
        files.len() >= 5,
        "bootstrap/mir-corpus unexpectedly small: {} files",
        files.len()
    );
    for (index, path) in files.iter().enumerate() {
        let outcome = zyl_driver::run::build_path(
            path,
            zyl_driver::run::EmitMode::Mir,
            None,
            false,
            false,
            None,
            None,
            None,
        )
        .unwrap_or_else(|_error| panic!("stage-0 --emit=mir failed on {}", path.display()));
        assert_eq!(
            outcome.exit_code, 0,
            "stage-0 --emit=mir failed on {}:\n{}",
            path.display(),
            outcome.stderr
        );
        let expected = outcome
            .stdout
            .unwrap_or_else(|| panic!("stage-0 --emit=mir produced no output on {}", path.display()));
        let b2_out = scratch.join(format!("corpus-{index}-b2.mir"));
        let b3_out = scratch.join(format!("corpus-{index}-b3.mir"));
        for (exe, out, label) in [(&b2, &b2_out, "B2"), (&b3, &b3_out, "B3")] {
            let args = vec![
                "--std".to_string(),
                std_arg.clone(),
                "--emit=mir".to_string(),
                "-o".to_string(),
                out.display().to_string(),
                path.display().to_string(),
            ];
            run_stage2(
                exe,
                &args,
                &format!("{label} emitting MIR for {}", path.display()),
            );
        }
        let actual_b2 = std::fs::read_to_string(&b2_out).expect("read B2 corpus MIR");
        let actual_b3 = std::fs::read_to_string(&b3_out).expect("read B3 corpus MIR");
        if actual_b2 != expected {
            report_mismatch(
                &format!("stage-2 B2 MIR for {}", path.display()),
                &expected,
                &actual_b2,
                "zyl-stage2-corpus-debug",
            );
        }
        if actual_b3 != expected {
            report_mismatch(
                &format!("stage-2 B3 MIR for {}", path.display()),
                &expected,
                &actual_b3,
                "zyl-stage2-corpus-debug",
            );
        }
    }
}
