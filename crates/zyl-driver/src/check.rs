//! `zyl check` backend: in-memory single-file checks via zyl-sema, and
//! on-disk crate checks through the module loader.

use std::path::Path;

use zyl_common::{Diagnostic, SourceMap};

/// Check one source text as a single-module crate: semantics, then (when
/// clean) MIR lowering + ownership.
pub fn check_source(name: &str, text: &str) -> (SourceMap, Vec<Diagnostic>) {
    let (graph, _) = zyl_sema::module::ModuleGraph::from_single(name, text);
    let checked = zyl_sema::check_retain(&graph);
    if checked.diagnostics.iter().any(|d| d.is_error()) {
        return (graph.source_map.clone(), checked.diagnostics);
    }
    match zyl_mir::lower_graph(&graph) {
        Ok(program) => {
            let mut diagnostics = checked.diagnostics;
            diagnostics.extend(zyl_borrow::check_program(&program));
            (graph.source_map.clone(), diagnostics)
        }
        Err(diagnostics) => (graph.source_map.clone(), diagnostics),
    }
}

/// Check the crate rooted at `path` (a `.zyl` file or a crate directory).
pub fn check_path(path: &Path) -> (SourceMap, Vec<Diagnostic>) {
    check_path_level(path, None)
}

/// `check_path` with a CLI-imposed default contract level
/// (`zyl check --level=prove`).
pub fn check_path_level(path: &Path, level: Option<u8>) -> (SourceMap, Vec<Diagnostic>) {
    let (graph, _) = zyl_sema::load_with_std(path, &zyl_stdlib::sources());
    let checked = zyl_sema::check_retain_level(&graph, level);
    if checked.diagnostics.iter().any(|d| d.is_error()) {
        return (graph.source_map.clone(), checked.diagnostics);
    }
    match zyl_mir::lower_checked(&graph, checked.checker) {
        Ok(program) => {
            let mut diagnostics = checked.diagnostics;
            diagnostics.extend(zyl_borrow::check_program(&program));
            (graph.source_map.clone(), diagnostics)
        }
        Err(diagnostics) => (graph.source_map.clone(), diagnostics),
    }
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
