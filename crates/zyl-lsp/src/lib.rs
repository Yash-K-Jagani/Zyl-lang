//! The Zyl language server: stdio JSON-RPC, one in-memory document
//! model. Analysis runs the retained checker (and MIR lowering for
//! clean programs) over the open buffer via
//! `ModuleGraph::from_single`, so hover/diagnostics never re-implement
//! a rule. Multi-file workspaces analyze the root file that is open;
//! other files are not published (recorded limitation).

pub mod json;

use std::collections::HashMap;
use std::io::{BufRead, Write};

use zyl_common::{Diagnostic, Severity, SourceMap, Span};
use zyl_mir::{Callee, Rvalue, Stmt};
use zyl_sema::ModuleGraph;

use json::Value;

const METHOD_NOT_FOUND: i64 = -32601;
const PARSE_ERROR: i64 = -32700;

/// Serve LSP over `reader`/`writer` until `exit`. Returns the process
/// exit code: 0 after a clean shutdown, 1 otherwise.
pub fn serve<R: BufRead, W: Write>(mut reader: R, mut writer: W) -> i32 {
    let mut server = Server::default();
    loop {
        let Some(message) = read_message(&mut reader) else {
            return if server.shutdown { 0 } else { 1 };
        };
        let parsed = match json::parse(&message) {
            Ok(value) => value,
            Err(_) => {
                let response = rpc_error(Value::Null, PARSE_ERROR, "parse error");
                if write_message(&mut writer, &response).is_err() {
                    return 1;
                }
                continue;
            }
        };
        let mut responses: Vec<Value> = Vec::new();
        let exit = server.handle(&parsed, &mut responses);
        for response in &responses {
            if write_message(&mut writer, response).is_err() {
                return 1;
            }
        }
        if exit {
            return if server.shutdown { 0 } else { 1 };
        }
    }
}

#[derive(Default)]
struct Server {
    docs: HashMap<String, String>,
    shutdown: bool,
    /// Last analysis, keyed by document text. Handlers re-run the
    /// checker over the cached graph instead of re-parsing the
    /// document and the whole stdlib per request.
    cache: std::cell::RefCell<Option<(String, Analysis)>>,
}

impl Server {
    fn handle(&mut self, message: &Value, out: &mut Vec<Value>) -> bool {
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        let id = message.get("id").cloned();
        match method {
            "exit" => return true,
            "shutdown" => {
                self.shutdown = true;
                if let Some(id) = id {
                    out.push(rpc_result(id, Value::Null));
                }
            }
            "initialize" => {
                if let Some(id) = id {
                    out.push(rpc_result(id, initialize_result()));
                }
            }
            "initialized" => {}
            "textDocument/didOpen" => {
                if let Some(doc) = params.get("textDocument") {
                    let uri = doc
                        .get("uri")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let text = doc
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let notification = self.publish(&uri, &text);
                    self.docs.insert(uri, text);
                    out.push(notification);
                }
            }
            "textDocument/didChange" => {
                let uri = params
                    .get("textDocument")
                    .and_then(|doc| doc.get("uri"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if let Some(changes) = params.get("contentChanges").and_then(Value::as_arr)
                    && let Some(last) = changes.last()
                    && let Some(text) = last.get("text").and_then(Value::as_str)
                {
                    let notification = self.publish(&uri, text);
                    self.docs.insert(uri, text.to_string());
                    out.push(notification);
                }
            }
            "textDocument/didClose" => {
                let uri = params
                    .get("textDocument")
                    .and_then(|doc| doc.get("uri"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                self.docs.remove(&uri);
                out.push(diagnostics_notification(&uri, Vec::new()));
            }
            "textDocument/hover" => {
                if let Some(id) = id {
                    out.push(rpc_result(id, self.hover(&params)));
                }
            }
            "textDocument/definition" => {
                if let Some(id) = id {
                    out.push(rpc_result(id, self.definition(&params)));
                }
            }
            "textDocument/references" => {
                if let Some(id) = id {
                    out.push(rpc_result(id, self.references(&params)));
                }
            }
            "textDocument/completion" => {
                if let Some(id) = id {
                    out.push(rpc_result(id, self.completion(&params)));
                }
            }
            "textDocument/codeAction" => {
                if let Some(id) = id {
                    out.push(rpc_result(id, self.code_action(&params)));
                }
            }
            "textDocument/rename" => {
                if let Some(id) = id {
                    out.push(rpc_result(id, self.rename(&params)));
                }
            }
            "textDocument/semanticTokens/full" => {
                if let Some(id) = id {
                    out.push(rpc_result(id, self.semantic_tokens(&params)));
                }
            }
            _ => {
                if let Some(id) = id {
                    out.push(rpc_error(
                        id,
                        METHOD_NOT_FOUND,
                        &format!("method not found: {method}"),
                    ));
                }
            }
        }
        false
    }

    fn analysis(&self, text: &str) -> std::cell::RefMut<'_, Analysis> {
        let mut slot = self.cache.borrow_mut();
        if slot.as_ref().map(|(cached, _)| cached.as_str()) != Some(text) {
            // Take the previous analysis out: the splice moves its tree
            // instead of copying every node.
            let previous = slot.take();
            let next = analyze_after(text, previous);
            *slot = Some((text.to_string(), next));
        }
        std::cell::RefMut::map(slot, |slot: &mut Option<(String, Analysis)>| {
            &mut slot.as_mut().expect("cache filled").1
        })
    }

    fn publish(&self, uri: &str, text: &str) -> Value {
        let analysis = self.analysis(text);
        let diagnostics: Vec<Value> = analysis
            .sema_diagnostics
            .iter()
            .map(|diagnostic| diagnostic_to_lsp(diagnostic, &analysis.graph.source_map))
            .collect();
        diagnostics_notification(uri, diagnostics)
    }

    fn doc_at<'a>(&'a self, params: &'a Value) -> Option<(&'a str, &'a str, u32)> {
        let uri = params.get("textDocument")?.get("uri")?.as_str()?;
        let text = self.docs.get(uri)?;
        let position = params.get("position")?;
        let line = position.get("line")?.as_u32()?;
        let character = position.get("character")?.as_u32()?;
        let offset = position_to_offset(text, line, character)?;
        Some((uri, text, offset))
    }

    fn hover(&self, params: &Value) -> Value {
        let Some((_uri, text, offset)) = self.doc_at(params) else {
            return Value::Null;
        };
        let analysis = self.analysis(text);
        let checked = recheck(&analysis);
        let checker = &checked.checker;
        // A declaration name with the cursor on it: show its signature.
        for func in &checker.fns {
            if span_contains(func.name_span, offset) {
                let params_text: Vec<String> = func
                    .sig
                    .params
                    .iter()
                    .map(|param| format!("{}: {}", param.name, checker.ty_name(param.ty)))
                    .collect();
                let ret = checker.ty_name(func.sig.ret);
                return hover_value(&format!(
                    "```zyl\nfn {}({}) -> {}\n```",
                    func.name,
                    params_text.join(", "),
                    ret
                ));
            }
        }
        // Otherwise: the MIR type of the innermost local at the offset.
        if checked.diagnostics.iter().any(|d| d.is_error()) {
            return Value::Null;
        }
        let Ok(program) = zyl_mir::lower_graph(&analysis.graph) else {
            return Value::Null;
        };
        let mut best: Option<(u32, String)> = None;
        for func in &program.functions {
            for local in &func.locals {
                if span_contains(local.span, offset) {
                    let size = local.span.end - local.span.start;
                    if best.as_ref().is_none_or(|(best_size, _)| size < *best_size) {
                        best = Some((
                            size,
                            format!(
                                "```zyl\n{}: {}\n```",
                                if local.name.is_empty() {
                                    func.symbol.as_str()
                                } else {
                                    local.name.as_str()
                                },
                                local.ty
                            ),
                        ));
                    }
                }
            }
        }
        best.map(|(_, text)| hover_value(&text))
            .unwrap_or(Value::Null)
    }

    fn definition(&self, params: &Value) -> Value {
        let Some((uri, text, offset)) = self.doc_at(params) else {
            return Value::Null;
        };
        let analysis = self.analysis(text);
        let checked = recheck(&analysis);
        let checker = &checked.checker;
        let mut spans: Vec<Span> = checker
            .fns
            .iter()
            .filter(|func| span_contains(func.name_span, offset))
            .map(|func| func.name_span)
            .collect();
        spans.extend(
            checker
                .adts
                .iter()
                .filter(|adt| span_contains(adt.span, offset))
                .map(|adt| adt.span),
        );
        spans.extend(
            checker
                .traits
                .iter()
                .filter(|def| span_contains(def.name_span, offset))
                .map(|def| def.name_span),
        );
        match spans.first() {
            Some(span) => location(uri, *span, &analysis.graph.source_map),
            None => Value::Null,
        }
    }

    fn references(&self, params: &Value) -> Value {
        let Some((uri, text, offset)) = self.doc_at(params) else {
            return Value::Null;
        };
        let analysis = self.analysis(text);
        let checked = recheck(&analysis);
        let checker = &checked.checker;
        let Some(func) = checker
            .fns
            .iter()
            .find(|func| span_contains(func.name_span, offset))
        else {
            return Value::Null;
        };
        if checked.diagnostics.iter().any(|d| d.is_error()) {
            return Value::Null;
        }
        let Ok(program) = zyl_mir::lower_graph(&analysis.graph) else {
            return Value::Null;
        };
        let target = program.functions.iter().position(|candidate| {
            short_name(&candidate.symbol) == func.name
                && (candidate.span.start == func.name_span.start
                    || program
                        .functions
                        .iter()
                        .filter(|other| short_name(&other.symbol) == func.name)
                        .count()
                        == 1)
        });
        let Some(target) = target else {
            return Value::Null;
        };
        let mut locations = Vec::new();
        for caller in &program.functions {
            for block in &caller.blocks {
                for stmt in &block.stmts {
                    if let Stmt::Assign { value, span, .. } = stmt
                        && let Rvalue::Call {
                            callee: Callee::Fn(index),
                            ..
                        } = value
                        && *index == target
                    {
                        locations.push(location(uri, *span, &analysis.graph.source_map));
                    }
                }
            }
        }
        Value::Arr(locations)
    }

    fn completion(&self, params: &Value) -> Value {
        let Some((_uri, text, offset)) = self.doc_at(params) else {
            return Value::Null;
        };
        let offset = offset as usize;
        let prefix_start = text[..offset.min(text.len())]
            .rfind(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_'))
            .map(|index| index + 1)
            .unwrap_or(0);
        let prefix = &text[prefix_start..offset];
        let analysis = self.analysis(text);
        let checked = recheck(&analysis);
        let checker = &checked.checker;
        let mut items: Vec<Value> = Vec::new();
        let mut push = |label: &str, detail: &str, kind: u32| {
            if label.starts_with(prefix) {
                items.push(json::obj(vec![
                    ("label", Value::Str(label.to_string())),
                    ("detail", Value::Str(detail.to_string())),
                    ("kind", Value::Num(f64::from(kind))),
                ]));
            }
        };
        for keyword in zyl_lexer::Keyword::ALL {
            push(keyword.as_str(), "keyword", 14);
        }
        for ty in zyl_lexer::PrimitiveType::ALL {
            push(ty.as_str(), "primitive type", 7);
        }
        for func in &checker.fns {
            push(&func.name, "function", 3);
        }
        for adt in &checker.adts {
            push(&adt.name, "type", 7);
        }
        for constant in &checker.consts {
            push(&constant.name, "constant", 6);
        }
        Value::Arr(items)
    }

    fn rename(&self, params: &Value) -> Value {
        let Some((uri, text, offset)) = self.doc_at(params) else {
            return Value::Null;
        };
        let Some(new_name) = params.get("newName").and_then(Value::as_str) else {
            return Value::Null;
        };
        if new_name.is_empty()
            || !new_name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        {
            return Value::Null;
        }
        let analysis = self.analysis(text);
        let checked = recheck(&analysis);
        let checker = &checked.checker;
        let Some(func) = checker
            .fns
            .iter()
            .find(|func| span_contains(func.name_span, offset))
        else {
            return Value::Null;
        };
        let map = &analysis.graph.source_map;
        let mut edits: Vec<Value> = vec![json::obj(vec![
            ("range", span_to_range(func.name_span, map)),
            ("newText", Value::Str(new_name.to_string())),
        ])];
        if !checked.diagnostics.iter().any(|d| d.is_error())
            && let Ok(program) = zyl_mir::lower_graph(&analysis.graph)
        {
            let unique = program
                .functions
                .iter()
                .filter(|other| short_name(&other.symbol) == func.name)
                .count()
                == 1;
            let target = program.functions.iter().position(|candidate| {
                short_name(&candidate.symbol) == func.name
                    && (candidate.span.start == func.name_span.start || unique)
            });
            if let Some(target) = target {
                for caller in &program.functions {
                    for block in &caller.blocks {
                        for stmt in &block.stmts {
                            if let Stmt::Assign { value, span, .. } = stmt
                                && let Rvalue::Call {
                                    callee: Callee::Fn(index),
                                    ..
                                } = value
                                && *index == target
                                && let Some(name_span) = name_within_span(text, *span, &func.name)
                            {
                                edits.push(json::obj(vec![
                                    ("range", span_to_range(name_span, map)),
                                    ("newText", Value::Str(new_name.to_string())),
                                ]));
                            }
                        }
                    }
                }
            }
        }
        json::obj(vec![("changes", json::obj(vec![(uri, Value::Arr(edits))]))])
    }

    fn semantic_tokens(&self, params: &Value) -> Value {
        let Some(uri) = params
            .get("textDocument")
            .and_then(|doc| doc.get("uri"))
            .and_then(Value::as_str)
        else {
            return Value::Null;
        };
        let Some(text) = self.docs.get(uri).map(String::as_str) else {
            return Value::Null;
        };
        let (tokens, _diagnostics) = zyl_lexer::lex(text, zyl_common::FileId(0));
        // Legend: 0 keyword, 1 type, 2 number, 3 string, 4 comment, 5 function.
        let mut data: Vec<u32> = Vec::new();
        let mut previous_line = 0u32;
        let mut previous_col = 0u32;
        for (index, token) in tokens.iter().enumerate() {
            use zyl_lexer::TokenKind;
            let token_type = match token.kind {
                TokenKind::Keyword(_) => 0,
                TokenKind::Primitive(_) => 1,
                TokenKind::Int | TokenKind::Float | TokenKind::Char => 2,
                TokenKind::Str | TokenKind::RawStr | TokenKind::ByteStr => 3,
                TokenKind::LineComment | TokenKind::BlockComment | TokenKind::DocComment => 4,
                TokenKind::Ident => {
                    // Function call: next significant token is `(`.
                    let followed_by_paren = tokens[index + 1..]
                        .iter()
                        .any(|next| !next.kind.is_trivia() && next.kind == TokenKind::LParen)
                        && tokens[index + 1..]
                            .iter()
                            .find(|next| !next.kind.is_trivia())
                            .is_some_and(|next| next.kind == TokenKind::LParen);
                    if followed_by_paren {
                        5
                    } else {
                        continue;
                    }
                }
                _ => continue,
            };
            let (line1, col1) = line_col_of(text, token.span.start);
            let line = line1.saturating_sub(1);
            let col = col1.saturating_sub(1);
            let length = text[token.span.start as usize..token.span.end as usize]
                .chars()
                .count() as u32;
            let delta_line = line.saturating_sub(previous_line);
            let delta_col = if delta_line == 0 {
                col.saturating_sub(previous_col)
            } else {
                col
            };
            data.extend([delta_line, delta_col, length, token_type, 0]);
            previous_line = line;
            previous_col = col;
        }
        json::obj(vec![(
            "data",
            Value::Arr(data.into_iter().map(|n| Value::Num(f64::from(n))).collect()),
        )])
    }

    fn code_action(&self, params: &Value) -> Value {
        let Some(uri) = params
            .get("textDocument")
            .and_then(|doc| doc.get("uri"))
            .and_then(Value::as_str)
        else {
            return Value::Null;
        };
        let Some(text) = self.docs.get(uri).map(String::as_str) else {
            return Value::Null;
        };
        let Some(range) = params.get("range") else {
            return Value::Null;
        };
        let Some(start) = range
            .get("start")
            .and_then(|start| start.get("line"))
            .and_then(Value::as_u32)
            .zip(
                range
                    .get("start")
                    .and_then(|start| start.get("character"))
                    .and_then(Value::as_u32),
            )
            .and_then(|(line, character)| position_to_offset(text, line, character))
        else {
            return Value::Null;
        };
        let analysis = self.analysis(text);
        let map = &analysis.graph.source_map;
        for diagnostic in &analysis.sema_diagnostics {
            let Some(fix) = &diagnostic.fix else { continue };
            if !span_contains(diagnostic.primary.span, start) {
                continue;
            }
            let edits: Vec<Value> = fix
                .edits
                .iter()
                .map(|edit| {
                    json::obj(vec![
                        ("range", span_to_range(edit.span, map)),
                        ("newText", Value::Str(edit.replacement.clone())),
                    ])
                })
                .collect();
            return Value::Arr(vec![json::obj(vec![
                (
                    "title",
                    Value::Str(format!("{} ({})", fix.description, diagnostic.code)),
                ),
                ("kind", Value::Str("quickfix".to_string())),
                (
                    "edit",
                    json::obj(vec![("changes", json::obj(vec![(uri, Value::Arr(edits))]))]),
                ),
            ])]);
        }
        Value::Null
    }
}

struct Analysis {
    graph: ModuleGraph,
    sema_diagnostics: Vec<Diagnostic>,
    /// Content-hash pairs of bodies already verified clean: the std
    /// pairs always, plus every user body from the last clean check
    /// (valid only while the declaration skeleton is unchanged).
    clean: std::collections::HashSet<(u64, u64)>,
    /// Declaration skeleton hash of the analyzed text; user pairs are
    /// reused only when it matches.
    skeleton: u64,
}

/// Parsed stdlib template, built once: cloning its trees per
/// analysis is far cheaper than re-lexing/re-parsing every std
/// module on each keystroke.
fn std_template() -> &'static ModuleGraph {
    static TEMPLATE: std::sync::OnceLock<ModuleGraph> = std::sync::OnceLock::new();
    TEMPLATE.get_or_init(|| {
        let (mut graph, _load) = ModuleGraph::from_single("main.zyl", "");
        graph.add_std_modules(&zyl_stdlib::sources());
        graph
    })
}

/// Body pairs of every std function (content hashes, graph-independent):
/// the shipped stdlib never changes at runtime, so its bodies are
/// always verified — the per-keystroke check skips them via the
/// same warm-cache mechanism the CLI uses for unchanged files.
fn std_clean_pairs() -> &'static std::collections::HashSet<(u64, u64)> {
    static PAIRS: std::sync::OnceLock<std::collections::HashSet<(u64, u64)>> =
        std::sync::OnceLock::new();
    PAIRS.get_or_init(|| {
        let mut pairs = std::collections::HashSet::new();
        for module in &std_template().modules {
            if module.path.first().map(String::as_str) != Some("std") {
                continue;
            }
            if let zyl_sema::module::ModuleKind::File { file, .. } = module.kind
                && let Some(module_file) = std_template().files.get(file)
            {
                pairs.extend(zyl_parser::fn_pairs(&module_file.tree, &module_file.source));
            }
        }
        pairs
    })
}

fn add_std_cached(graph: &mut ModuleGraph) {
    let template = std_template();
    for module in &template.modules {
        if module.path.first().map(String::as_str) != Some("std") {
            continue;
        }
        if graph.find_by_path(&module.path).is_some() {
            continue;
        }
        let zyl_sema::module::ModuleKind::File { file, .. } = module.kind else {
            continue;
        };
        let Some(source_file) = template.files.get(file) else {
            continue;
        };
        let file_id = graph
            .source_map
            .add(source_file.display.clone(), &source_file.source);
        let file_index = graph.files.len();
        graph.files.push(zyl_sema::module::ModuleFile {
            path: source_file.path.clone(),
            display: source_file.display.clone(),
            file_id,
            source: source_file.source.clone(),
            tree: source_file.tree.clone(),
        });
        let id = zyl_sema::module::ModuleId(graph.modules.len() as u32);
        graph.modules.push(zyl_sema::module::Module {
            id,
            path: module.path.clone(),
            kind: zyl_sema::module::ModuleKind::File {
                file: file_index,
                dir: std::path::PathBuf::new(),
            },
            name_span: None,
        });
    }
}

/// Analyze `text`, reusing bodies a previous analysis verified when its
/// declaration skeleton matches. Mirrors the CLI's incremental check:
/// a skeleton change (signature, type, attribute) falls back to std
/// pairs only; a body-only edit rechecks just the edited bodies.
///
/// The parse itself is incremental too: `previous` is consumed so the
/// old tree's unchanged nodes and tokens can be moved, and an edit
/// inside one top-level item re-parses only that item.
fn analyze_after(text: &str, previous: Option<(String, Analysis)>) -> Analysis {
    let (carried, spliced) = match previous {
        Some((_old_text, analysis)) => {
            let Analysis {
                graph,
                clean,
                skeleton,
                ..
            } = analysis;
            // Only splice onto a tree that parsed cleanly: a previous
            // error node may span its neighbours, and its recovery would
            // not be reproduced by parsing the region alone.
            let parsed_clean = !graph.load_diagnostics.iter().any(Diagnostic::is_error);
            let spliced = if parsed_clean {
                graph.into_root_source_tree().and_then(|(source, tree)| {
                    zyl_parser::reparse_owned(tree, &source, text, zyl_common::FileId(0))
                })
            } else {
                None
            };
            (Some((clean, skeleton)), spliced)
        }
        None => (None, None),
    };
    let (mut graph, body_only, item) = match spliced {
        Some(spliced) => (
            ModuleGraph::from_single_tree("main.zyl", text, spliced.tree, spliced.diagnostics),
            spliced.body_only,
            spliced.item,
        ),
        None => (ModuleGraph::from_single("main.zyl", text).0, false, None),
    };
    add_std_cached(&mut graph);
    let root = &graph.files[0];
    // A body-only splice cannot move the skeleton, so reuse the previous
    // hash instead of walking every body again.
    let skeleton = match (body_only, &carried) {
        (true, Some((_, previous))) => *previous,
        _ => zyl_parser::skeleton_hash(&root.tree, &root.source),
    };
    let mut clean = match carried {
        Some((clean, previous)) if previous == skeleton => clean,
        _ => std_clean_pairs().clone(),
    };
    let checked = zyl_sema::check_retain_cached(&graph, &clean);
    let diagnostics = checked.diagnostics.clone();
    drop(checked);
    if !diagnostics.iter().any(|diagnostic| diagnostic.is_error()) {
        // The warm path already holds every unchanged body pair; only
        // the spliced item can be new.
        if let (true, Some(item)) = (body_only, item) {
            if let Some(pair) = zyl_parser::fn_body_pair(&root.tree, &root.source, item) {
                clean.insert(pair);
            }
        } else {
            clean.extend(zyl_parser::fn_pairs(&root.tree, &root.source));
        }
    }
    Analysis {
        graph,
        sema_diagnostics: diagnostics,
        clean,
        skeleton,
    }
}

/// Run the checker over an analyzed graph. Handlers borrow the
/// graph and the checked result locally, so no self-referential
/// state is ever stored.
fn recheck(analysis: &Analysis) -> zyl_sema::Checked<'_> {
    zyl_sema::check_retain_cached(&analysis.graph, &analysis.clean)
}

fn short_name(symbol: &str) -> &str {
    symbol.rsplit('.').next().unwrap_or(symbol)
}

/// One-based (line, character) of a byte offset, counting unicode
/// scalar values like `SourceMap::line_col`.
fn line_col_of(text: &str, offset: u32) -> (u32, u32) {
    let offset = (offset as usize).min(text.len());
    let slice = &text[..offset];
    let line = slice.matches('\n').count() as u32 + 1;
    let col = slice.rsplit('\n').next().unwrap_or("").chars().count() as u32 + 1;
    (line, col)
}

/// The sub-span of `name` inside `span`'s text (first word match).
fn name_within_span(text: &str, span: Span, name: &str) -> Option<Span> {
    let slice = &text[span.start as usize..span.end as usize];
    let found = slice.find(name)?;
    Some(Span::new(
        span.file,
        span.start + found as u32,
        span.start + (found + name.len()) as u32,
    ))
}

fn span_contains(span: Span, offset: u32) -> bool {
    span.start <= offset && offset < span.end || (span.is_empty() && span.start == offset)
}

fn hover_value(markdown: &str) -> Value {
    json::obj(vec![(
        "contents",
        json::obj(vec![
            ("kind", Value::Str("markdown".to_string())),
            ("value", Value::Str(markdown.to_string())),
        ]),
    )])
}

fn location(uri: &str, span: Span, map: &SourceMap) -> Value {
    json::obj(vec![
        ("uri", Value::Str(uri.to_string())),
        ("range", span_to_range(span, map)),
    ])
}

fn span_to_range(span: Span, map: &SourceMap) -> Value {
    let file = map.get(span.file);
    let (start_line, start_col) = file.line_col(span.start);
    let (end_line, end_col) = file.line_col(span.end);
    json::obj(vec![
        (
            "start",
            position_value(start_line.saturating_sub(1), start_col.saturating_sub(1)),
        ),
        (
            "end",
            position_value(end_line.saturating_sub(1), end_col.saturating_sub(1)),
        ),
    ])
}

fn position_value(line: usize, character: usize) -> Value {
    json::obj(vec![
        ("line", Value::Num(line as f64)),
        ("character", Value::Num(character as f64)),
    ])
}

/// LSP position (0-based line, character = unicode scalar count) to a
/// byte offset. Mirrors `SourceMap::line_col` counting.
fn position_to_offset(text: &str, line: u32, character: u32) -> Option<u32> {
    let mut current_line = 0u32;
    let mut line_start = 0usize;
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if current_line == line {
            break;
        }
        if bytes[index] == b'\n' {
            current_line += 1;
            line_start = index + 1;
        }
        index += 1;
    }
    if current_line != line {
        return None;
    }
    let rest = &text[line_start.min(text.len())..];
    let mut count = 0u32;
    for (offset, _) in rest.char_indices() {
        if count == character {
            return Some((line_start + offset) as u32);
        }
        count += 1;
    }
    if count == character {
        return Some(text.len() as u32);
    }
    None
}

fn diagnostic_to_lsp(diagnostic: &Diagnostic, map: &SourceMap) -> Value {
    let severity = match diagnostic.severity {
        Severity::Error => 1,
        Severity::Warning => 2,
        Severity::Note => 3,
    };
    json::obj(vec![
        ("range", span_to_range(diagnostic.primary.span, map)),
        ("severity", Value::Num(f64::from(severity))),
        ("code", Value::Str(diagnostic.code.0.to_string())),
        ("source", Value::Str("zyl".to_string())),
        ("message", Value::Str(diagnostic.message.clone())),
    ])
}

fn diagnostics_notification(uri: &str, diagnostics: Vec<Value>) -> Value {
    json::obj(vec![
        ("jsonrpc", Value::Str("2.0".to_string())),
        (
            "method",
            Value::Str("textDocument/publishDiagnostics".to_string()),
        ),
        (
            "params",
            json::obj(vec![
                ("uri", Value::Str(uri.to_string())),
                ("diagnostics", Value::Arr(diagnostics)),
            ]),
        ),
    ])
}

fn initialize_result() -> Value {
    json::obj(vec![
        (
            "capabilities",
            json::obj(vec![
                ("textDocumentSync", Value::Num(1.0)),
                ("hoverProvider", Value::Bool(true)),
                ("definitionProvider", Value::Bool(true)),
                ("referencesProvider", Value::Bool(true)),
                ("completionProvider", json::obj(vec![])),
                ("codeActionProvider", Value::Bool(true)),
                ("renameProvider", Value::Bool(true)),
                (
                    "semanticTokensProvider",
                    json::obj(vec![(
                        "legend",
                        json::obj(vec![
                            (
                                "tokenTypes",
                                Value::Arr(
                                    ["keyword", "type", "number", "string", "comment", "function"]
                                        .iter()
                                        .map(|name| Value::Str(name.to_string()))
                                        .collect(),
                                ),
                            ),
                            ("tokenModifiers", Value::Arr(Vec::new())),
                        ]),
                    )]),
                ),
            ]),
        ),
        (
            "serverInfo",
            json::obj(vec![
                ("name", Value::Str("zyl-lsp".to_string())),
                ("version", Value::Str(zyl_driver_version())),
            ]),
        ),
    ])
}

fn zyl_driver_version() -> String {
    // Avoid a driver dependency cycle: the version is the workspace version.
    env!("CARGO_PKG_VERSION").to_string()
}

fn rpc_result(id: Value, result: Value) -> Value {
    json::obj(vec![
        ("jsonrpc", Value::Str("2.0".to_string())),
        ("id", id),
        ("result", result),
    ])
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json::obj(vec![
        ("jsonrpc", Value::Str("2.0".to_string())),
        ("id", id),
        (
            "error",
            json::obj(vec![
                ("code", Value::Num(code as f64)),
                ("message", Value::Str(message.to_string())),
            ]),
        ),
    ])
}

fn read_message<R: BufRead>(reader: &mut R) -> Option<String> {
    let mut content_length: Option<usize> = None;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => return None,
            Ok(_) => {}
            Err(_) => return None,
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some(value) = trimmed.strip_prefix("Content-Length:").map(str::trim) {
            content_length = value.parse().ok();
        }
    }
    let length = content_length?;
    let mut buffer = vec![0u8; length];
    reader.read_exact(&mut buffer).ok()?;
    String::from_utf8(buffer).ok()
}

fn write_message<W: Write>(writer: &mut W, value: &Value) -> std::io::Result<()> {
    let body = value.to_string();
    write!(writer, "Content-Length: {}\r\n\r\n{}", body.len(), body)?;
    writer.flush()
}

#[cfg(test)]
mod latency {
    use super::*;

    fn workspace(functions: usize) -> String {
        let mut text = String::new();
        for i in 0..functions {
            text.push_str(&format!("fn f_{i}(x: int) -> int {{\n"));
            text.push_str("    let mut y = x;\n");
            text.push_str(&format!("    y = y + {};\n", i % 97));
            text.push_str("    y = y * 2;\n");
            text.push_str("    if y > 1000 { y = y - 7; }\n");
            text.push_str("    y\n");
            text.push_str("}\n");
        }
        text.push_str("fn main() -> () { print(f_0(1)); }\n");
        text
    }

    /// Stage timing for the 56k-line / 8000-function synthetic
    /// workspace behind the edit->diagnostic row. Ignored by default:
    /// run with `cargo test -p zyl-lsp --lib -- --ignored --nocapture`.
    #[test]
    #[ignore = "latency probe: 56k-line workspace"]
    fn workspace_scale_latency() {
        let text = workspace(8000);
        eprintln!("input: {} bytes", text.len());

        let start = std::time::Instant::now();
        let (mut graph, _) = ModuleGraph::from_single("main.zyl", &text);
        eprintln!("lex+parse: {:?}", start.elapsed());

        let start = std::time::Instant::now();
        add_std_cached(&mut graph);
        eprintln!("std template: {:?}", start.elapsed());

        let start = std::time::Instant::now();
        let first = analyze_after(&text, None);
        eprintln!(
            "analyze cold: {:?} ({} diagnostics)",
            start.elapsed(),
            first.sema_diagnostics.len()
        );

        let edited = text.replacen("y = y + 0;", "y = y + 1;", 1);
        let start = std::time::Instant::now();
        let spliced = graph.into_root_source_tree().and_then(|(source, tree)| {
            zyl_parser::reparse_owned(tree, &source, &edited, zyl_common::FileId(0))
        });
        eprintln!(
            "reparse (owned): {:?} (spliced: {})",
            start.elapsed(),
            spliced.is_some()
        );
        if let Some(spliced) = &spliced {
            eprintln!(
                "fast: {} body-only: {} skeleton equal: {}",
                spliced.fast,
                spliced.body_only,
                zyl_parser::skeleton_hash(&spliced.tree, &edited)
                    == zyl_parser::skeleton_hash(&first.graph.files[0].tree, &text)
            );
        }
        let start = std::time::Instant::now();
        let second = analyze_after(&edited, Some((text.clone(), first)));
        eprintln!(
            "analyze after one-body edit: {:?} ({} diagnostics, {} clean pairs)",
            start.elapsed(),
            second.sema_diagnostics.len(),
            second.clean.len()
        );

        let start = std::time::Instant::now();
        let checked = zyl_sema::check_retain_cached(&second.graph, &second.clean);
        eprintln!(
            "recheck (hover path): {:?} ({} diagnostics)",
            start.elapsed(),
            checked.diagnostics.len()
        );
    }
}
