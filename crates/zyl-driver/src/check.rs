//! The Phase 1 checker: no grammar yet, but the diagnostic spine is real.

use zyl_common::{Diagnostic, FileId, SourceMap, Span};

/// Check one source text. Returns the map it was added to and every diagnostic.
///
/// This build has no lexer or parser. An empty (or whitespace-only) file
/// produces the canonical end-of-file diagnostic; anything else reports the
/// first token and says plainly that the parser arrives in Phase 2. The point
/// is that the shape, spans, codes and rendering are final.
pub fn check_source(name: &str, text: &str) -> (SourceMap, Vec<Diagnostic>) {
    let mut map = SourceMap::new();
    let file = map.add(name, text);
    let diagnostics = check_file(file, text);
    (map, diagnostics)
}

pub fn check_file(file: FileId, text: &str) -> Vec<Diagnostic> {
    match text.char_indices().find(|(_, ch)| !ch.is_whitespace()) {
        Some((offset, ch)) => {
            let span = Span::new(file, offset as u32, (offset + ch.len_utf8()) as u32);
            vec![
                Diagnostic::error("E0001", format!("unexpected token `{ch}`"), span)
                    .with_primary_label("this build has no parser yet")
                    .with_help(
                        "the parser arrives in Phase 2; until then only an empty file is accepted",
                    ),
            ]
        }
        None => vec![
            Diagnostic::error(
                "E0001",
                "unexpected end of file",
                Span::empty(file, text.len() as u32),
            )
            .with_help("expected an item, found the end of the file"),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_points_at_one_one() {
        let (map, diagnostics) = check_source("empty.zyl", "");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0].code.0, "E0001");
        assert_eq!(map.line_col(diagnostics[0].primary.span), (1, 1));
    }

    #[test]
    fn whitespace_only_points_after_the_last_byte() {
        let (map, diagnostics) = check_source("blank.zyl", "  \n\t\n");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(map.line_col(diagnostics[0].primary.span), (3, 1));
    }

    #[test]
    fn first_token_is_the_span_not_the_whitespace() {
        let (map, diagnostics) = check_source("x.zyl", "\n  let x = 1;");
        let span = diagnostics[0].primary.span;
        assert_eq!(map.text_of(span), "l");
        assert_eq!(map.line_col(span), (2, 3));
    }

    #[test]
    fn one_root_cause_is_one_diagnostic() {
        let (_, diagnostics) = check_source("x.zyl", "let x = ;");
        assert_eq!(diagnostics.len(), 1);
    }
}
