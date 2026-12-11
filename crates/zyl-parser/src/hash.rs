//! Cheap content fingerprints used by the incremental check cache.
//!
//! These are not cryptographic: they only distinguish "this text is
//! unchanged" from "this text changed" so a warm check can skip bodies
//! that a previous clean run already verified. A collision can at worst
//! reuse a stale clean result, so the hash mixes every byte in 8-byte
//! chunks and folds the tail.

use zyl_common::Span;

use crate::node::NodeKind;
use crate::tree::Tree;

/// A fast, order-sensitive 64-bit hash. Stable across processes (the
/// incremental cache is on disk), unlike `DefaultHasher`.
pub fn fast_hash(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let (chunks, remainder) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let value = u64::from_le_bytes(*chunk);
        hash = (hash ^ value)
            .wrapping_mul(0x0000_0100_0000_01b3)
            .rotate_left(17);
    }
    for byte in remainder {
        hash = (hash ^ u64::from(*byte))
            .wrapping_mul(0x0000_0100_0000_01b3)
            .rotate_left(5);
    }
    hash
}

/// The block that is a function-like item's body, if it has one.
pub fn body_span(tree: &Tree, node: crate::NodeId) -> Option<Span> {
    tree.child_nodes(node)
        .find(|child| tree.kind(*child) == NodeKind::Block)
        .map(|child| tree.span(child))
}

/// `(signature hash, body hash)` for one function-like item. The
/// signature half covers the item prefix (name, generics, parameters,
/// return type); the body half covers the block text only.
pub fn fn_body_pair(tree: &Tree, source: &str, node: crate::NodeId) -> Option<(u64, u64)> {
    let body = body_span(tree, node)?;
    let item = tree.span(node);
    let start = item.start.min(body.start) as usize;
    let body_start = body.start as usize;
    let body_end = body.end.min(item.end).max(body.start) as usize;
    let sig = source.get(start..body_start)?;
    let body_text = source.get(body_start..body_end)?;
    Some((fast_hash(sig.as_bytes()), fast_hash(body_text.as_bytes())))
}

/// Every function body in the tree, in source order. Closures are
/// nested inside an outer body, so the outer hash already covers them.
pub fn fn_bodies(tree: &Tree) -> Vec<Span> {
    fn walk(tree: &Tree, node: crate::NodeId, out: &mut Vec<Span>) {
        if tree.kind(node) == NodeKind::Fn
            && let Some(body) = body_span(tree, node)
        {
            out.push(body);
        }
        for child in tree.child_nodes(node) {
            walk(tree, child, out);
        }
    }
    let mut out = Vec::new();
    walk(tree, tree.root(), &mut out);
    out
}

/// Every function's `(signature hash, body hash)`, in source order.
pub fn fn_pairs(tree: &Tree, source: &str) -> Vec<(u64, u64)> {
    fn walk(tree: &Tree, source: &str, node: crate::NodeId, out: &mut Vec<(u64, u64)>) {
        if tree.kind(node) == NodeKind::Fn
            && let Some(pair) = fn_body_pair(tree, source, node)
        {
            out.push(pair);
        }
        for child in tree.child_nodes(node) {
            walk(tree, source, child, out);
        }
    }
    let mut out = Vec::new();
    walk(tree, source, tree.root(), &mut out);
    out
}

/// Hash of the source with every function body elided. Any change to
/// declarations, types, impls, attributes or contracts changes this
/// hash, which invalidates body-level reuse.
pub fn skeleton_hash(tree: &Tree, source: &str) -> u64 {
    let mut bodies = fn_bodies(tree);
    bodies.sort_by_key(|span| span.start);
    let bytes = source.as_bytes();
    let mut hash: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut cursor = 0usize;
    for body in bodies {
        let start = (body.start as usize).min(bytes.len());
        let end = (body.end as usize).min(bytes.len());
        if start > cursor {
            hash = mix(hash, fast_hash(&bytes[cursor..start]));
        }
        hash = mix(hash, 0xdead_beef_cafe_f00d);
        cursor = cursor.max(end);
    }
    if cursor < bytes.len() {
        hash = mix(hash, fast_hash(&bytes[cursor..]));
    }
    hash
}

fn mix(seed: u64, value: u64) -> u64 {
    (seed.rotate_left(11) ^ value)
        .wrapping_mul(0x0000_0100_0000_01b3)
        .rotate_left(7)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zyl_common::FileId;

    fn parse(source: &str) -> Tree {
        crate::parse(source, FileId::default()).0
    }

    const BASE: &str =
        "fn add(a: int, b: int) -> int {\n    a + b\n}\n\nfn main() -> () {\n    print(1);\n}\n";

    #[test]
    fn body_edit_keeps_the_skeleton() {
        let before = parse(BASE);
        let edited = BASE.replace("a + b", "a * b");
        let after = parse(&edited);
        assert_eq!(
            skeleton_hash(&before, BASE),
            skeleton_hash(&after, &edited),
            "a body-only edit must not invalidate the declaration skeleton"
        );
        assert_ne!(fn_pairs(&before, BASE), fn_pairs(&after, &edited));
    }

    #[test]
    fn signature_edit_changes_the_skeleton() {
        let before = parse(BASE);
        let edited = BASE.replace("fn add(a: int, b: int)", "fn add(a: int, b: int) -> int");
        let after = parse(&edited);
        assert_ne!(skeleton_hash(&before, BASE), skeleton_hash(&after, &edited));
    }

    #[test]
    fn pairs_are_stable_and_distinct_per_function() {
        let tree = parse(BASE);
        let pairs = fn_pairs(&tree, BASE);
        assert_eq!(pairs.len(), 2);
        assert_ne!(pairs[0], pairs[1]);
        assert_eq!(pairs, fn_pairs(&tree, BASE));
    }

    #[test]
    fn body_pair_covers_the_block_only() {
        let tree = parse(BASE);
        let root = tree.root();
        let fns: Vec<_> = tree
            .child_nodes(root)
            .filter(|node| tree.kind(*node) == NodeKind::Fn)
            .collect();
        let (sig, body) = fn_body_pair(&tree, BASE, fns[0]).expect("pair");
        let edited = BASE.replace("a + b", "a * b");
        let edited_tree = parse(&edited);
        let edited_fns: Vec<_> = edited_tree
            .child_nodes(edited_tree.root())
            .filter(|node| edited_tree.kind(*node) == NodeKind::Fn)
            .collect();
        let (edited_sig, edited_body) =
            fn_body_pair(&edited_tree, &edited, edited_fns[0]).expect("pair");
        assert_eq!(sig, edited_sig);
        assert_ne!(body, edited_body);
    }
}
