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

    let lexer = repo_root().join("bootstrap/src/lexer.zyl");
    let dir = std::env::temp_dir().join("zyl-bootstrap-lexer");
    std::fs::create_dir_all(&dir).expect("create bootstrap scratch dir");
    let exe = dir.join(if cfg!(windows) { "lexer.exe" } else { "lexer" });
    match zyl_driver::run::build_path(
        &lexer,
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
            "bootstrap lexer build failed:\n{}",
            outcome.stderr
        ),
        Err(zyl_driver::run::Failure::Diagnostics(_, diagnostics)) => {
            panic!("bootstrap lexer does not check: {diagnostics:?}")
        }
        Err(zyl_driver::run::Failure::Internal(message)) => {
            panic!("bootstrap lexer build: {message}")
        }
    }

    let args: Vec<String> = files
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    let output = Command::new(&exe)
        .args(&args)
        .output()
        .unwrap_or_else(|error| panic!("run {}: {error}", exe.display()));
    assert_eq!(
        output.status.code(),
        Some(0),
        "bootstrap lexer exited abnormally; stderr:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual = String::from_utf8(output.stdout).expect("bootstrap lexer stdout is UTF-8");

    let mut expected = String::new();
    for path in &files {
        expected.push_str(&expected_stream(path));
    }

    if actual != expected {
        panic!(
            "bootstrap lexer diverges from the stage-0 lexer:\n{}",
            describe_mismatch(&expected, &actual)
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}
