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
    let timings = std::env::var_os("ZYL_TIMINGS").is_some();
    let mut mark = std::time::Instant::now();
    let stage = |name: &str, mark: &mut std::time::Instant| {
        if timings {
            eprintln!("zyl: {name}: {:?}", mark.elapsed());
            *mark = std::time::Instant::now();
        }
    };
    let (graph, _) = zyl_sema::load_with_std(path, &zyl_stdlib::sources());
    stage("load+parse", &mut mark);
    let stamp = zyl_cache::compiler_stamp();
    let single_user_file = single_user_file(&graph);
    if single_user_file && let Some(cache) = zyl_cache::CheckCache::load(path, level) {
        stage("cache-load", &mut mark);
        let tree = graph.tree_of(graph.root);
        let source = graph.source_of(graph.root);
        let skeleton = zyl_parser::skeleton_hash(tree, source);
        stage("cache-skeleton", &mut mark);
        if cache.matches(stamp, level, skeleton) {
            let clean: std::collections::HashSet<(u64, u64)> =
                cache.pairs.iter().copied().collect();
            let checked = zyl_sema::check_retain_cached(&graph, &clean);
            stage("sema (warm)", &mut mark);
            if checked.diagnostics.iter().any(|d| d.is_error()) {
                zyl_cache::CheckCache::clear(path, level);
                return (graph.source_map.clone(), checked.diagnostics);
            }
            match zyl_mir::lower_checked_cached(&graph, checked.checker, &clean) {
                Ok(program) => {
                    stage("mir (warm)", &mut mark);
                    let mut diagnostics = checked.diagnostics;
                    diagnostics.extend(zyl_borrow::check_program(&program));
                    stage("borrow (warm)", &mut mark);
                    if diagnostics.is_empty() {
                        store_check_cache(path, level, tree, source, stamp);
                        stage("cache-store", &mut mark);
                    } else {
                        zyl_cache::CheckCache::clear(path, level);
                    }
                    return (graph.source_map.clone(), diagnostics);
                }
                Err(diagnostics) => {
                    zyl_cache::CheckCache::clear(path, level);
                    return (graph.source_map.clone(), diagnostics);
                }
            }
        }
    }
    let checked = zyl_sema::check_retain_level(&graph, level);
    stage("sema", &mut mark);
    if checked.diagnostics.iter().any(|d| d.is_error()) {
        zyl_cache::CheckCache::clear(path, level);
        return (graph.source_map.clone(), checked.diagnostics);
    }
    match zyl_mir::lower_checked(&graph, checked.checker) {
        Ok(program) => {
            stage("mir", &mut mark);
            let mut diagnostics = checked.diagnostics;
            diagnostics.extend(zyl_borrow::check_program(&program));
            stage("borrow", &mut mark);
            if diagnostics.is_empty() {
                if single_user_file {
                    let tree = graph.tree_of(graph.root);
                    let source = graph.source_of(graph.root);
                    store_check_cache(path, level, tree, source, stamp);
                }
            } else {
                zyl_cache::CheckCache::clear(path, level);
            }
            (graph.source_map.clone(), diagnostics)
        }
        Err(diagnostics) => {
            zyl_cache::CheckCache::clear(path, level);
            (graph.source_map.clone(), diagnostics)
        }
    }
}

/// The root plus modules outside the embedded `std` tree: one means the
/// check covers a single user file, which the incremental cache
/// understands.
fn single_user_file(graph: &zyl_sema::ModuleGraph) -> bool {
    graph
        .modules
        .iter()
        .filter(|module| module.path.first().map(String::as_str) != Some("std"))
        .count()
        == 1
}

/// Record a clean single-file check for the next warm run.
fn store_check_cache(
    path: &Path,
    level: Option<u8>,
    tree: &zyl_parser::Tree,
    source: &str,
    stamp: u128,
) {
    let cache = zyl_cache::CheckCache {
        stamp,
        level: level.unwrap_or(0),
        skeleton: zyl_parser::skeleton_hash(tree, source),
        pairs: zyl_parser::fn_pairs(tree, source),
    };
    let _ = cache.store(path, level);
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
