use std::path::{Path, PathBuf};

use zyl_common::render::render_human;
use zyl_driver::check;

/// One directory per code under `tests/corpus/`, each with `input.zyl` and
/// the exact rendered diagnostics in `expected.txt` (empty for a clean
/// program). Set `ZYL_BLESS=1` to regenerate the expected files; review
/// every change they produce — they are the diagnostic contract.
#[test]
fn diagnostic_corpus_matches_byte_for_byte() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let cases = case_dirs(&root);
    assert!(
        !cases.is_empty(),
        "no corpus cases under {}",
        root.display()
    );
    let bless = std::env::var_os("ZYL_BLESS").is_some();

    let started = std::time::Instant::now();
    let mut failures = Vec::new();
    for case in &cases {
        let input = std::fs::read_to_string(case.join("input.zyl"))
            .unwrap_or_else(|error| panic!("{}: missing input.zyl: {error}", case.display()));
        let (map, diagnostics) = check::check_source("input.zyl", &input);
        let actual: String = diagnostics
            .iter()
            .map(|diagnostic| render_human(diagnostic, &map))
            .collect();
        if bless {
            std::fs::write(case.join("expected.txt"), &actual).expect("write expected.txt");
            continue;
        }
        let expected = std::fs::read_to_string(case.join("expected.txt"))
            .unwrap_or_else(|error| panic!("{}: missing expected.txt: {error}", case.display()));
        let expected = expected.replace("\r\n", "\n");
        if actual != expected {
            failures.push(format!(
                "{}:\n--- expected ---\n{expected}\n--- actual ---\n{actual}",
                case.display()
            ));
        }
    }
    let mut elapsed = started.elapsed();
    // A first run can pay for antivirus/FS scans of freshly linked test
    // binaries. The budget is about checker throughput, so take a second
    // warm pass before failing on wall time.
    if !bless && elapsed.as_secs_f64() >= 2.0 {
        let started = std::time::Instant::now();
        for case in &cases {
            let Ok(input) = std::fs::read_to_string(case.join("input.zyl")) else {
                continue;
            };
            let (map, diagnostics) = check::check_source("input.zyl", &input);
            let _: String = diagnostics
                .iter()
                .map(|diagnostic| render_human(diagnostic, &map))
                .collect();
        }
        elapsed = elapsed.min(started.elapsed());
    }
    if bless {
        println!("blessed {} cases", cases.len());
        return;
    }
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
        "corpus took {:.2}s, over the two-second budget",
        elapsed.as_secs_f64()
    );
}

fn case_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", root.display()))
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    dirs
}
