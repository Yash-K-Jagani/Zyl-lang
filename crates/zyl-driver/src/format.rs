//! `zyl fmt`: one file, `--check` or `--stdout` or in place.

use std::path::PathBuf;

use zyl_common::{Diagnostic, SourceMap};
use zyl_fmt::format_source;

/// Everything a `fmt` invocation decided, so the binary stays a thin shell
/// and the behaviour is testable without spawning processes.
pub enum Outcome {
    /// Formatted (or already canonical) text.
    Formatted(String),
    /// `--check` found the file is not canonical: `hunks` differing lines.
    WouldReformat { hunks: usize },
    /// The file could not be read, or failed to parse.
    Failed(Vec<Diagnostic>),
}

pub fn fmt_file(path: &PathBuf, check: bool) -> (SourceMap, Outcome) {
    let display = path.display().to_string();
    let mut map = SourceMap::new();
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            let file = map.add(display.clone(), "");
            let diagnostic = Diagnostic::error(
                "E0001",
                format!("cannot read file `{display}`: {error}"),
                zyl_common::Span::empty(file, 0),
            );
            return (map, Outcome::Failed(vec![diagnostic]));
        }
    };
    let file = map.add(display, &text);
    let outcome = match format_source(&text, file) {
        Ok(formatted) => {
            if check && formatted != text {
                Outcome::WouldReformat {
                    hunks: count_hunks(&text, &formatted),
                }
            } else {
                Outcome::Formatted(formatted)
            }
        }
        Err(diagnostics) => Outcome::Failed(diagnostics),
    };
    (map, outcome)
}

/// A coarse hunk count for `--check` output: lines that differ, pairing by
/// position. It is a report, not a diff.
fn count_hunks(before: &str, after: &str) -> usize {
    let antes: Vec<&str> = before.lines().collect();
    let despues: Vec<&str> = after.lines().collect();
    let mut hunks = 0;
    let mut in_hunk = false;
    for index in 0..antes.len().max(despues.len()) {
        let differing = antes.get(index) != despues.get(index);
        if differing && !in_hunk {
            hunks += 1;
            in_hunk = true;
        } else if !differing {
            in_hunk = false;
        }
    }
    hunks.max(1)
}
