//! The Zyl parser and its lossless syntax tree.

pub mod builder;
pub mod expr;
pub mod hash;
pub mod incremental;
pub mod item;
pub mod node;
pub mod parser;
pub mod pat;
pub mod prec;
pub mod stmt;
pub mod tree;
pub mod ty;

pub use builder::{Checkpoint, TreeBuilder};
pub use hash::{fast_hash, fn_bodies, fn_body_pair, fn_pairs, skeleton_hash};
pub use incremental::{Spliced, reparse, reparse_owned};
pub use node::{Element, Node, NodeId, NodeKind};
pub use parser::parse;
pub use tree::Tree;
