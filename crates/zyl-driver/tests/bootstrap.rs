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
