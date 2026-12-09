//! Human rendering: a header, the source line, carets, then help and fix.

use std::collections::BTreeMap;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::diagnostic::{Diagnostic, Label};
use crate::source_map::SourceMap;

pub fn render_human(diagnostic: &Diagnostic, map: &SourceMap) -> String {
    let mut out = String::new();

    out.push_str(diagnostic.severity.as_str());
    out.push('[');
    out.push_str(diagnostic.code.0);
    out.push_str("]: ");
    out.push_str(&diagnostic.message);
    out.push('\n');

    let file = map.get(diagnostic.primary.span.file);
    let (line, col) = file.line_col(diagnostic.primary.span.start);
    out.push_str(&format!("  --> {}:{}:{}\n", file.name(), line, col));

    let mut by_line: BTreeMap<usize, Vec<&Label>> = BTreeMap::new();
    by_line
        .entry(file.line_index(diagnostic.primary.span.start))
        .or_default()
        .push(&diagnostic.primary);
    for label in &diagnostic.secondary {
        if label.span.file == diagnostic.primary.span.file {
            by_line
                .entry(file.line_index(label.span.start))
                .or_default()
                .push(label);
        }
    }

    let width = by_line
        .keys()
        .map(|line| (line + 1).to_string().len())
        .max()
        .unwrap_or(1);
    let pad = " ".repeat(width);

    for (line_index, labels) in &by_line {
        let text = file.line_text(*line_index);
        out.push_str(&format!("{} |\n", pad));
        if text.is_empty() {
            out.push_str(&format!("{:>width$} |\n", line_index + 1, width = width));
        } else {
            out.push_str(&format!(
                "{:>width$} | {}\n",
                line_index + 1,
                text,
                width = width
            ));
        }

        let mut carets: Vec<char> = Vec::new();
        let mut messages = Vec::new();
        for label in labels {
            let start = label.span.start.max(file.line_start(*line_index));
            let end = label
                .span
                .end
                .min(file.line_start(*line_index) + text.len() as u32);
            let rel_start = (start - file.line_start(*line_index)) as usize;
            let rel_end = (end - file.line_start(*line_index)) as usize;
            // A renderer must never panic, whatever span it is handed:
            // clamp to character boundaries inside this line.
            let rel_start = floor_char_boundary(text, rel_start.min(text.len()));
            let rel_end = floor_char_boundary(text, rel_end.min(text.len())).max(rel_start);
            let prefix = &text[..rel_start];
            let offset = display_width(prefix);
            let marked = &text[rel_start..rel_end];
            let len = display_width(marked).max(1);

            if carets.len() < offset + len {
                carets.resize(offset + len, ' ');
            }
            for slot in carets.iter_mut().skip(offset).take(len) {
                *slot = '^';
            }
            if !label.message.is_empty() {
                messages.push(label.message.clone());
            }
        }

        let caret_text: String = carets.into_iter().collect();
        out.push_str(&format!("{} | {}", pad, caret_text));
        if !messages.is_empty() {
            out.push(' ');
            out.push_str(&messages.join(", "));
        }
        out.push('\n');
    }

    if diagnostic.help.is_some() || diagnostic.fix.is_some() {
        out.push_str(&format!("{} |\n", pad));
    }
    if let Some(help) = &diagnostic.help {
        out.push_str(&format!("{} = help: {}\n", pad, help));
    }
    if let Some(fix) = &diagnostic.fix {
        out.push_str(&format!("{} = fix: {}\n", pad, fix.description));
    }

    out
}

/// Largest char boundary at or below `index` (which must be within `text`).
fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn display_width(text: &str) -> usize {
    text.chars()
        .map(|ch| {
            if ch == '\t' {
                4
            } else {
                UnicodeWidthChar::width(ch).unwrap_or(0)
            }
        })
        .sum()
}

/// Width of a whole string, used by tests and the JSON surface.
pub fn str_width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}
