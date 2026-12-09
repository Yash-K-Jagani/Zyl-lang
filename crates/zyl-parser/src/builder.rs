//! Builds a [`Tree`] while a parser walks the token stream.
//!
//! The parser calls [`TreeBuilder::start_node`] and
//! [`TreeBuilder::finish_node`] around the tokens of each construct, and
//! [`TreeBuilder::token`] for every token, including trivia. The builder keeps
//! the order and computes spans from the leaves.

use zyl_common::{FileId, Span};
use zyl_lexer::Token;

use crate::node::{Element, Node, NodeId, NodeKind};
use crate::tree::Tree;

struct Pending {
    kind: NodeKind,
    start: u32,
    children: Vec<Element>,
}

/// A position in the stream, for [`TreeBuilder::start_node_at`]. Taken before
/// an expression is parsed so the expression can later be wrapped in a
/// `Binary`, `Call` or `StructLiteral` node.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Checkpoint {
    /// Length of the enclosing node's child list at the checkpoint.
    children_len: usize,
    /// Byte offset at the checkpoint: the wrapped node's span starts here.
    start: u32,
}

/// An in-progress tree. Not `Clone`: a parser owns exactly one.
pub struct TreeBuilder {
    file: FileId,
    tokens: Vec<Token>,
    nodes: Vec<Node>,
    stack: Vec<Pending>,
    root: Option<NodeId>,
    end: u32,
}

impl TreeBuilder {
    pub fn new(file: FileId) -> Self {
        Self {
            file,
            tokens: Vec::new(),
            nodes: Vec::new(),
            stack: Vec::new(),
            root: None,
            end: 0,
        }
    }

    pub fn file(&self) -> FileId {
        self.file
    }

    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    /// Open a node at the current end of the stream.
    pub fn start_node(&mut self, kind: NodeKind) {
        self.stack.push(Pending {
            kind,
            start: self.end,
            children: Vec::new(),
        });
    }

    /// Mark the current position, for later wrapping with
    /// [`TreeBuilder::start_node_at`].
    pub fn checkpoint(&self) -> Checkpoint {
        let children_len = self
            .stack
            .last()
            .map_or(0, |pending| pending.children.len());
        Checkpoint {
            children_len,
            start: self.end,
        }
    }

    /// Open `kind` around everything added to the enclosing node since `cp`.
    ///
    /// This is how a Pratt parser wraps an already-parsed left-hand side in a
    /// `Binary` node once it sees the operator: the elements added since the
    /// checkpoint move into the new node, and the operator (and the right-hand
    /// side) are then added inside it.
    pub fn start_node_at(&mut self, kind: NodeKind, cp: Checkpoint) {
        let Some(parent) = self.stack.last_mut() else {
            debug_assert!(false, "start_node_at without an enclosing node");
            return;
        };
        debug_assert!(
            cp.children_len <= parent.children.len(),
            "checkpoint belongs to a different node or stream position"
        );
        let children = parent.children.split_off(cp.children_len);
        self.stack.push(Pending {
            kind,
            start: cp.start,
            children,
        });
    }

    /// Add a token leaf. Tokens must arrive in source order.
    pub fn token(&mut self, token: Token) -> u32 {
        debug_assert_eq!(
            token.span.file, self.file,
            "token from another file in the tree"
        );
        debug_assert!(
            token.span.start >= self.end,
            "tokens must arrive in source order: {:?} after offset {}",
            token,
            self.end
        );
        let id = self.tokens.len() as u32;
        self.tokens.push(token);
        self.end = self.end.max(token.span.end);
        if let Some(top) = self.stack.last_mut() {
            top.children.push(Element::Token(id));
        } else {
            debug_assert!(
                token.kind == zyl_lexer::TokenKind::Eof,
                "a token outside the root is only allowed for EOF"
            );
        }
        id
    }

    /// Close the innermost node and return its id.
    pub fn finish_node(&mut self) -> NodeId {
        let pending = self
            .stack
            .pop()
            .expect("finish_node called without start_node");
        let id = NodeId(self.nodes.len() as u32);
        let span = Span::new(self.file, pending.start, self.end);
        self.nodes
            .push(Node::new(pending.kind, span, pending.children));
        if let Some(parent) = self.stack.last_mut() {
            parent.children.push(Element::Node(id));
        } else {
            debug_assert!(self.root.is_none(), "a tree has exactly one root");
            self.root = Some(id);
        }
        id
    }

    /// Close every open node and produce the tree.
    pub fn finish(mut self) -> Tree {
        while !self.stack.is_empty() {
            self.finish_node();
        }
        let root = match self.root {
            Some(root) => root,
            None => {
                let span = Span::new(self.file, self.end, self.end);
                let id = NodeId(self.nodes.len() as u32);
                self.nodes
                    .push(Node::new(NodeKind::SourceFile, span, Vec::new()));
                self.root = Some(id);
                id
            }
        };
        let tree = Tree::new(self.file, self.tokens, self.nodes, root);
        debug_assert!(
            tree.check_invariants().is_ok(),
            "builder produced an inconsistent tree: {:?}",
            tree.check_invariants()
        );
        tree
    }
}
