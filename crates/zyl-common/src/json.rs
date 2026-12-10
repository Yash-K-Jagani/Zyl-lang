//! The machine surface. Stable field order, stable names, no prose parsing.

use crate::diagnostic::{Diagnostic, Label};
use crate::source_map::SourceMap;
use crate::span::Span;

pub fn diagnostic_to_json(diagnostic: &Diagnostic, map: &SourceMap) -> String {
    let mut out = String::new();
    out.push('{');
    field(&mut out, "code", &quote(diagnostic.code.0));
    out.push(',');
    field(&mut out, "severity", &quote(diagnostic.severity.as_str()));
    out.push(',');
    field(&mut out, "message", &quote(&diagnostic.message));
    out.push(',');
    out.push_str("\"primary\":");
    label_to_json(&mut out, &diagnostic.primary, map);
    out.push_str(",\"secondary\":[");
    for (index, label) in diagnostic.secondary.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        label_to_json(&mut out, label, map);
    }
    out.push(']');
    out.push(',');
    match &diagnostic.help {
        Some(help) => field(&mut out, "help", &quote(help)),
        None => field(&mut out, "help", "null"),
    }
    out.push(',');
    out.push_str("\"fix\":");
    match &diagnostic.fix {
        Some(fix) => {
            out.push('{');
            field(&mut out, "description", &quote(&fix.description));
            out.push_str(",\"edits\":[");
            for (index, edit) in fix.edits.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str("{\"span\":");
                span_to_json(&mut out, edit.span, map);
                out.push(',');
                field(&mut out, "expected", &quote(&edit.expected));
                out.push(',');
                field(
                    &mut out,
                    "expected_hash",
                    &quote(&crate::diagnostic::text_hash(&edit.expected)),
                );
                out.push(',');
                field(&mut out, "replacement", &quote(&edit.replacement));
                out.push('}');
            }
            out.push_str("]}");
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"schema\":1}");
    out
}

fn label_to_json(out: &mut String, label: &Label, map: &SourceMap) {
    out.push('{');
    out.push_str("\"span\":");
    span_to_json(out, label.span, map);
    out.push(',');
    field(out, "message", &quote(&label.message));
    out.push('}');
}

fn span_to_json(out: &mut String, span: Span, map: &SourceMap) {
    out.push('{');
    field(out, "file", &quote(map.name(span)));
    out.push(',');
    out.push_str(&format!("\"start\":{}", span.start));
    out.push(',');
    out.push_str(&format!("\"end\":{}", span.end));
    out.push('}');
}

fn field(out: &mut String, name: &str, value: &str) {
    out.push('"');
    out.push_str(name);
    out.push_str("\":");
    out.push_str(value);
}

/// Quote and escape a string for the JSON surface.
pub fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if (ch as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
