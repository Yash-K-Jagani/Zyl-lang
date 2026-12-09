//! Import resolution: `import crate::a::{X, y};` binds names in the
//! importing module. Globs are `E7003`; unknown names are `E1002` with a
//! suggestion; importing a private item is `E1003`.

use zyl_lexer::TokenKind;
use zyl_parser::{Element, NodeId, NodeKind};

use crate::check::Checker;
use crate::module::ModuleId;
use crate::resolve::Resolved;
use crate::syntax;

impl<'g> Checker<'g> {
    pub fn process_imports(&mut self) {
        let module_count = self.graph.modules.len();
        for module_index in 0..module_count {
            let module = ModuleId(module_index as u32);
            self.current_module = module;
            let items = self.graph.items_of(module);
            for item in items {
                if self.tree_of(module).kind(item) == NodeKind::Import {
                    self.process_import(module, item);
                }
            }
        }
        self.current_module = self.graph.root;
    }

    fn process_import(&mut self, module: ModuleId, item: NodeId) {
        let tree = self.tree_of(module);
        let source = self.source_of(module);

        // Glob anywhere in the import is E7003, reported once.
        if let Some(star_span) = find_star_token(tree, item) {
            self.diagnostics.push(
                zyl_common::Diagnostic::error(
                    "E7003",
                    "glob imports are not allowed".to_string(),
                    star_span,
                )
                .with_primary_label("import each name explicitly")
                .with_help("write `import crate::a::{X, y};` with the names you use"),
            );
            return;
        }

        let tree_node = syntax::first_child_of_kind(tree, item, NodeKind::ImportTree);
        // Segments before the ImportTree node (or all segments without one).
        let mut segments: Vec<(String, zyl_common::Span)> = Vec::new();
        let mut names: Vec<(String, zyl_common::Span)> = Vec::new();
        for element in syntax::sig_children(tree, item) {
            match element {
                Element::Node(child) if Some(child) == tree_node => {
                    for inner in syntax::sig_children(tree, child) {
                        if let Element::Token(t) = inner {
                            let token = tree.token(t);
                            if token.kind == TokenKind::Ident {
                                names.push((token.text(source).to_string(), token.span));
                            }
                        }
                    }
                }
                Element::Token(t) => {
                    let token = tree.token(t);
                    if matches!(token.kind, TokenKind::Ident)
                        || matches!(
                            token.kind,
                            TokenKind::Keyword(
                                zyl_lexer::Keyword::Crate
                                    | zyl_lexer::Keyword::SelfValue
                                    | zyl_lexer::Keyword::SelfType
                            )
                        )
                    {
                        segments.push((token.text(source).to_string(), token.span));
                    }
                }
                Element::Node(_) => {}
            }
        }

        let (base_segments, wanted) = if tree_node.is_some() {
            (segments, names)
        } else {
            match segments.split_last() {
                Some((last, head)) => (head.to_vec(), vec![last.clone()]),
                None => return,
            }
        };
        if base_segments.is_empty() {
            return;
        }

        // Resolve the base to a module.
        let base_module = match self.resolve_path(module, &base_segments, false) {
            Some(Resolved::Module(id)) => id,
            _ => {
                let (name, span) = base_segments.last().expect("checked").clone();
                let candidates = self.candidate_names(module);
                self.report_unknown(module, &name, span, &candidates);
                return;
            }
        };

        for (name, span) in wanted {
            let Some(def) = self.lookup_item(base_module, &name) else {
                let candidates: Vec<String> = self.module_items[base_module.0 as usize]
                    .iter()
                    .map(|(item_name, _, _)| item_name.clone())
                    .collect();
                self.report_unknown(module, &name, span, &candidates);
                continue;
            };
            if base_module != module {
                self.check_visibility(module, base_module, &name, span);
            }
            if self.module_item_map[module.0 as usize].contains_key(&name) {
                self.diag(
                    "E1005",
                    format!("`{name}` is already defined in this module"),
                    span,
                );
                continue;
            }
            self.imports[module.0 as usize].insert(name, def);
        }
    }
}

fn find_star_token(tree: &zyl_parser::Tree, id: NodeId) -> Option<zyl_common::Span> {
    for element in tree.children(id) {
        match *element {
            Element::Token(t) => {
                if tree.token(t).kind == TokenKind::Star {
                    return Some(tree.token(t).span);
                }
            }
            Element::Node(child) => {
                if let Some(span) = find_star_token(tree, child) {
                    return Some(span);
                }
            }
        }
    }
    None
}
