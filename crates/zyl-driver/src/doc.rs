//! `zyl doc`: the stdlib catalogue. Every public item in the scanned
//! sources needs a `///` doc comment immediately above it; `--check`
//! fails (listing offenders) when one is missing.

use std::path::{Path, PathBuf};

use zyl_common::SourceMap;
use zyl_lexer::TokenKind;
use zyl_parser::{Element, NodeKind};

/// One documented (or undocumented) public item.
pub struct DocItem {
    pub file: String,
    pub line: usize,
    pub name: String,
    pub signature: String,
    pub docs: Vec<String>,
}

fn signature_of(source: &str, start: usize) -> String {
    let rest = &source[start..];
    let mut end = rest.len();
    let mut depth = 0i32;
    for (index, ch) in rest.char_indices() {
        match ch {
            '{' | '(' | '[' => {
                if depth == 0 && ch == '{' {
                    end = index;
                    break;
                }
                depth += 1;
            }
            '}' | ')' | ']' => depth -= 1,
            ';' if depth == 0 => {
                end = index + 1;
                break;
            }
            _ => {}
        }
    }
    let text: String = rest[..end].chars().filter(|c| *c != '\n').collect();
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.len() > 100 {
        format!("{}…", &collapsed[..97])
    } else {
        collapsed
    }
}

/// Collect public items (with preceding `///` docs) from `dir`'s
/// `.zyl` files, sorted by file then position.
pub fn collect(dir: &Path) -> Result<Vec<DocItem>, String> {
    let mut files: Vec<PathBuf> = Vec::new();
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("cannot read `{}`: {e}", dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "zyl") {
            files.push(path);
        }
    }
    files.sort();
    let mut items = Vec::new();
    for file in files {
        let source = std::fs::read_to_string(&file)
            .map_err(|e| format!("cannot read `{}`: {e}", file.display()))?;
        let display = file.display().to_string();
        items.extend(collect_in_file(&display, &source));
    }
    Ok(items)
}

fn collect_in_file(display: &str, source: &str) -> Vec<DocItem> {
    let mut map = SourceMap::new();
    let file_id = map.add(display.to_string(), source.to_string());
    let (tree, _) = zyl_parser::parse(source, file_id);
    let mut out = Vec::new();
    // Doc comments keyed by the line they start on.
    let mut doc_lines: Vec<(usize, String)> = Vec::new();
    for token in tree.tokens() {
        if token.kind == TokenKind::DocComment {
            let (line, _) = map.line_col(token.span);
            let text = token
                .text(source)
                .trim_start_matches('/')
                .trim()
                .to_string();
            doc_lines.push((line, text));
        }
    }
    for index in 0..tree.node_count() as u32 {
        let node = zyl_parser::NodeId(index);
        let kind = tree.kind(node);
        if !matches!(
            kind,
            NodeKind::Fn
                | NodeKind::Struct
                | NodeKind::Enum
                | NodeKind::Trait
                | NodeKind::TypeAlias
                | NodeKind::ConstItem
        ) {
            continue;
        }
        // Public: a direct `pub` token child.
        let is_pub = tree.children(node).iter().any(|element| {
            matches!(element, Element::Token(t) if tree.token(*t).kind == TokenKind::Keyword(zyl_lexer::Keyword::Pub))
        });
        if !is_pub {
            continue;
        }
        let Some((name, _)) = zyl_sema::syntax::item_name(&tree, source, node) else {
            continue;
        };
        let Some((_, _, first_span)) = zyl_sema::syntax::first_significant_token(&tree, node)
        else {
            continue;
        };
        let (line, _) = map.line_col(first_span);
        // Docs: consecutive /// lines immediately above the item line.
        let mut docs: Vec<String> = Vec::new();
        let mut want = line;
        for (doc_line, text) in doc_lines.iter().rev() {
            if *doc_line == want - 1 {
                docs.push(text.clone());
                want = *doc_line;
            } else if *doc_line >= want {
                continue;
            } else {
                break;
            }
        }
        docs.reverse();
        out.push(DocItem {
            file: display.to_string(),
            line,
            name,
            signature: signature_of(source, first_span.start as usize),
            docs,
        });
    }
    out
}

/// Render the catalogue (documented items only are listed with docs;
/// undocumented ones get a placeholder line).
pub fn render(items: &[DocItem]) -> String {
    let mut out = String::new();
    for item in items {
        out.push_str(&format!("{}:{} {}\n", item.file, item.line, item.name));
        out.push_str(&format!("    {}\n", item.signature));
        if item.docs.is_empty() {
            out.push_str("    (undocumented)\n");
        } else {
            for line in &item.docs {
                out.push_str(&format!("    {line}\n"));
            }
        }
    }
    out
}

/// Items missing docs, as `file:line name` lines.
pub fn undocumented(items: &[DocItem]) -> Vec<String> {
    items
        .iter()
        .filter(|item| item.docs.is_empty())
        .map(|item| format!("{}:{} {}", item.file, item.line, item.name))
        .collect()
}
