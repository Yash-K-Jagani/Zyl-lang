//! The module graph: files on disk become modules with `crate::` paths.
//!
//! The crate root is `src/main.zyl` (binary) or `src/lib.zyl` (library); a
//! bare file given to `load` is its own single-module crate. `mod a;` in a
//! module whose context directory is `D` resolves to `D/a.zyl` or
//! `D/a/mod.zyl`. In a crate layout (root named `main`/`lib` under `src/`,
//! or beside a `zyl.toml`), every `.zyl` file under the root's directory must
//! be reachable through `mod` declarations — an undeclared file is `E7001`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use zyl_common::{Diagnostic, FileId, SourceMap, Span};
use zyl_lexer::{Keyword, TokenKind};
use zyl_parser::{NodeId, NodeKind, Tree};

use crate::syntax;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub struct ModuleId(pub u32);

/// One parsed source file.
#[derive(Debug)]
pub struct ModuleFile {
    pub path: PathBuf,
    pub display: String,
    pub file_id: FileId,
    pub source: String,
    pub tree: Tree,
}

#[derive(Clone, Debug)]
pub enum ModuleKind {
    /// Backed by a whole file; `dir` is the context directory for its
    /// `mod` children.
    File { file: usize, dir: PathBuf },
    /// An inline `mod name { ... }` inside another module's file.
    Inline { file: usize, node: NodeId },
}

#[derive(Clone, Debug)]
pub struct Module {
    pub id: ModuleId,
    /// Segments below the crate root; `[]` is the root.
    pub path: Vec<String>,
    pub kind: ModuleKind,
    /// Span of the module's name (`mod a;`), if any.
    pub name_span: Option<Span>,
}

impl Module {
    pub fn is_root(&self) -> bool {
        self.path.is_empty()
    }

    pub fn display_path(&self) -> String {
        if self.path.is_empty() {
            "crate".to_string()
        } else {
            format!("crate::{}", self.path.join("::"))
        }
    }
}

pub struct ModuleGraph {
    pub root: ModuleId,
    pub modules: Vec<Module>,
    pub files: Vec<ModuleFile>,
    pub source_map: SourceMap,
    /// Diagnostics produced while loading (lex/parse plus E7xxx), in order.
    pub load_diagnostics: Vec<Diagnostic>,
    /// `[`root file is a single in-memory text`]`: no filesystem is
    /// consulted for its `mod` children.
    pub single_file: bool,
}

impl ModuleGraph {
    pub fn module(&self, id: ModuleId) -> &Module {
        &self.modules[id.0 as usize]
    }

    pub fn file_of(&self, module: ModuleId) -> &ModuleFile {
        let file = match &self.module(module).kind {
            ModuleKind::File { file, .. } => *file,
            ModuleKind::Inline { file, .. } => *file,
        };
        &self.files[file]
    }

    pub fn tree_of(&self, module: ModuleId) -> &Tree {
        &self.file_of(module).tree
    }

    pub fn source_of(&self, module: ModuleId) -> &str {
        &self.file_of(module).source
    }

    /// Item nodes belonging directly to `module`.
    pub fn items_of(&self, module: ModuleId) -> Vec<NodeId> {
        let tree = self.tree_of(module);
        match &self.module(module).kind {
            ModuleKind::File { .. } => syntax::items_in(tree, tree.root()),
            ModuleKind::Inline { node, .. } => syntax::items_in(tree, *node),
        }
    }

    pub fn find_by_path(&self, path: &[String]) -> Option<ModuleId> {
        self.modules
            .iter()
            .find(|module| module.path == path)
            .map(|module| module.id)
    }

    /// Move the root file's source and tree out of the graph, for a
    /// resident editor's incremental re-parse. Only in-memory graphs
    /// have this shape; std modules appended by an editor are dropped
    /// with the rest of the graph.
    pub fn into_root_source_tree(mut self) -> Option<(String, zyl_parser::Tree)> {
        if !self.single_file || self.files.is_empty() {
            return None;
        }
        let file = self.files.remove(0);
        Some((file.source, file.tree))
    }

    /// One in-memory file as a whole crate. Used by the driver for
    /// text-based checking and by tests.
    pub fn from_single(name: &str, text: &str) -> (Self, Vec<Diagnostic>) {
        let mut source_map = SourceMap::new();
        let file_id = source_map.add(name.to_string(), text.to_string());
        let (tree, diagnostics) = zyl_parser::parse(text, file_id);
        (
            Self::from_single_tree(name, text, tree, diagnostics),
            Vec::new(),
        )
    }

    /// Like [`from_single`] but with an already-built tree, so resident
    /// editors can hand in an incrementally spliced parse.
    pub fn from_single_tree(
        name: &str,
        text: &str,
        tree: zyl_parser::Tree,
        diagnostics: Vec<Diagnostic>,
    ) -> Self {
        let mut source_map = SourceMap::new();
        let file_id = source_map.add(name.to_string(), text.to_string());
        let file = ModuleFile {
            path: PathBuf::from(name),
            display: name.to_string(),
            file_id,
            source: text.to_string(),
            tree,
        };
        let mut graph = Self {
            root: ModuleId(0),
            modules: vec![Module {
                id: ModuleId(0),
                path: Vec::new(),
                kind: ModuleKind::File {
                    file: 0,
                    dir: PathBuf::new(),
                },
                name_span: None,
            }],
            files: vec![file],
            source_map,
            load_diagnostics: diagnostics,
            single_file: true,
        };
        discover_inline_modules(&mut graph, ModuleId(0));
        graph
    }
}

/// Create graph modules for inline `mod name { ... }` items, recursively.
/// Used for in-memory graphs; the filesystem loader does its own walk
/// because it also resolves file-backed modules.
fn discover_inline_modules(graph: &mut ModuleGraph, parent: ModuleId) {
    let (items, file_index, parent_path) = {
        let module = &graph.modules[parent.0 as usize];
        let file = match &module.kind {
            ModuleKind::File { file, .. } | ModuleKind::Inline { file, .. } => *file,
        };
        let tree = &graph.files[file].tree;
        let container = match &module.kind {
            ModuleKind::Inline { node, .. } => *node,
            ModuleKind::File { .. } => tree.root(),
        };
        (syntax::items_in(tree, container), file, module.path.clone())
    };
    let inline_decls: Vec<(String, Span, NodeId)> = {
        let tree = &graph.files[file_index].tree;
        let source = &graph.files[file_index].source;
        let mut decls = Vec::new();
        for item in items {
            if tree.kind(item) != NodeKind::Mod {
                continue;
            }
            if !syntax::has_direct_token(tree, item, TokenKind::LBrace) {
                continue;
            }
            if let Some((name, span)) = syntax::item_name(tree, source, item) {
                decls.push((name, span, item));
            }
        }
        decls
    };
    for (name, span, item) in inline_decls {
        let mut path = parent_path.clone();
        path.push(name);
        let id = ModuleId(graph.modules.len() as u32);
        graph.modules.push(Module {
            id,
            path,
            kind: ModuleKind::Inline {
                file: file_index,
                node: item,
            },
            name_span: Some(span),
        });
        discover_inline_modules(graph, id);
    }
}

/// `load` plus synthetic standard-library modules (embedded Zyl
/// sources under paths like `["std", "io"]`). Intermediate path
/// segments get empty files. Diagnostics from std sources surface in
/// `load_diagnostics` like any other module's.
pub fn load_with_std(
    root: &Path,
    std_sources: &[(Vec<String>, &str)],
) -> (ModuleGraph, Vec<Diagnostic>) {
    let (mut graph, diagnostics) = load(root);
    graph.add_std_modules(std_sources);
    (graph, diagnostics)
}

impl ModuleGraph {
    pub fn add_std_modules(&mut self, sources: &[(Vec<String>, &str)]) {
        for (segments, source) in sources {
            for depth in 1..segments.len() {
                self.ensure_std_module(&segments[..depth], None);
            }
            self.ensure_std_module(segments, Some(source));
        }
    }

    fn ensure_std_module(&mut self, segments: &[String], source: Option<&str>) {
        if self.find_by_path(segments).is_some() {
            return;
        }
        let display = format!("std/{}.zyl", segments.join("/"));
        let text = source.unwrap_or("").to_string();
        let file_id = self.source_map.add(display.clone(), &text);
        let (tree, parse_diagnostics) = zyl_parser::parse(&text, file_id);
        self.load_diagnostics.extend(parse_diagnostics);
        let file_index = self.files.len();
        self.files.push(ModuleFile {
            path: PathBuf::from(&display),
            display,
            file_id,
            source: text,
            tree,
        });
        let id = ModuleId(self.modules.len() as u32);
        self.modules.push(Module {
            id,
            path: segments.to_vec(),
            kind: ModuleKind::File {
                file: file_index,
                dir: PathBuf::new(),
            },
            name_span: None,
        });
    }
}

/// Resolve a dependency's source directory: vendored copy first,
/// then path dependencies (relative to the manifest that declares
/// them), then the local registry (`$ZYL_REGISTRY` or
/// `<project>/.zyl/registry`).
fn resolve_dep_dir(
    project_dir: &Path,
    manifest_dir: &Path,
    name: &str,
    dependency: &zyl_manifest::Dependency,
) -> Option<PathBuf> {
    let vendored = project_dir.join("vendor").join(name);
    if vendored.is_dir() {
        return Some(vendored);
    }
    match dependency {
        zyl_manifest::Dependency::Path(relative) => {
            let dir = manifest_dir.join(relative);
            dir.is_dir().then_some(dir)
        }
        zyl_manifest::Dependency::Registry(version) => {
            let bases: Vec<PathBuf> = match std::env::var_os("ZYL_REGISTRY") {
                Some(value) if !value.is_empty() => vec![PathBuf::from(value)],
                _ => vec![project_dir.join(".zyl").join("registry")],
            };
            bases
                .iter()
                .map(|base| base.join(name).join(version))
                .find(|dir| dir.is_dir())
        }
    }
}

/// Load the crate whose root is `root` (a directory, or a `.zyl` file).
/// Returns the graph and the load diagnostics; semantic checking is a
/// separate pass (`crate::check`).
pub fn load(root: &Path) -> (ModuleGraph, Vec<Diagnostic>) {
    let root_file = match resolve_root_file(root) {
        Ok(path) => path,
        Err(boxed) => {
            let mut diagnostic = *boxed;
            let mut source_map = SourceMap::new();
            let file_id = source_map.add(root.display().to_string(), "");
            diagnostic.primary.span = Span::empty(file_id, 0);
            let mut graph = ModuleGraph {
                root: ModuleId(0),
                modules: Vec::new(),
                files: Vec::new(),
                source_map,
                load_diagnostics: vec![diagnostic],
                single_file: false,
            };
            graph.modules.push(Module {
                id: ModuleId(0),
                path: Vec::new(),
                kind: ModuleKind::File {
                    file: 0,
                    dir: PathBuf::new(),
                },
                name_span: None,
            });
            graph.files.push(ModuleFile {
                path: root.to_path_buf(),
                display: root.display().to_string(),
                file_id,
                source: String::new(),
                tree: Tree::flat(Vec::new()),
            });
            let diagnostics = std::mem::take(&mut graph.load_diagnostics);
            return (graph, diagnostics);
        }
    };

    let mut loader = Loader {
        source_map: SourceMap::new(),
        files: Vec::new(),
        modules: Vec::new(),
        diagnostics: Vec::new(),
        by_canonical: HashMap::new(),
    };
    let root_id = loader.load_file_module(&root_file, Vec::new(), None);
    loader.load_dependencies(&root_file);
    if is_crate_layout(&root_file) {
        loader.scan_unreachable(&root_file);
    }
    let diagnostics = std::mem::take(&mut loader.diagnostics);
    let graph = ModuleGraph {
        load_diagnostics: diagnostics.clone(),
        root: root_id,
        modules: loader.modules,
        files: loader.files,
        source_map: loader.source_map,
        single_file: false,
    };
    (graph, diagnostics)
}

fn resolve_root_file(root: &Path) -> Result<PathBuf, Box<Diagnostic>> {
    if root.is_dir() {
        for candidate in [
            root.join("src/main.zyl"),
            root.join("src/lib.zyl"),
            root.join("main.zyl"),
            root.join("lib.zyl"),
            root.join("src/mod.zyl"),
        ] {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        return Err(Box::new(Diagnostic::error(
            "E7004",
            format!(
                "cannot find a crate root (`src/main.zyl` or `src/lib.zyl`) under `{}`",
                root.display()
            ),
            Span::default(),
        )));
    }
    Ok(root.to_path_buf())
}

fn is_crate_layout(root_file: &Path) -> bool {
    let stem = root_file
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("");
    if stem != "main" && stem != "lib" {
        return false;
    }
    let parent = root_file.parent().unwrap_or(Path::new(""));
    if parent.file_name().is_some_and(|name| name == "src") {
        return true;
    }
    parent.join("zyl.toml").is_file()
        || parent
            .parent()
            .is_some_and(|p| p.join("zyl.toml").is_file())
}

struct Loader {
    source_map: SourceMap,
    files: Vec<ModuleFile>,
    modules: Vec<Module>,
    diagnostics: Vec<Diagnostic>,
    by_canonical: HashMap<PathBuf, usize>,
}

impl Loader {
    /// Load manifest dependencies (path, vendored, or local-registry
    /// packages) as top-level modules named by dependency name, so
    /// `crate::<dep>::item` resolves like any submodule. Transitive
    /// dependencies flatten to the top level (cycle-guarded).
    fn load_dependencies(&mut self, root_file: &Path) {
        // Project dir: first ancestor (within 3 levels) holding zyl.toml.
        let mut project_dir: Option<PathBuf> = None;
        let mut current = root_file.parent().map(Path::to_path_buf);
        for _ in 0..3 {
            let Some(dir) = current else { break };
            if dir.join("zyl.toml").is_file() {
                project_dir = Some(dir);
                break;
            }
            current = dir.parent().map(Path::to_path_buf);
        }
        let Some(project_dir) = project_dir else {
            return;
        };
        let mut loaded: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
        self.load_dep_manifest(&project_dir, &project_dir, &mut loaded);
    }

    fn load_dep_manifest(
        &mut self,
        project_dir: &Path,
        manifest_dir: &Path,
        loaded: &mut std::collections::HashSet<PathBuf>,
    ) {
        let Ok(text) = std::fs::read_to_string(manifest_dir.join("zyl.toml")) else {
            return;
        };
        let Ok(manifest) = zyl_manifest::Manifest::parse(&text) else {
            return;
        };
        for (name, dependency) in &manifest.dependencies {
            let source_dir = resolve_dep_dir(project_dir, manifest_dir, name, dependency);
            let Some(source_dir) = source_dir else {
                let file_id = self.source_map.add(manifest_dir.display().to_string(), "");
                self.diagnostics.push(
                    Diagnostic::error(
                        "E7004",
                        format!("dependency `{name}` has no sources (run `zyl add` or `zyl vendor`)"),
                        Span::empty(file_id, 0),
                    )
                    .with_help("path dependencies need their directory; registry dependencies need the local registry or a vendored copy"),
                );
                continue;
            };
            let canonical =
                std::fs::canonicalize(&source_dir).unwrap_or_else(|_| source_dir.clone());
            if !loaded.insert(canonical) {
                continue;
            }
            let root_candidate = ["src/lib.zyl", "src/main.zyl", "lib.zyl", "main.zyl"]
                .iter()
                .map(|rel| source_dir.join(rel))
                .find(|candidate| candidate.is_file());
            match root_candidate {
                Some(candidate) => {
                    self.load_file_module(&candidate, vec![name.clone()], None);
                }
                None => {
                    let file_id = self.source_map.add(source_dir.display().to_string(), "");
                    self.diagnostics.push(Diagnostic::error(
                        "E7004",
                        format!("dependency `{name}` has no src/lib.zyl or src/main.zyl"),
                        Span::empty(file_id, 0),
                    ));
                    continue;
                }
            }
            // Transitive dependencies of this package.
            self.load_dep_manifest(project_dir, &source_dir, loaded);
        }
    }

    fn load_file_module(
        &mut self,
        path: &Path,
        module_path: Vec<String>,
        name_span: Option<Span>,
    ) -> ModuleId {
        let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if let Some(&existing_file) = self.by_canonical.get(&canonical) {
            // Same file reached twice: reuse the file, but a second module
            // entry would alias paths; return a module for the same file.
            let id = ModuleId(self.modules.len() as u32);
            self.modules.push(Module {
                id,
                path: module_path,
                kind: ModuleKind::File {
                    file: existing_file,
                    dir: path.parent().unwrap_or(Path::new("")).to_path_buf(),
                },
                name_span,
            });
            return id;
        }
        let display = path.display().to_string();
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) => {
                let file_id = self.source_map.add(display.clone(), "");
                let span = Span::empty(file_id, 0);
                self.diagnostics.push(Diagnostic::error(
                    "E7004",
                    format!("cannot read module file `{display}`: {error}"),
                    span,
                ));
                String::new()
            }
        };
        let file_id = self.source_map.add(display.clone(), &text);
        let (tree, parse_diagnostics) = zyl_parser::parse(&text, file_id);
        self.diagnostics.extend(parse_diagnostics);
        let file_index = self.files.len();
        self.by_canonical.insert(canonical, file_index);
        self.files.push(ModuleFile {
            path: path.to_path_buf(),
            display,
            file_id,
            source: text,
            tree,
        });
        let id = ModuleId(self.modules.len() as u32);
        let dir = path.parent().unwrap_or(Path::new("")).to_path_buf();
        self.modules.push(Module {
            id,
            path: module_path,
            kind: ModuleKind::File {
                file: file_index,
                dir,
            },
            name_span,
        });
        self.discover_children(id);
        id
    }

    /// Register inline submodules and queue file submodules of `module`.
    fn discover_children(&mut self, module_id: ModuleId) {
        // Collect first, mutate second (borrows).
        let (items, tree_root_is_file) = {
            let module = &self.modules[module_id.0 as usize];
            let (file_index, inline_node) = match &module.kind {
                ModuleKind::File { file, .. } => (*file, None),
                ModuleKind::Inline { file, node } => (*file, Some(*node)),
            };
            let tree = &self.files[file_index].tree;
            let container = inline_node.unwrap_or_else(|| tree.root());
            (syntax::items_in(tree, container), inline_node.is_none())
        };
        let _ = tree_root_is_file;

        for item in items {
            if self.module_kind_of_item(module_id, item) != NodeKind::Mod {
                continue;
            }
            let (name, name_span, inline_node) = {
                let module = &self.modules[module_id.0 as usize];
                let file_index = match &module.kind {
                    ModuleKind::File { file, .. } | ModuleKind::Inline { file, .. } => *file,
                };
                let file = &self.files[file_index];
                let (name, span) = syntax::item_name(&file.tree, &file.source, item)
                    .unwrap_or_else(|| (String::new(), file.tree.span(item)));
                let inline = syntax::first_child_of_kind(&file.tree, item, NodeKind::Block).or({
                    // Inline mod bodies hold items directly (no Block node).
                    None
                });
                (name, span, inline)
            };
            if name.is_empty() {
                continue;
            }
            let mut child_path = self.modules[module_id.0 as usize].path.clone();
            child_path.push(name.clone());

            if inline_node.is_some() || self.mod_is_inline(module_id, item) {
                let file_index = match &self.modules[module_id.0 as usize].kind {
                    ModuleKind::File { file, .. } | ModuleKind::Inline { file, .. } => *file,
                };
                let id = ModuleId(self.modules.len() as u32);
                self.modules.push(Module {
                    id,
                    path: child_path,
                    kind: ModuleKind::Inline {
                        file: file_index,
                        node: item,
                    },
                    name_span: Some(name_span),
                });
                self.discover_children(id);
                continue;
            }

            // File module: `mod name;`
            let context_dir = self.context_dir(module_id);
            let plain = context_dir.join(format!("{name}.zyl"));
            let nested = context_dir.join(&name).join("mod.zyl");
            let plain_exists = plain.is_file();
            let nested_exists = nested.is_file();
            if plain_exists && nested_exists {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E7002",
                        format!(
                            "module `{name}` is ambiguous: both `{}` and `{}` exist",
                            plain.display(),
                            nested.display()
                        ),
                        name_span,
                    )
                    .with_primary_label("declared here")
                    .with_help("keep one of the two files and delete the other"),
                );
            }
            if !plain_exists && !nested_exists {
                self.diagnostics.push(
                    Diagnostic::error(
                        "E7004",
                        format!("cannot find a file for module `{name}`"),
                        name_span,
                    )
                    .with_help(format!(
                        "create `{}` or `{}`",
                        plain.display(),
                        nested.display()
                    )),
                );
                continue;
            }
            let target = if plain_exists { plain } else { nested };
            self.load_file_module(&target, child_path, Some(name_span));
        }
    }

    fn module_kind_of_item(&self, module_id: ModuleId, item: NodeId) -> NodeKind {
        let module = &self.modules[module_id.0 as usize];
        let file = match &module.kind {
            ModuleKind::File { file, .. } | ModuleKind::Inline { file, .. } => file,
        };
        self.files[*file].tree.kind(item)
    }

    fn mod_is_inline(&self, module_id: ModuleId, item: NodeId) -> bool {
        let module = &self.modules[module_id.0 as usize];
        let file = match &module.kind {
            ModuleKind::File { file, .. } | ModuleKind::Inline { file, .. } => file,
        };
        let tree = &self.files[*file].tree;
        syntax::has_direct_token(tree, item, TokenKind::LBrace)
    }

    fn context_dir(&self, module_id: ModuleId) -> PathBuf {
        let module = &self.modules[module_id.0 as usize];
        match &module.kind {
            ModuleKind::File { dir, .. } => {
                if module.path.is_empty() {
                    dir.clone()
                } else {
                    // dir is this file's own directory; children live in a
                    // subdirectory named after this module: D/a/b.zyl's
                    // children are in D/a/b/.
                    dir.join(module.path.last().expect("path"))
                }
            }
            ModuleKind::Inline { file, .. } => {
                let file_dir = self.files[*file]
                    .path
                    .parent()
                    .unwrap_or(Path::new(""))
                    .to_path_buf();
                // Inline modules nest paths from the crate root directory.
                // The root file's directory is the base; recover it from the
                // root module when possible.
                let base = self
                    .modules
                    .first()
                    .and_then(|root| match &root.kind {
                        ModuleKind::File { dir, .. } => Some(dir.clone()),
                        ModuleKind::Inline { .. } => None,
                    })
                    .unwrap_or(file_dir);
                let mut dir = base;
                for segment in &module.path {
                    dir.push(segment);
                }
                dir
            }
        }
    }

    fn scan_unreachable(&mut self, root_file: &Path) {
        let Some(dir) = root_file.parent() else {
            return;
        };
        let root_file_id = self.files[0].file_id;
        let mut stack = vec![dir.to_path_buf()];
        let mut found: Vec<PathBuf> = Vec::new();
        while let Some(current) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&current) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|ext| ext == "zyl") {
                    found.push(path);
                }
            }
        }
        found.sort();
        for path in found {
            let canonical = std::fs::canonicalize(&path).unwrap_or(path.clone());
            if self.by_canonical.contains_key(&canonical) {
                continue;
            }
            // A sibling file with a top-level `fn main` is another binary
            // root in the same source directory (the bootstrap keeps its
            // dump drivers beside its compiler modules), not an orphaned
            // module of this root.
            if let Ok(text) = std::fs::read_to_string(&path) {
                let (tree, _) = zyl_parser::parse(&text, FileId(0));
                let mut is_binary_root = false;
                for item in syntax::items_in(&tree, tree.root()) {
                    if tree.kind(item) == NodeKind::Fn {
                        if let Some((name, _)) = syntax::item_name(&tree, &text, item) {
                            if name == "main" {
                                is_binary_root = true;
                            }
                        }
                    }
                }
                if is_binary_root {
                    continue;
                }
            }
            let file_name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            self.diagnostics.push(
                Diagnostic::error(
                    "E7001",
                    format!("`{file_name}` is not declared by any `mod`"),
                    Span::empty(root_file_id, 0),
                )
                .with_help("declare it with `mod` or delete the file"),
            );
        }
    }
}

/// The `mod` keyword span helper for tests and callers.
pub fn mod_keyword() -> Keyword {
    Keyword::Mod
}
