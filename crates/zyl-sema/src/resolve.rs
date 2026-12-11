//! Declaration collection and path resolution.
//!
//! Names are registered per module before any signature or body is checked,
//! so forward references and mutual recursion work, and a use of a name
//! declared later in the same module is not an error. Duplicate names in a
//! module are `E1005`; shadowing a prelude name is `E1004`; an unknown name
//! is `E1002` reported once per (module, name) to keep cascades out.

use zyl_lexer::{Keyword, TokenKind};
use zyl_parser::{NodeId, NodeKind};

use crate::check::{
    AdtDef, AdtKind, AliasDef, Checker, ConstDef, FnDef, FnSig, ItemDef, PRELUDE, PRELUDE_TRAITS,
    PendingImpl, TraitDef, TraitId,
};
use crate::intern::TyId;
use crate::module::ModuleId;
use crate::syntax;
use crate::ty::{AdtId, Ty};
use zyl_common::Span;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Resolved {
    Fn(usize),
    Adt(AdtId),
    Variant { adt: AdtId, index: usize },
    Const(usize),
    Alias(usize),
    Module(ModuleId),
    Trait(TraitId),
}

impl From<ItemDef> for Resolved {
    fn from(def: ItemDef) -> Self {
        match def {
            ItemDef::Fn(id) => Resolved::Fn(id),
            ItemDef::Adt(id) => Resolved::Adt(id),
            ItemDef::Variant { adt, index } => Resolved::Variant { adt, index },
            ItemDef::Const(id) => Resolved::Const(id),
            ItemDef::Alias(id) => Resolved::Alias(id),
            ItemDef::Module(id) => Resolved::Module(id),
            ItemDef::Trait(id) => Resolved::Trait(id),
        }
    }
}

impl<'g> Checker<'g> {
    pub fn collect_declarations(&mut self) {
        // Module items: every non-root module registers under its parent.
        let module_paths: Vec<Vec<String>> = self
            .graph
            .modules
            .iter()
            .map(|module| module.path.clone())
            .collect();
        for (index, path) in module_paths.iter().enumerate() {
            if path.is_empty() {
                continue;
            }
            let parent_path = &path[..path.len() - 1];
            if let Some(parent) = self.graph.find_by_path(parent_path) {
                let name = path.last().expect("path").clone();
                let span = self.graph.modules[index].name_span.unwrap_or(Span::empty(
                    self.graph.file_of(ModuleId(index as u32)).file_id,
                    0,
                ));
                self.register_item(
                    parent,
                    name,
                    ItemDef::Module(ModuleId(index as u32)),
                    span,
                    true,
                );
            }
        }

        let module_count = self.graph.modules.len();
        for module_index in 0..module_count {
            let module = ModuleId(module_index as u32);
            self.current_module = module;
            let items = self.graph.items_of(module);
            for item in items {
                self.declare_item(module, item);
            }
        }
        self.current_module = self.graph.root;
    }

    /// Register one free function or foreign declaration. `extern` block
    /// members pass `is_extern = true`; a `extern "C" fn ...;` item sets it
    /// from its prefix.
    fn declare_fn(&mut self, module: ModuleId, item: NodeId, is_extern: bool) {
        let tree = self.tree_of(module);
        let Some((name, name_span)) = syntax::item_name(tree, self.source_of(module), item) else {
            return;
        };
        if PRELUDE.contains(&name.as_str()) || PRELUDE_TRAITS.contains(&name.as_str()) {
            self.diag(
                "E1004",
                format!("`{name}` is provided by the prelude and cannot be redefined"),
                name_span,
            );
        }
        let id = self.fns.len();
        self.fns.push(FnDef {
            name: name.clone(),
            module,
            node: item,
            sig: FnSig {
                params: Vec::new(),
                ret: self.error_ty(),
            },
            name_span,
            is_method: false,
            is_unsafe: syntax::has_direct_kw(tree, item, Keyword::Unsafe),
            is_extern,
            has_requires: syntax::has_requires_contract(tree, self.source_of(module), item),
            self_adt: None,
            has_arrow: syntax::has_direct_token(tree, item, TokenKind::Arrow),
            sig_resolved: false,
            generic_params: self.generic_param_names(module, item),
            owner_generic_params: Vec::new(),
            impl_self_ty: None,
            trait_id: None,
            bounds: Vec::new(),
            level: syntax::fn_level(tree, self.source_of(module), item, self.default_level),
            pure: syntax::fn_is_pure(tree, self.source_of(module), item),
            intrinsic: false,
        });
        self.register_item(module, name, ItemDef::Fn(id), name_span, false);
    }

    fn declare_item(&mut self, module: ModuleId, item: NodeId) {
        let tree = self.tree_of(module);
        let kind = tree.kind(item);
        // `extern "C" { ... }`: the members are ordinary foreign function
        // declarations in this module's scope.
        if kind == NodeKind::ExternBlock {
            let members = syntax::child_nodes(tree, item);
            for member in members {
                if tree.kind(member) == NodeKind::Fn {
                    self.declare_fn(module, member, true);
                }
            }
            return;
        }
        match kind {
            NodeKind::Fn
            | NodeKind::Struct
            | NodeKind::Enum
            | NodeKind::TypeAlias
            | NodeKind::ConstItem => {
                let Some((name, name_span)) = syntax::item_name(tree, self.source_of(module), item)
                else {
                    return;
                };
                if kind != NodeKind::Fn
                    && (PRELUDE.contains(&name.as_str()) || PRELUDE_TRAITS.contains(&name.as_str()))
                {
                    self.diag(
                        "E1004",
                        format!("`{name}` is provided by the prelude and cannot be redefined"),
                        name_span,
                    );
                }
                let item_generic_params = self.generic_param_names(module, item);
                match kind {
                    NodeKind::Fn => {
                        let is_extern = syntax::has_direct_kw(tree, item, Keyword::Extern);
                        self.declare_fn(module, item, is_extern);
                    }
                    NodeKind::Struct | NodeKind::Enum => {
                        let id = AdtId(self.adts.len() as u32);
                        let generic_count = self.generic_param_names(module, item).len();
                        self.adts.push(AdtDef {
                            name: name.clone(),
                            module: Some(module),
                            kind: if kind == NodeKind::Struct {
                                AdtKind::Struct
                            } else {
                                AdtKind::Enum
                            },
                            span: name_span,
                            generic_params: generic_count,
                            generic_param_names: item_generic_params.clone(),
                            prelude: false,
                            fields: Vec::new(),
                            variants: Vec::new(),
                            node: Some(item),
                            bounds: Vec::new(),
                        });
                        self.register_item(module, name, ItemDef::Adt(id), name_span, false);
                    }
                    NodeKind::TypeAlias => {
                        let id = self.aliases.len();
                        self.aliases.push(AliasDef {
                            name: name.clone(),
                            module,
                            node: item,
                            target: None,
                            resolving: false,
                            name_span,
                            generic_params: item_generic_params.clone(),
                        });
                        self.register_item(module, name, ItemDef::Alias(id), name_span, false);
                    }
                    NodeKind::ConstItem => {
                        let id = self.consts.len();
                        self.consts.push(ConstDef {
                            name: name.clone(),
                            module,
                            node: item,
                            ty: None,
                            name_span,
                        });
                        self.register_item(module, name, ItemDef::Const(id), name_span, false);
                    }
                    _ => unreachable!(),
                }
            }
            NodeKind::Trait => {
                self.declare_trait(module, item);
            }
            NodeKind::Impl => {
                self.declare_impl(module, item);
            }
            NodeKind::Mod => {
                // File-backed modules are loaded by the module graph. In a
                // single in-memory file there is nowhere to load them from.
                if self.graph.single_file
                    && !syntax::has_direct_token(tree, item, TokenKind::LBrace)
                    && let Some((name, name_span)) =
                        syntax::item_name(tree, self.source_of(module), item)
                {
                    self.diagnostics.push(
                        zyl_common::Diagnostic::error(
                            "E7004",
                            format!("cannot find a file for module `{name}`"),
                            name_span,
                        )
                        .with_primary_label("declared here")
                        .with_help("single-file checks cannot load other files; check the crate path instead"),
                    );
                }
            }
            _ => {}
        }
    }

    fn declare_impl(&mut self, module: ModuleId, item: NodeId) {
        let tree = self.tree_of(module);
        let impl_generic_params = self.generic_param_names(module, item);
        let mut methods = Vec::new();
        let mut assoc: Vec<NodeId> = Vec::new();
        for member in members_after_lbrace(self, module, item) {
            if tree.kind(member) == NodeKind::TypeAlias {
                assoc.push(member);
                continue;
            }
            if tree.kind(member) != NodeKind::Fn {
                continue;
            }
            let Some((name, name_span)) = syntax::item_name(tree, self.source_of(module), member)
            else {
                continue;
            };
            let id = self.fns.len();
            self.fns.push(FnDef {
                name,
                module,
                node: member,
                sig: FnSig {
                    params: Vec::new(),
                    ret: self.error_ty(),
                },
                name_span,
                is_method: true,
                is_unsafe: syntax::has_direct_kw(tree, member, Keyword::Unsafe),
                is_extern: syntax::has_direct_kw(tree, member, Keyword::Extern),
                has_requires: syntax::has_requires_contract(tree, self.source_of(module), member),
                self_adt: None,
                has_arrow: syntax::has_direct_token(tree, member, TokenKind::Arrow),
                sig_resolved: false,
                generic_params: self.generic_param_names(module, member),
                owner_generic_params: impl_generic_params.clone(),
                impl_self_ty: None,
                trait_id: None,
                bounds: Vec::new(),
                level: syntax::fn_level(tree, self.source_of(module), member, self.default_level),
                pure: syntax::fn_is_pure(tree, self.source_of(module), member),
                intrinsic: false,
            });
            methods.push(id);
        }
        self.pending_impls.push(PendingImpl {
            module,
            node: item,
            methods,
            assoc,
        });
    }

    fn declare_trait(&mut self, module: ModuleId, item: NodeId) {
        let tree = self.tree_of(module);
        let source = self.source_of(module);
        let Some((name, name_span)) = syntax::item_name(tree, source, item) else {
            return;
        };
        if PRELUDE.contains(&name.as_str()) || PRELUDE_TRAITS.contains(&name.as_str()) {
            self.diag(
                "E1004",
                format!("`{name}` is provided by the prelude and cannot be redefined"),
                name_span,
            );
        }
        let id = TraitId(self.traits.len() as u32);
        let generic_params = self.generic_param_names(module, item);
        // Methods see `Self` first, then the trait's parameters.
        let mut owner_generic_params = vec!["Self".to_string()];
        owner_generic_params.extend(generic_params.iter().cloned());
        let self_ty = self.interner.intern(Ty::Param(0));
        let mut methods: Vec<usize> = Vec::new();
        let mut assoc_types: Vec<crate::check::AssocTypeDef> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for member in members_after_lbrace(self, module, item) {
            // Trait bodies wrap each member in a `TraitItem` node.
            let member = match tree.kind(member) {
                NodeKind::TraitItem => match syntax::child_nodes(tree, member).first().copied() {
                    Some(child) => child,
                    None => continue,
                },
                _ => member,
            };
            if tree.kind(member) == NodeKind::TypeAlias {
                let Some((assoc_name, assoc_span)) = syntax::item_name(tree, source, member) else {
                    continue;
                };
                if assoc_types.iter().any(|assoc| assoc.name == assoc_name) {
                    self.diag(
                        "E3017",
                        format!("trait `{name}` declares associated type `{assoc_name}` twice"),
                        assoc_span,
                    );
                    continue;
                }
                let has_default = syntax::sig_children(tree, member).iter().any(|element| {
                    matches!(element, zyl_parser::Element::Token(t) if tree.token(*t).kind == TokenKind::Eq)
                });
                assoc_types.push(crate::check::AssocTypeDef {
                    name: assoc_name,
                    name_span: assoc_span,
                    has_default,
                    default_ty: None,
                });
                continue;
            }
            if tree.kind(member) != NodeKind::Fn {
                continue;
            }
            let Some((method_name, method_span)) = syntax::item_name(tree, source, member) else {
                continue;
            };
            if seen.contains(&method_name) {
                self.diag(
                    "E3012",
                    format!("trait `{name}` declares `{method_name}` twice"),
                    method_span,
                );
                continue;
            }
            seen.push(method_name.clone());
            let fn_id = self.fns.len();
            self.fns.push(FnDef {
                name: method_name,
                module,
                node: member,
                sig: FnSig {
                    params: Vec::new(),
                    ret: self.error_ty(),
                },
                name_span: method_span,
                is_method: true,
                is_unsafe: syntax::has_direct_kw(tree, member, Keyword::Unsafe),
                is_extern: false,
                has_requires: syntax::has_requires_contract(tree, self.source_of(module), member),
                self_adt: None,
                has_arrow: syntax::has_direct_token(tree, member, TokenKind::Arrow),
                sig_resolved: false,
                generic_params: self.generic_param_names(module, member),
                owner_generic_params: owner_generic_params.clone(),
                impl_self_ty: Some(self_ty),
                trait_id: Some(id),
                bounds: Vec::new(),
                level: syntax::fn_level(tree, self.source_of(module), member, self.default_level),
                pure: syntax::fn_is_pure(tree, self.source_of(module), member),
                intrinsic: false,
            });
            methods.push(fn_id);
        }
        self.traits.push(TraitDef {
            name: name.clone(),
            module,
            node: item,
            name_span,
            prelude: false,
            generic_params,
            supertraits: Vec::new(),
            methods,
            assoc_types,
            bounds: Vec::new(),
        });
        self.register_item(module, name, ItemDef::Trait(id), name_span, false);
    }

    /// Register `name` in `module`, reporting duplicates (`E1005`).
    /// `module_item` registrations (from the graph walk) never duplicate.
    pub fn register_item(
        &mut self,
        module: ModuleId,
        name: String,
        def: ItemDef,
        span: Span,
        module_item: bool,
    ) {
        let index = module.0 as usize;
        if let Some(existing) = self.module_item_map[index].get(&name) {
            if !module_item {
                let existing_span = self.module_items[index]
                    .iter()
                    .find(|(n, _, _)| *n == name)
                    .map(|(_, _, s)| *s)
                    .unwrap_or(span);
                let mut diagnostic = zyl_common::Diagnostic::error(
                    "E1005",
                    format!("`{name}` is already defined in this module"),
                    span,
                )
                .with_primary_label("duplicate definition")
                .with_secondary(existing_span, "first defined here");
                diagnostic.help = Some("rename one of the definitions".to_string());
                self.diagnostics.push(diagnostic);
                let _ = existing;
            }
            return;
        }
        self.module_items[index].push((name.clone(), def, span));
        self.module_item_map[index].insert(name, def);
    }

    pub fn lookup_item(&self, module: ModuleId, name: &str) -> Option<ItemDef> {
        self.module_item_map
            .get(module.0 as usize)
            .and_then(|map| map.get(name).copied())
            .or_else(|| self.imports[module.0 as usize].get(name).copied())
    }

    pub fn item_span_of(&self, module: ModuleId, _def: ItemDef) -> Option<Span> {
        let _ = module;
        None
    }

    pub fn is_pub_item(&self, module: ModuleId, name: &str) -> bool {
        // `pub` is a direct token of the declaring item node.
        let Some(def) = self.module_item_map[module.0 as usize].get(name).copied() else {
            return false;
        };
        let node = match def {
            // Compiler-synthesized intrinsics (std::thread::spawn) have
            // no source node; they are public by construction.
            ItemDef::Fn(id) if self.fns[id].intrinsic && self.fns[id].node.0 == 0 => return true,
            ItemDef::Fn(id) => Some(self.fns[id].node),
            ItemDef::Adt(id) => self.adts[id.0 as usize].node,
            ItemDef::Const(id) => Some(self.consts[id].node),
            ItemDef::Alias(id) => Some(self.aliases[id].node),
            ItemDef::Module(_) | ItemDef::Variant { .. } | ItemDef::Trait(_) => return true,
        };
        let Some(node) = node else { return false };
        syntax::is_pub(self.tree_of(module), node)
    }

    /// Whether `name` in `defining` may be used from `current`.
    pub fn check_visibility(
        &mut self,
        current: ModuleId,
        defining: ModuleId,
        name: &str,
        span: Span,
    ) {
        if current == defining {
            return;
        }
        if !self.is_pub_item(defining, name) {
            let owner = self.graph.module(defining).display_path();
            self.diagnostics.push(
                zyl_common::Diagnostic::error(
                    "E1003",
                    format!("`{name}` is private to `{owner}`"),
                    span,
                )
                .with_primary_label("not accessible here")
                .with_help(format!(
                    "mark it `pub` in `{owner}`, or import it into its own module"
                )),
            );
        }
    }

    /// Report an unknown name once per (module, name), with a suggestion.
    pub fn report_unknown(
        &mut self,
        module: ModuleId,
        name: &str,
        span: Span,
        candidates: &[String],
    ) {
        if !self.reported_unknown.insert((module, name.to_string())) {
            return;
        }
        let mut diagnostic =
            zyl_common::Diagnostic::error("E1002", format!("unknown name `{name}`"), span)
                .with_primary_label("not defined here");
        if let Some(suggestion) = syntax::nearest(name, candidates.iter().map(String::as_str)) {
            diagnostic.help = Some(format!("did you mean `{suggestion}`?"));
            // A structured fix for the common typo case.
            diagnostic.fix = Some(zyl_common::Fix {
                description: format!("replace `{name}` with `{suggestion}`"),
                edits: vec![zyl_common::Edit {
                    span,
                    expected: name.to_string(),
                    replacement: suggestion.to_string(),
                }],
            });
        }
        self.diagnostics.push(diagnostic);
    }

    pub fn candidate_names(&self, module: ModuleId) -> Vec<String> {
        let mut names: Vec<String> = self.module_items[module.0 as usize]
            .iter()
            .map(|(name, _, _)| name.clone())
            .collect();
        names.extend(self.imports[module.0 as usize].keys().cloned());
        names.extend(PRELUDE.iter().map(|name| name.to_string()));
        names
    }

    /// Resolve a path's segments to an item. `report` controls diagnostics.
    pub fn resolve_path(
        &mut self,
        current: ModuleId,
        segments: &[(String, Span)],
        report: bool,
    ) -> Option<Resolved> {
        if segments.is_empty() {
            return None;
        }
        let mut module = current;
        let mut index = 0usize;
        if segments[0].0 == "crate" {
            module = self.graph.root;
            index = 1;
            if segments.len() == 1 {
                return Some(Resolved::Module(module));
            }
        }

        // Walk module segments.
        loop {
            if index >= segments.len() {
                return Some(Resolved::Module(module));
            }
            let name = &segments[index].0;
            let span = segments[index].1;
            let is_last = index + 1 == segments.len();
            match self.lookup_item(module, name) {
                Some(ItemDef::Module(child)) => {
                    if is_last {
                        return Some(Resolved::Module(child));
                    }
                    module = child;
                    index += 1;
                }
                Some(def) => {
                    if is_last {
                        if module != current {
                            self.check_visibility(current, module, name, span);
                        }
                        return Some(def.into());
                    }
                    // One more segment: must be a variant of an enum.
                    if let ItemDef::Adt(adt_id) = def
                        && self.adts[adt_id.0 as usize].kind == AdtKind::Enum
                        && index + 2 == segments.len()
                    {
                        let variant_name = &segments[index + 1].0;
                        if let Some(vindex) = self.adts[adt_id.0 as usize]
                            .variants
                            .iter()
                            .position(|variant| variant.name == *variant_name)
                        {
                            if module != current {
                                self.check_visibility(current, module, name, span);
                            }
                            return Some(Resolved::Variant {
                                adt: adt_id,
                                index: vindex,
                            });
                        }
                        if report {
                            self.report_variant(
                                module,
                                adt_id,
                                variant_name,
                                segments[index + 1].1,
                            );
                        }
                        return None;
                    }
                    // Associated function on an ADT (`Counter::new()`):
                    // an inherent item whose first parameter is a normal
                    // parameter (or absent), i.e. not a method.
                    if let ItemDef::Adt(adt_id) = def
                        && index + 2 == segments.len()
                        && let Some(fn_id) = self.assoc_fn(adt_id, &segments[index + 1].0)
                    {
                        return Some(Resolved::Fn(fn_id));
                    }
                    if report {
                        let candidates = self.candidate_names(module);
                        self.report_unknown(
                            module,
                            &segments[index + 1].0,
                            segments[index + 1].1,
                            &candidates,
                        );
                    }
                    return None;
                }
                None => {
                    // Prelude trait fallback at the current module.
                    if module == current
                        && is_last
                        && let Some(trait_id) = self.prelude_traits.get(name).copied()
                    {
                        return Some(Resolved::Trait(trait_id));
                    }
                    // Prelude fallback at the current module.
                    if module == current
                        && let Some(adt_id) = self.prelude.get(name).copied()
                    {
                        if is_last {
                            return Some(Resolved::Adt(adt_id));
                        }
                        if self.adts[adt_id.0 as usize].kind == AdtKind::Enum
                            && index + 2 == segments.len()
                            && let Some(vindex) = self.adts[adt_id.0 as usize]
                                .variants
                                .iter()
                                .position(|variant| variant.name == segments[index + 1].0)
                        {
                            return Some(Resolved::Variant {
                                adt: adt_id,
                                index: vindex,
                            });
                        }
                        if index + 2 == segments.len()
                            && let Some(fn_id) = self.assoc_fn(adt_id, &segments[index + 1].0)
                        {
                            return Some(Resolved::Fn(fn_id));
                        }
                    }
                    if report {
                        let candidates = self.candidate_names(module);
                        self.report_unknown(module, name, span, &candidates);
                    }
                    return None;
                }
            }
        }
    }

    /// An inherent associated function of `adt` named `name`: an item
    /// whose first parameter is not a `self` receiver.
    pub fn assoc_fn(&self, adt: AdtId, name: &str) -> Option<usize> {
        self.inherent_methods.get(&adt).and_then(|ids| {
            ids.iter().copied().find(|id| {
                let def = &self.fns[*id];
                def.name == name
                    && def
                        .sig
                        .params
                        .first()
                        .is_none_or(|p| p.kind == crate::check::ParamKind::Normal)
            })
        })
    }

    pub fn report_variant(&mut self, _module: ModuleId, adt: AdtId, name: &str, span: Span) {
        let names: Vec<String> = self.adts[adt.0 as usize]
            .variants
            .iter()
            .map(|variant| variant.name.clone())
            .collect();
        let adt_name = self.adt_name(adt).to_string();
        let mut diagnostic = zyl_common::Diagnostic::error(
            "E1002",
            format!("no variant `{name}` on `{adt_name}`"),
            span,
        )
        .with_primary_label("not defined here");
        if let Some(suggestion) = syntax::nearest(name, names.iter().map(String::as_str)) {
            diagnostic.help = Some(format!("did you mean `{suggestion}`?"));
        }
        self.diagnostics.push(diagnostic);
    }

    /// Resolve a bare variant name (`Some`, `None`, or a same-module enum's
    /// variant) used as a value.
    pub fn resolve_bare_variant(&self, module: ModuleId, name: &str) -> Option<(AdtId, usize)> {
        for adt_id in self.prelude.values().copied() {
            if let Some(index) = self.adts[adt_id.0 as usize]
                .variants
                .iter()
                .position(|variant| variant.name == name)
            {
                return Some((adt_id, index));
            }
        }
        for (item_name, def, _) in &self.module_items[module.0 as usize] {
            let _ = item_name;
            if let ItemDef::Adt(adt_id) = def
                && let Some(index) = self.adts[adt_id.0 as usize]
                    .variants
                    .iter()
                    .position(|variant| variant.name == name)
            {
                return Some((*adt_id, index));
            }
        }
        None
    }
}

/// Item nodes after the first `{` token in an impl/trait/mod body.
pub fn members_after_lbrace(checker: &Checker, module: ModuleId, item: NodeId) -> Vec<NodeId> {
    let tree = checker.tree_of(module);
    let mut seen = false;
    let mut out = Vec::new();
    for element in tree.children(item) {
        match *element {
            zyl_parser::Element::Token(t) if tree.token(t).kind == TokenKind::LBrace => {
                seen = true;
            }
            zyl_parser::Element::Node(child) if seen => out.push(child),
            _ => {}
        }
    }
    out
}

pub fn error_ty_id(checker: &Checker) -> TyId {
    checker.error_ty()
}
