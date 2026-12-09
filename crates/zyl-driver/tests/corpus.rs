use std::path::{Path, PathBuf};

use zyl_common::render::render_human;
use zyl_driver::check;

/// A case is a directory with `input.zyl` and `expected.txt`.
/// `expected.txt` is the exact stdout of `zyl check input.zyl`.
///
/// The corpus runs in-process: spawning one `zyl` per case would blow the
/// two-second gate once there are a hundred cases.
#[test]
fn diagnostic_corpus_matches_byte_for_byte() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/diagnostics");
    let cases = case_dirs(&root);
    assert!(
        !cases.is_empty(),
        "no corpus cases under {}",
        root.display()
    );

    let started = std::time::Instant::now();
    let mut failures = Vec::new();
    for case in &cases {
        let expected = std::fs::read_to_string(case.join("expected.txt"))
            .unwrap_or_else(|error| panic!("{}: missing expected.txt: {error}", case.display()));
        let input = std::fs::read_to_string(case.join("input.zyl"))
            .unwrap_or_else(|error| panic!("{}: missing input.zyl: {error}", case.display()));

        let (map, diagnostics) = check::check_source("input.zyl", &input);
        let actual: String = diagnostics
            .iter()
            .map(|diagnostic| render_human(diagnostic, &map))
            .collect();

        let expected = expected.replace("\r\n", "\n");
        if actual != expected {
            failures.push(format!(
                "{}:\n--- expected ---\n{expected}\n--- actual ---\n{actual}",
                case.display()
            ));
        }
    }
    let elapsed = started.elapsed();

    assert!(
        failures.is_empty(),
        "{} of {} cases failed:\n{}",
        failures.len(),
        cases.len(),
        failures.join("\n")
    );
    println!(
        "{} diagnostic cases in {:.1} ms",
        cases.len(),
        elapsed.as_secs_f64() * 1000.0
    );
    assert!(
        elapsed.as_secs_f64() < 2.0,
        "corpus took {:.2}s, over the two-second gate",
        elapsed.as_secs_f64()
    );
}

/// The corpus is a byte contract, not a text convention. A checkout on any
/// platform must reproduce the CRLF and lone-CR fixtures exactly; this fails
/// loudly if `.gitattributes` ever stops protecting them.
#[test]
fn fixtures_keep_their_line_endings() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/diagnostics");
    assert_eq!(
        std::fs::read(root.join("crlf-token/input.zyl")).unwrap(),
        b"fn\r\n"
    );
    assert_eq!(
        std::fs::read(root.join("windows-lines/input.zyl")).unwrap(),
        b"fn main() {\r\n    let x = 1;\r\n}\r\n"
    );
    assert_eq!(
        std::fs::read(root.join("cr-only/input.zyl")).unwrap(),
        b"\r"
    );
}

fn case_dirs(root: &Path) -> Vec<PathBuf> {
    let mut cases: Vec<PathBuf> = std::fs::read_dir(root)
        .unwrap_or_else(|error| panic!("read {}: {error}", root.display()))
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && path.join("input.zyl").is_file())
        .collect();
    cases.sort();
    cases
}
