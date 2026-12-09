//! Benchmark corpora and the report format.
//!
//! Phase 1 checks in the twelve programs, in all three languages, so the
//! runtime budget is visible from the first commit. The harness itself lands
//! in Phase 4 with the first working backend.

use std::path::{Path, PathBuf};

/// The twelve programs in the runtime budget. Each has a Zyl source, a Rust
/// twin and a C twin with the same algorithm, checked by checksum.
pub const PROGRAMS: [&str; 12] = [
    "nbody",
    "spectral-norm",
    "fannkuch",
    "binary-trees",
    "mandelbrot",
    "k-nucleotide",
    "json-parse",
    "string-build",
    "map-heavy",
    "sort",
    "matrix-mul",
    "tokenizer",
];

pub fn bench_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bench")
}

pub fn stub(language: &str, program: &str) -> PathBuf {
    let extension = match language {
        "zyl" => "zyl",
        "rust" => "rs",
        "c" => "c",
        other => panic!("unknown benchmark language `{other}`"),
    };
    bench_root()
        .join(language)
        .join(format!("{program}.{extension}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn the_budget_covers_twelve_distinct_programs() {
        assert_eq!(PROGRAMS.len(), 12);
        let unique: BTreeSet<_> = PROGRAMS.iter().collect();
        assert_eq!(unique.len(), PROGRAMS.len());
    }

    #[test]
    fn every_program_has_a_zyl_rust_and_c_stub() {
        for program in PROGRAMS {
            for language in ["zyl", "rust", "c"] {
                let path = stub(language, program);
                assert!(
                    path.is_file(),
                    "missing {} stub for `{program}` at {}",
                    language,
                    path.display()
                );
            }
        }
    }
}
