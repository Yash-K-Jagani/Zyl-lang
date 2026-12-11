//! zyl-sema: names, types, and the checker.
//!
//! Phase 3 scope is the first slice: functions, bindings, primitives,
//! control flow, `match`, structs, enums, inherent `impl`,
//! `Result`/`Option`/`?`, tuples, arrays/slices and closures as types.
//! User generics, traits and `dyn` produce the development-only
//! `E0000` diagnostic until Phase 6.

pub mod check;
pub mod coerce;
pub mod exhaust;
pub mod expr;
pub mod import;
pub mod infer;
pub mod intern;
pub mod layout;
pub mod module;
pub mod pat;
pub mod prove;
pub mod resolve;
pub mod syntax;
pub mod traits;
pub mod ty;

pub use check::{Checked, check_graph, check_retain, check_retain_cached, check_retain_level};
pub use module::{ModuleGraph, ModuleId, load, load_with_std};

use zyl_common::{Diagnostic, SourceMap};

/// Check one in-memory source text as a single-module crate.
/// Returns the source map (for rendering) and every diagnostic.
pub fn check_text(name: &str, text: &str) -> (SourceMap, Vec<Diagnostic>) {
    let (graph, _) = module::ModuleGraph::from_single(name, text);
    let diagnostics = check_graph(&graph);
    (graph.source_map, diagnostics)
}

/// Check the crate rooted at `root` on disk. Returns the graph (which owns
/// the source map and trees) and every diagnostic.
pub fn load_and_check(root: &std::path::Path) -> (module::ModuleGraph, Vec<Diagnostic>) {
    let (graph, _) = module::load(root);
    let diagnostics = check_graph(&graph);
    (graph, diagnostics)
}
