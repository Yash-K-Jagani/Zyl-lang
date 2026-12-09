//! `zyl check` backend: in-memory single-file checks via zyl-sema, and
//! on-disk crate checks through the module loader.

use std::path::Path;

use zyl_common::{Diagnostic, SourceMap};

/// Check one source text as a single-module crate.
pub fn check_source(name: &str, text: &str) -> (SourceMap, Vec<Diagnostic>) {
    zyl_sema::check_text(name, text)
}

/// Check the crate rooted at `path` (a `.zyl` file or a crate directory).
pub fn check_path(path: &Path) -> (SourceMap, Vec<Diagnostic>) {
    let (graph, diagnostics) = zyl_sema::load_and_check(path);
    (graph.source_map, diagnostics)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_is_a_valid_empty_module() {
        let (_, diagnostics) = check_source("empty.zyl", "");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn a_valid_program_checks_clean() {
        let (_, diagnostics) = check_source("ok.zyl", "fn add(a: int, b: int) -> int { a + b }");
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
    }

    #[test]
    fn unknown_name_is_e1002_once() {
        let (_, diagnostics) = check_source("bad.zyl", "fn f() -> int { y + y }");
        let errors: Vec<_> = diagnostics.iter().filter(|d| d.is_error()).collect();
        assert_eq!(errors.len(), 1, "{diagnostics:?}");
        assert_eq!(errors[0].code.0, "E1002");
    }

    #[test]
    fn spans_point_at_the_offending_name() {
        let (map, diagnostics) = check_source("bad.zyl", "fn f() -> int {\n    y\n}");
        assert_eq!(diagnostics.len(), 1);
        let span = diagnostics[0].primary.span;
        assert_eq!(map.text_of(span), "y");
        assert_eq!(map.line_col(span), (2, 5));
    }
}
