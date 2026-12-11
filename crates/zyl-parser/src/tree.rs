//! The lossless green tree.
//!
//! Every token, including whitespace and comments, is a leaf exactly once.
//! Concatenating the leaves under the root reproduces the source, which is the
//! property the formatter relies on.

use zyl_common::{FileId, Span};
use zyl_lexer::Token;

use crate::node::{Element, Node, NodeId, NodeKind};

/// A parsed file. The tree owns both its nodes and its token leaves.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Tree {
    file: FileId,
    tokens: Vec<Token>,
    nodes: Vec<Node>,
    /// Node id → parent node id (`u32::MAX` for the root), built once
    /// at construction so sibling walks stay O(siblings).
    parents: Vec<u32>,
    /// Node id → previous node sibling (`u32::MAX` when first), built
    /// once so attribute scans do not re-walk every sibling.
    previous: Vec<u32>,
    root: NodeId,
}

impl Tree {
    pub(crate) fn new(file: FileId, tokens: Vec<Token>, nodes: Vec<Node>, root: NodeId) -> Self {
        let mut parents = vec![u32::MAX; nodes.len()];
        let mut previous = vec![u32::MAX; nodes.len()];
        for (index, node) in nodes.iter().enumerate() {
            let mut last = u32::MAX;
            for child in node.node_children() {
                parents[child.0 as usize] = index as u32;
                previous[child.0 as usize] = last;
                last = child.0;
            }
        }
        Self {
            file,
            tokens,
            nodes,
            parents,
            previous,
            root,
        }
    }

    /// A tree with one `SourceFile` node holding every token. Used by the
    /// formatter and by tests that only need losslessness.
    pub fn flat(tokens: Vec<Token>) -> Self {
        let file = tokens.first().map_or(FileId::default(), |t| t.span.file);
        let end = tokens.last().map_or(0, |t| t.span.end);
        let children = (0..tokens.len() as u32).map(Element::Token).collect();
        let root = Node::new(NodeKind::SourceFile, Span::new(file, 0, end), children);
        Self {
            file,
            tokens,
            nodes: vec![root],
            parents: vec![u32::MAX],
            previous: vec![u32::MAX],
            root: NodeId(0),
        }
    }

    /// The parent node of `id`, if any.
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        match self.parents.get(id.0 as usize) {
            Some(&parent) if parent != u32::MAX => Some(NodeId(parent)),
            _ => None,
        }
    }

    /// The node immediately preceding `id` under the same parent.
    pub fn previous_sibling(&self, id: NodeId) -> Option<NodeId> {
        match self.previous.get(id.0 as usize) {
            Some(&previous) if previous != u32::MAX => Some(NodeId(previous)),
            _ => None,
        }
    }

    pub fn file(&self) -> FileId {
        self.file
    }

    /// Take the tree apart (file, tokens, nodes, parents, previous, root)
    /// without copying.
    pub(crate) fn into_parts(self) -> (FileId, Vec<Token>, Vec<Node>, Vec<u32>, Vec<u32>, NodeId) {
        (
            self.file,
            self.tokens,
            self.nodes,
            self.parents,
            self.previous,
            self.root,
        )
    }

    /// Rebuild a tree from parts, reusing already-computed relation
    /// arrays; `root` must be a valid node id and the arrays must be
    /// indexed by node id.
    pub(crate) fn from_parts(
        file: FileId,
        tokens: Vec<Token>,
        nodes: Vec<Node>,
        parents: Vec<u32>,
        previous: Vec<u32>,
        root: NodeId,
    ) -> Self {
        Self {
            file,
            tokens,
            nodes,
            parents,
            previous,
            root,
        }
    }

    pub fn root(&self) -> NodeId {
        self.root
    }

    pub fn root_kind(&self) -> NodeKind {
        self.nodes[self.root.0 as usize].kind
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }

    pub fn kind(&self, id: NodeId) -> NodeKind {
        self.node(id).kind
    }

    pub fn span(&self, id: NodeId) -> Span {
        self.node(id).span
    }

    /// Span of a child element (node or token leaf).
    pub fn span_of_element(&self, element: Element) -> Span {
        match element {
            Element::Node(id) => self.span(id),
            Element::Token(id) => self.token(id).span,
        }
    }

    pub fn children(&self, id: NodeId) -> &[Element] {
        &self.node(id).children
    }

    pub fn child_nodes(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.node(id).node_children()
    }

    pub fn token(&self, id: u32) -> Token {
        self.tokens[id as usize]
    }

    pub fn tokens(&self) -> &[Token] {
        &self.tokens
    }

    pub fn token_count(&self) -> usize {
        self.tokens.len()
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// The exact source text of a token.
    pub fn token_text<'a>(&self, id: u32, source: &'a str) -> &'a str {
        self.token(id).text(source)
    }

    /// Reconstruct the text underneath a node, in order.
    pub fn node_text(&self, id: NodeId, source: &str) -> String {
        let mut text = String::new();
        self.write_node_text(id, source, &mut text);
        text
    }

    /// Reconstruct the whole file. Equal to the input for any tree the parser
    /// produced, including malformed input.
    pub fn text(&self, source: &str) -> String {
        self.node_text(self.root, source)
    }

    fn write_node_text(&self, id: NodeId, source: &str, out: &mut String) {
        for child in &self.nodes[id.0 as usize].children {
            match *child {
                Element::Node(node) => self.write_node_text(node, source, out),
                Element::Token(token) => out.push_str(self.token_text(token, source)),
            }
        }
    }

    /// The first token underneath a node, in order.
    pub fn first_token(&self, id: NodeId) -> Option<Token> {
        for child in &self.nodes[id.0 as usize].children {
            match *child {
                Element::Token(token) => return Some(self.token(token)),
                Element::Node(node) => {
                    if let Some(token) = self.first_token(node) {
                        return Some(token);
                    }
                }
            }
        }
        None
    }

    /// Direct children that are not trivia, keeping nodes and tokens in order.
    pub fn significant_children(&self, id: NodeId) -> impl Iterator<Item = Element> + '_ {
        self.node(id)
            .children
            .iter()
            .copied()
            .filter(|child| match *child {
                Element::Node(_) => true,
                Element::Token(token) => !self.token(token).kind.is_trivia(),
            })
    }

    /// Check the structural invariants: every token appears once, in order,
    /// and every node's span covers its children. Returns the first violation.
    pub fn check_invariants(&self) -> Result<(), String> {
        let mut seen = Vec::new();
        self.collect_leaves(self.root, &mut seen)?;
        if seen.len() != self.tokens.len() {
            return Err(format!(
                "tree has {} token leaves but {} tokens",
                seen.len(),
                self.tokens.len()
            ));
        }
        for (expected, actual) in seen.iter().enumerate() {
            if *actual != expected as u32 {
                return Err(format!(
                    "token {expected} appears out of order (found {actual})"
                ));
            }
        }
        self.check_spans(self.root)
    }

    fn collect_leaves(&self, id: NodeId, seen: &mut Vec<u32>) -> Result<(), String> {
        for child in &self.nodes[id.0 as usize].children {
            match *child {
                Element::Token(token) => {
                    if self.tokens.get(token as usize).is_none() {
                        return Err(format!("token id {token} is out of bounds"));
                    }
                    seen.push(token);
                }
                Element::Node(node) => self.collect_leaves(node, seen)?,
            }
        }
        Ok(())
    }

    fn check_spans(&self, id: NodeId) -> Result<(), String> {
        let node = &self.nodes[id.0 as usize];
        for child in &node.children {
            match *child {
                Element::Node(child_id) => {
                    let child_node = &self.nodes[child_id.0 as usize];
                    if child_node.span.start < node.span.start
                        || child_node.span.end > node.span.end
                    {
                        return Err(format!(
                            "node {:?} span {:?} escapes parent {:?} span {:?}",
                            child_node.kind, child_node.span, node.kind, node.span
                        ));
                    }
                    self.check_spans(child_id)?;
                }
                Element::Token(token) => {
                    let token_span = self.tokens[token as usize].span;
                    if token_span.start < node.span.start || token_span.end > node.span.end {
                        return Err(format!(
                            "token {:?} span {:?} escapes node {:?} span {:?}",
                            self.tokens[token as usize].kind, token_span, node.kind, node.span
                        ));
                    }
                }
            }
        }
        Ok(())
    }
}
