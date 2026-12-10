//! Semantic queries (`zyl query …`).
//!
//! Every query consumes the retained checker and the lowered MIR —
//! the same model the compiler itself used — never a second resolver.
//! Results carry the MIR symbol as the stable identifier and the
//! source span the answer came from.

use std::path::Path;

use zyl_common::{SourceMap, Span, json::quote};
use zyl_mir::{Callee, Program, Rvalue, Stmt};

/// One query answer.
#[derive(Clone, Debug)]
pub struct Hit {
    /// Stable identifier (MIR symbol, type name, or local name).
    pub label: String,
    /// The fact found, in stable machine-readable form.
    pub detail: String,
    pub span: Option<Span>,
}

fn lower(graph: &zyl_sema::ModuleGraph, checked: &zyl_sema::Checked) -> Result<Program, String> {
    if let Some(error) = checked.diagnostics.iter().find(|d| d.is_error()) {
        return Err(format!(
            "cannot query a program with errors: {} {}",
            error.code, error.message
        ));
    }
    zyl_mir::lower_graph(graph).map_err(|diagnostics| {
        diagnostics
            .first()
            .map(|d| format!("cannot query: {} {}", d.code, d.message))
            .unwrap_or_else(|| "cannot query: lowering failed".to_string())
    })
}

fn short_name(symbol: &str) -> &str {
    symbol.rsplit('.').next().unwrap_or(symbol)
}

/// `query callers <fn>`: every MIR call site of a function whose short
/// name (or symbol tail) matches `target`, with the calling function.
pub fn callers(path: &Path, target: &str) -> Result<(SourceMap, Vec<Hit>), String> {
    let (graph, _) = zyl_sema::load_with_std(path, &zyl_stdlib::sources());
    let checked = zyl_sema::check_retain(&graph);
    let program = lower(&graph, &checked)?;
    let targets: Vec<usize> = program
        .functions
        .iter()
        .enumerate()
        .filter(|(_, func)| {
            func.name == target
                || func.symbol == target
                || short_name(&func.symbol) == target
                || func.symbol.ends_with(&format!(".{target}"))
        })
        .map(|(index, _)| index)
        .collect();
    if targets.is_empty() {
        return Err(format!("no function named `{target}`"));
    }
    let mut hits = Vec::new();
    for func in &program.functions {
        for block in &func.blocks {
            for stmt in &block.stmts {
                if let Stmt::Assign { value, span, .. } = stmt
                    && let Rvalue::Call {
                        callee: Callee::Fn(index),
                        ..
                    } = value
                    && targets.contains(index)
                {
                    hits.push(Hit {
                        label: func.symbol.clone(),
                        detail: program.functions[*index].symbol.clone(),
                        span: Some(*span),
                    });
                }
            }
        }
    }
    Ok((checked.checker.graph.source_map.clone(), hits))
}

/// `query impls <trait>`: every `impl Trait for Type` in scope.
pub fn impls(path: &Path, trait_name: &str) -> Result<(SourceMap, Vec<Hit>), String> {
    let (graph, _) = zyl_sema::load_with_std(path, &zyl_stdlib::sources());
    let checked = zyl_sema::check_retain(&graph);
    let checker = &checked.checker;
    let Some(trait_id) = checker.traits.iter().position(|def| def.name == trait_name) else {
        return Err(format!("no trait named `{trait_name}`"));
    };
    let mut hits = Vec::new();
    for imp in checker
        .trait_impls
        .iter()
        .filter(|imp| imp.trait_id.0 as usize == trait_id)
    {
        hits.push(Hit {
            label: checker.ty_name(imp.self_ty),
            detail: format!("impl {trait_name}"),
            span: Some(imp.name_span),
        });
    }
    Ok((checked.checker.graph.source_map.clone(), hits))
}

/// `query effects <fn>`: the effect surface of a function declaration.
pub fn effects(path: &Path, target: &str) -> Result<(SourceMap, Vec<Hit>), String> {
    let (graph, _) = zyl_sema::load_with_std(path, &zyl_stdlib::sources());
    let checked = zyl_sema::check_retain(&graph);
    let checker = &checked.checker;
    let mut hits = Vec::new();
    for func in checker.fns.iter().filter(|func| func.name == target) {
        let mut detail = String::from("unsafe=");
        detail.push_str(if func.is_unsafe { "true" } else { "false" });
        detail.push_str(" extern=");
        detail.push_str(if func.is_extern { "true" } else { "false" });
        detail.push_str(" intrinsic=");
        detail.push_str(if func.intrinsic { "true" } else { "false" });
        detail.push_str(" requires=");
        detail.push_str(if func.has_requires { "true" } else { "false" });
        detail.push_str(&format!(" level={}", func.level));
        hits.push(Hit {
            label: func.name.clone(),
            detail,
            span: Some(func.name_span),
        });
    }
    if hits.is_empty() {
        return Err(format!("no function named `{target}`"));
    }
    Ok((checked.checker.graph.source_map.clone(), hits))
}

/// `query type <file>:<byte-offset>`: the MIR type of the innermost
/// local whose span covers the offset.
pub fn type_at(path: &Path, file: &str, offset: u32) -> Result<(SourceMap, Vec<Hit>), String> {
    let (graph, _) = zyl_sema::load_with_std(path, &zyl_stdlib::sources());
    let checked = zyl_sema::check_retain(&graph);
    let program = lower(&graph, &checked)?;
    let map = &graph.source_map;
    let mut best: Option<(u32, Hit)> = None;
    for func in &program.functions {
        for local in &func.locals {
            let span = local.span;
            if map.name(span) != file {
                continue;
            }
            let covers = span.start <= offset && offset < span.end
                || (span.is_empty() && span.start == offset);
            if covers {
                let size = span.end.saturating_sub(span.start);
                if best.as_ref().is_none_or(|(best_size, _)| size < *best_size) {
                    best = Some((
                        size,
                        Hit {
                            label: if local.name.is_empty() {
                                func.symbol.clone()
                            } else {
                                local.name.clone()
                            },
                            detail: format!("{}", local.ty),
                            span: Some(span),
                        },
                    ));
                }
            }
        }
    }
    Ok((map.clone(), best.map(|(_, hit)| hit).into_iter().collect()))
}

/// `query why-type <file>:<byte-offset>`: the innermost local's type
/// plus why it has that type (annotation, parameter, or inference).
pub fn why_type(path: &Path, file: &str, offset: u32) -> Result<(SourceMap, Vec<Hit>), String> {
    let (graph, _) = zyl_sema::load_with_std(path, &zyl_stdlib::sources());
    let checked = zyl_sema::check_retain(&graph);
    let program = lower(&graph, &checked)?;
    let map = &graph.source_map;
    let mut best: Option<(u32, String, zyl_mir::MirTy, Span, String)> = None;
    for func in &program.functions {
        for local in &func.locals {
            let span = local.span;
            if map.name(span) != file {
                continue;
            }
            let covers = span.start <= offset && offset < span.end
                || (span.is_empty() && span.start == offset);
            if covers {
                let size = span.end.saturating_sub(span.start);
                if best
                    .as_ref()
                    .is_none_or(|(best_size, ..)| size < *best_size)
                {
                    best = Some((
                        size,
                        local.name.clone(),
                        local.ty.clone(),
                        span,
                        func.symbol.clone(),
                    ));
                }
            }
        }
    }
    let Some((_size, name, ty, span, func_symbol)) = best else {
        return Ok((map.clone(), Vec::new()));
    };
    let checker = &checked.checker;
    let mut detail = format!("{ty}");
    // Parameter provenance from the enclosing declaration.
    let mut explained = false;
    if let Some(param) = checker.fns.iter().find_map(|func| {
        func.sig
            .params
            .iter()
            .find(|param| {
                !name.is_empty() && param.name == name && span_contains(param.span, span.start)
            })
            .map(|param| (func.name.clone(), checker.ty_name(param.ty)))
    }) {
        detail = format!("{} (parameter of `{}`)", param.1, param.0);
        explained = true;
    }
    if !explained {
        // Annotation provenance: smallest LetStmt/const containing the
        // local whose span carries a `: T` annotation.
        if let Some(module) = graph.modules.iter().enumerate().find_map(|(index, _)| {
            let id = zyl_sema::module::ModuleId(index as u32);
            (graph.file_of(id).file_id == span.file).then_some(id)
        }) {
            let tree = checker.tree_of(module);
            let source = checker.source_of(module);
            let mut stack = vec![tree.root()];
            let mut annotation: Option<(String, Span)> = None;
            while let Some(node) = stack.pop() {
                let node_span = tree.span(node);
                // LetStmt spans cover the signature (pattern +
                // annotation), not the initializer: also match a let
                // whose signature immediately precedes the local
                // (the `= init` gap).
                let gap = (node_span.end as usize).min(source.len())
                    ..(span.start as usize).min(source.len());
                let touches = node_span_is_ancestor(node_span, span)
                    || (matches!(
                        tree.kind(node),
                        zyl_parser::NodeKind::LetStmt | zyl_parser::NodeKind::ConstItem
                    ) && node_span.end <= span.start
                        && source.get(gap).is_some_and(|text| {
                            let trimmed = text.trim();
                            trimmed.is_empty() || trimmed == "="
                        }));
                if touches {
                    match tree.kind(node) {
                        zyl_parser::NodeKind::LetStmt | zyl_parser::NodeKind::ConstItem => {
                            let mut after_colon = false;
                            for element in zyl_sema::syntax::sig_children(tree, node) {
                                match element {
                                    zyl_parser::Element::Token(tok)
                                        if tree.token(tok).kind == zyl_lexer::TokenKind::Colon =>
                                    {
                                        after_colon = true;
                                    }
                                    zyl_parser::Element::Node(child)
                                        if after_colon
                                            && zyl_sema::check::is_type_kind(tree.kind(child)) =>
                                    {
                                        let text = source[tree.span(child).start as usize
                                            ..tree.span(child).end as usize]
                                            .trim()
                                            .to_string();
                                        annotation = Some((text, tree.span(child)));
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
                stack.extend(tree.child_nodes(node));
            }
            if let Some((text, annotation_span)) = annotation {
                let (line, col) = map.line_col(annotation_span);
                detail = format!(
                    "{ty} (declared as `{text}` at {}:{line}:{col})",
                    map.name(annotation_span)
                );
                explained = true;
            }
        }
    }
    if !explained {
        let short = func_symbol.rsplit('.').next().unwrap_or(&func_symbol);
        detail = format!("{ty} (inferred in `{short}`)");
    }
    Ok((
        map.clone(),
        vec![Hit {
            label: if name.is_empty() { func_symbol } else { name },
            detail,
            span: Some(span),
        }],
    ))
}

fn span_contains(span: Span, offset: u32) -> bool {
    span.start <= offset && offset < span.end
}

fn node_span_is_ancestor(outer: Span, inner: Span) -> bool {
    outer.file == inner.file && outer.start <= inner.start && inner.end <= outer.end
}

/// One hit as a schema-v1 JSON object.
pub fn hit_to_json(hit: &Hit, map: &SourceMap) -> String {
    let mut out = String::from("{");
    out.push_str(&format!("\"label\":{}", quote(&hit.label)));
    out.push_str(&format!(",\"detail\":{}", quote(&hit.detail)));
    out.push_str(",\"span\":");
    match &hit.span {
        Some(span) => {
            out.push_str(&format!(
                "{{\"file\":{},\"start\":{},\"end\":{}}}",
                quote(map.name(*span)),
                span.start,
                span.end
            ));
        }
        None => out.push_str("null"),
    }
    out.push_str(",\"schema\":1}");
    out
}
