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
    // Warm the body cache for every non-std module. All files must have a
    // matching cache: a signature change anywhere invalidates every body,
    // because a caller in another file may now be ill-typed.
    let mut clean: std::collections::HashSet<(u64, u64)> = std::collections::HashSet::new();
    let mut warm = !graph.files.is_empty();
    for (index, file) in graph.files.iter().enumerate() {
        if is_std_file(index, &graph) {
            continue;
        }
        let Some(cache) = zyl_cache::CheckCache::load(&file.path, level) else {
            warm = false;
            break;
        };
        let skeleton = zyl_parser::skeleton_hash(&file.tree, &file.source);
        if !cache.matches(stamp, level, skeleton) {
            warm = false;
            break;
        }
        clean.extend(cache.pairs.iter().copied());
    }
    stage("cache-load", &mut mark);
    if warm {
        let checked = zyl_sema::check_retain_cached(&graph, &clean);
        stage("sema (warm)", &mut mark);
        if checked.diagnostics.iter().any(|d| d.is_error()) {
            clear_caches(&graph, level);
            return (graph.source_map.clone(), checked.diagnostics);
        }
        match zyl_mir::lower_checked_cached(&graph, checked.checker, &clean) {
            Ok(program) => {
                stage("mir (warm)", &mut mark);
                let mut diagnostics = checked.diagnostics;
                diagnostics.extend(zyl_borrow::check_program(&program));
                stage("borrow (warm)", &mut mark);
                if diagnostics.is_empty() {
                    store_caches(&graph, level, stamp);
                    stage("cache-store", &mut mark);
                } else {
                    clear_caches(&graph, level);
                }
                return (graph.source_map.clone(), diagnostics);
            }
            Err(diagnostics) => {
                clear_caches(&graph, level);
                return (graph.source_map.clone(), diagnostics);
            }
        }
    }
    let checked = zyl_sema::check_retain_level(&graph, level);
    stage("sema", &mut mark);
    if checked.diagnostics.iter().any(|d| d.is_error()) {
        clear_caches(&graph, level);
        return (graph.source_map.clone(), checked.diagnostics);
    }
    match zyl_mir::lower_checked(&graph, checked.checker) {
        Ok(program) => {
            stage("mir", &mut mark);
            let mut diagnostics = checked.diagnostics;
            diagnostics.extend(zyl_borrow::check_program(&program));
            stage("borrow", &mut mark);
            if diagnostics.is_empty() {
                store_caches(&graph, level, stamp);
            } else {
                clear_caches(&graph, level);
            }
            (graph.source_map.clone(), diagnostics)
        }
        Err(diagnostics) => {
            clear_caches(&graph, level);
            (graph.source_map.clone(), diagnostics)
        }
    }
}

/// The embedded `std` tree is small and never cached: its files are not
/// user inputs, and rechecking them keeps the crate's declarations fresh.
fn is_std_file(index: usize, graph: &zyl_sema::ModuleGraph) -> bool {
    graph.files[index].display.starts_with("std/")
}

/// Record a clean check for every user file, so the next run can skip
/// unchanged bodies across the whole crate.
fn store_caches(graph: &zyl_sema::ModuleGraph, level: Option<u8>, stamp: u128) {
    for (index, file) in graph.files.iter().enumerate() {
        if is_std_file(index, graph) {
            continue;
        }
        let cache = zyl_cache::CheckCache {
            stamp,
            level: level.unwrap_or(0),
            skeleton: zyl_parser::skeleton_hash(&file.tree, &file.source),
            pairs: zyl_parser::fn_pairs(&file.tree, &file.source),
        };
        let _ = cache.store(&file.path, level);
    }
}

fn clear_caches(graph: &zyl_sema::ModuleGraph, level: Option<u8>) {
    for (index, file) in graph.files.iter().enumerate() {
        if !is_std_file(index, graph) {
            zyl_cache::CheckCache::clear(&file.path, level);
        }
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
