//! The Zyl formatter: parse, print canonically, and refuse to touch a file
//! the parser rejected.

use zyl_common::{Diagnostic, FileId};
use zyl_parser::{Tree, parse};

pub mod layout;
pub mod printer;

pub use layout::FormatOptions;
pub use printer::print_tree;

/// Format one source text. On any lexical or parse diagnostic the diagnostics
/// are returned instead — formatting a broken file would silently destroy
/// the evidence.
pub fn format_source(source: &str, file: FileId) -> Result<String, Vec<Diagnostic>> {
    format_source_with(source, file, FormatOptions::default())
}

pub fn format_source_with(
    source: &str,
    file: FileId,
    options: FormatOptions,
) -> Result<String, Vec<Diagnostic>> {
    let (tree, diagnostics) = parse(source, file);
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    Ok(print_tree(&tree, source, options))
}

/// Format an already-parsed tree.
pub fn format_tree(tree: &Tree, source: &str) -> String {
    print_tree(tree, source, FormatOptions::default())
}
