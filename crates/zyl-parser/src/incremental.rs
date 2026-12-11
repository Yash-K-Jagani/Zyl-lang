//! Item-level incremental re-parsing for resident editors.
//!
//! A single contiguous edit inside one top-level item is handled by
//! re-lexing/re-parsing only that item's text range and splicing the
//! result between the unchanged items of the previous tree. Everything
//! else falls back (returns `None`) and the caller re-parses the whole
//! file, so this is a pure optimisation: the spliced tree must be
//! structurally identical to a full parse of the new text.
//!
//! Reuse is bounded to edits that start and end strictly inside the
//! item range (`item.start <= change.start` and `change.end <= item.end`),
//! which keeps the byte-to-byte mapping between the old and new text
//! affine. Inserting a whole new item between existing ones falls back.

use zyl_common::{Diagnostic, FileId, Label, Span};
use zyl_lexer::{Token, TokenKind};

use crate::node::{Element, Node, NodeId, NodeKind};
use crate::tree::Tree;

/// The byte/item range an edit covers, plus the derived offsets.
struct Plan {
    region_start: usize,
    region_end: usize,
    new_region_end: usize,
    /// Changed byte range in the old text (`changed_start..changed_end`).
    changed_start: usize,
    changed_end: usize,
    /// New text length minus old text length (suffix byte shift).
    delta: i64,
    /// First and last affected top-level item indices.
    first: usize,
    last: usize,
}

fn plan(previous: &Tree, previous_source: &str, text: &str, file: FileId) -> Option<Plan> {
    if previous.file() != file {
        return None;
    }
    let old = previous_source.as_bytes();
    let new = text.as_bytes();
    let prefix = common_prefix(old, new);
    if prefix == old.len() && prefix == new.len() {
        return None;
    }
    let suffix = common_suffix(&old[prefix..], &new[prefix..]);
    let changed_start = prefix;
    let changed_end = old.len() - suffix;

    // Top-level nodes (items, error nodes) in source order.
    let items: Vec<NodeId> = previous
        .children(previous.root())
        .iter()
        .filter_map(|element| element.as_node())
        .collect();
    let first = items
        .iter()
        .position(|id| previous.span(*id).end as usize > changed_start)?;
    let last = items
        .iter()
        .rposition(|id| (previous.span(*id).start as usize) < changed_end)?;
    if first > last {
        return None;
    }
    let region_start = previous.span(items[first]).start as usize;
    let region_end = previous.span(items[last]).end as usize;
    if changed_start < region_start || changed_end > region_end {
        return None;
    }
    let new_region_end = new.len().checked_sub(old.len() - region_end)?;
    if new_region_end < region_start || new_region_end > new.len() {
        return None;
    }
    Some(Plan {
        region_start,
        region_end,
        new_region_end,
        changed_start,
        changed_end,
        delta: new.len() as i64 - old.len() as i64,
        first,
        last,
    })
}

/// Try to re-parse `text` from `previous` (the tree of `previous_source`).
/// Returns the spliced tree plus parse diagnostics for the edited
/// region, or `None` when the edit is not safely splittable.
pub fn reparse(
    previous: &Tree,
    previous_source: &str,
    text: &str,
    file: FileId,
) -> Option<(Tree, Vec<Diagnostic>)> {
    let plan = plan(previous, previous_source, text, file)?;
    let (snippet, mut diagnostics) =
        crate::parse(&text[plan.region_start..plan.new_region_end], file);
    // Error recovery can consume past the spliced region (for example a
    // stray `{` makes the parser swallow the following items), so only
    // splash a region that parses cleanly on its own.
    if diagnostics.iter().any(Diagnostic::is_error) {
        return None;
    }
    let offset = u32::try_from(plan.region_start).ok()?;
    for diagnostic in &mut diagnostics {
        shift_diagnostic(diagnostic, offset)?;
    }

    // Root children: unchanged prefix, edited region, unchanged suffix.
    // The suffix moves by `delta` because the edit changes the byte
    // offset of everything after it.
    let root_span = Span::new(file, 0, u32::try_from(text.len()).ok()?);
    let mut nodes = vec![Node::new(NodeKind::SourceFile, root_span, Vec::new())];
    let mut tokens: Vec<Token> = Vec::new();
    let mut spliced: Vec<Element> = Vec::new();

    for child in previous.children(previous.root()) {
        if previous.span_of_element(*child).end as usize <= plan.region_start {
            spliced.push(copy_element(previous, *child, 0, &mut nodes, &mut tokens)?);
        }
    }
    for child in snippet.children(snippet.root()) {
        // The snippet's own Eof leaf is dropped: the previous tree's
        // Eof (shifted by delta) terminates the spliced file.
        if let Some(token) = child.as_token()
            && snippet.token(token).kind == TokenKind::Eof
        {
            continue;
        }
        spliced.push(copy_element(
            &snippet,
            *child,
            i64::from(offset),
            &mut nodes,
            &mut tokens,
        )?);
    }
    for child in previous.children(previous.root()) {
        if previous.span_of_element(*child).start as usize >= plan.region_end {
            spliced.push(copy_element(
                previous,
                *child,
                plan.delta,
                &mut nodes,
                &mut tokens,
            )?);
        }
    }
    nodes[0].children = spliced;
    let tree = Tree::new(file, tokens, nodes, NodeId(0));
    tree.check_invariants().ok()?;
    Some((tree, diagnostics))
}

/// Result of an owning incremental re-parse.
pub struct Spliced {
    pub tree: Tree,
    pub diagnostics: Vec<Diagnostic>,
    /// The edit stayed strictly inside one function body, so the
    /// declaration skeleton hash is unchanged (every body is elided by
    /// `skeleton_hash`, nested bodies included).
    pub body_only: bool,
    /// The spliced top-level function item when `body_only`.
    pub item: Option<NodeId>,
    /// The splice reused every suffix relation without renumbering
    /// (the edited item has the same node and token counts).
    pub fast: bool,
}

/// Like [`reparse`], but consuming the previous tree: the unchanged
/// parts are moved instead of copied, so a splice only touches the
/// edited item and (when ids move) the suffix's spans and references.
pub fn reparse_owned(
    previous: Tree,
    previous_source: &str,
    text: &str,
    file: FileId,
) -> Option<Spliced> {
    let plan = plan(&previous, previous_source, text, file)?;
    let items: Vec<NodeId> = previous
        .children(previous.root())
        .iter()
        .filter_map(|element| element.as_node())
        .collect();
    let n_start = if plan.first == 0 {
        0
    } else {
        items[plan.first - 1].0 as usize + 1
    };
    let n_end = items[plan.last].0 as usize + 1;
    let old_root = previous.root();
    // A change strictly inside one function body cannot move the
    // skeleton: `skeleton_hash` elides every body, nested ones included.
    let body_only = plan.first == plan.last && {
        let item = items[plan.first];
        previous.kind(item) == NodeKind::Fn
            && crate::hash::body_span(&previous, item).is_some_and(|body| {
                plan.changed_start > body.start as usize && plan.changed_end <= body.end as usize
            })
    };
    let (previous_file, mut tokens, mut nodes, mut parents, mut previous_siblings, root) =
        previous.into_parts();
    debug_assert_eq!(previous_file, file);
    debug_assert_eq!(root, old_root);
    if n_end > nodes.len() || (old_root.0 as usize) < n_end {
        return None;
    }

    let t_start = tokens.partition_point(|token| (token.span.start as usize) < plan.region_start);
    if tokens.get(t_start).map(|token| token.span.start as usize) != Some(plan.region_start) {
        return None;
    }
    let t_end = tokens.partition_point(|token| (token.span.start as usize) < plan.region_end);
    if t_end < t_start {
        return None;
    }

    let (snippet, mut diagnostics) =
        crate::parse(&text[plan.region_start..plan.new_region_end], file);
    // Error recovery can consume past the spliced region (for example a
    // stray `{` makes the parser swallow the following items), so only
    // splice a region that parses cleanly on its own.
    if diagnostics.iter().any(Diagnostic::is_error) {
        return None;
    }
    // One clean top-level function item: a body-only edit.
    let mut snippet_items = snippet
        .children(snippet.root())
        .iter()
        .filter_map(|element| element.as_node());
    let snippet_item = snippet_items.next();
    let body_only = body_only
        && snippet_item.is_some_and(|item| snippet.kind(item) == NodeKind::Fn)
        && snippet_items.next().is_none();
    let item = if body_only {
        snippet_item.map(|id| NodeId(id.0 + n_start as u32))
    } else {
        None
    };

    let offset = u32::try_from(plan.region_start).ok()?;
    for diagnostic in &mut diagnostics {
        shift_diagnostic(diagnostic, offset)?;
    }
    let (_, mut s_tokens, mut s_nodes, mut s_parents, mut s_previous, s_root) =
        snippet.into_parts();
    if s_root.0 as usize + 1 != s_nodes.len() {
        return None;
    }
    let eof_id = match s_tokens.last() {
        Some(token) if token.kind == TokenKind::Eof => {
            let id = (s_tokens.len() - 1) as u32;
            s_tokens.pop();
            Some(id)
        }
        _ => None,
    };
    let s_count = s_nodes.len() - 1;

    // Snippet leaves/nodes are renumbered into the gap at the region.
    for token in &mut s_tokens {
        token.span = shift(token.span, i64::from(offset))?;
    }
    for node in &mut s_nodes[..s_count] {
        node.span = shift(node.span, i64::from(offset))?;
        for child in &mut node.children {
            *child = shift_refs(*child, t_start as i64, n_start as i64)?;
        }
    }
    let mut snippet_children = std::mem::take(&mut s_nodes[s_root.0 as usize].children);
    snippet_children.retain(|child| child.as_token() != eof_id);
    for child in &mut snippet_children {
        *child = shift_refs(*child, t_start as i64, n_start as i64)?;
    }
    for parent in &mut s_parents[..s_count] {
        *parent = shift_id(*parent, n_start as i64)?;
    }
    for sibling in &mut s_previous[..s_count] {
        *sibling = shift_id(*sibling, n_start as i64)?;
    }

    let node_shift = (n_start + s_count) as i64 - n_end as i64;
    let token_shift = (t_start + s_tokens.len()) as i64 - t_end as i64;
    let fast = node_shift == 0 && token_shift == 0;

    if fast {
        // Same node and token counts: every suffix id already lines up,
        // so the region is overwritten in place and the suffix keeps
        // its ids. Only its spans move, and a same-length edit does not
        // even need that.
        let root_index = old_root.0 as usize;
        if plan.delta != 0 {
            for node in &mut nodes[n_end..root_index] {
                node.span = shift(node.span, plan.delta)?;
            }
            for token in &mut tokens[t_end..] {
                token.span = shift(token.span, plan.delta)?;
            }
        }
        let old_root_children = std::mem::take(&mut nodes[root_index].children);
        let mut prefix_children: Vec<Element> = Vec::new();
        let mut suffix_children: Vec<Element> = Vec::new();
        for child in old_root_children {
            match child {
                Element::Node(id) if (id.0 as usize) < n_start => prefix_children.push(child),
                Element::Node(id) if (id.0 as usize) >= n_end => suffix_children.push(child),
                Element::Token(id) if (id as usize) < t_start => prefix_children.push(child),
                Element::Token(id) if (id as usize) >= t_end => suffix_children.push(child),
                // Items (and trivia) inside the region are replaced by
                // the snippet's parse.
                _ => {}
            }
        }
        for (dst, src) in nodes[n_start..n_end]
            .iter_mut()
            .zip(s_nodes.into_iter().take(s_count))
        {
            *dst = src;
        }
        for (dst, src) in tokens[t_start..t_end].iter_mut().zip(s_tokens) {
            *dst = src;
        }
        for (dst, src) in parents[n_start..n_end]
            .iter_mut()
            .zip(s_parents.into_iter().take(s_count))
        {
            *dst = src;
        }
        for (dst, src) in previous_siblings[n_start..n_end]
            .iter_mut()
            .zip(s_previous.into_iter().take(s_count))
        {
            *dst = src;
        }
        let mut children = prefix_children;
        children.extend(snippet_children);
        children.extend(suffix_children);
        set_root_children(
            &mut nodes,
            &mut parents,
            &mut previous_siblings,
            root_index,
            children,
        )?;
        let root_node = nodes.get_mut(root_index)?;
        root_node.span = Span::new(file, 0, u32::try_from(text.len()).ok()?);
        let tree = Tree::from_parts(
            file,
            tokens,
            nodes,
            parents,
            previous_siblings,
            NodeId(old_root.0),
        );
        #[cfg(debug_assertions)]
        if let Err(error) = tree.check_invariants() {
            debug_assert!(false, "spliced tree is inconsistent: {error}");
            return None;
        }
        return Some(Spliced {
            tree,
            diagnostics,
            body_only,
            item,
            fast,
        });
    }

    // Split the old vectors at the region; the suffix moves wholesale.
    let mut suffix_nodes = nodes.split_off(n_end);
    nodes.truncate(n_start);
    let mut suffix_tokens = tokens.split_off(t_end);
    tokens.truncate(t_start);
    let mut suffix_parents = parents.split_off(n_end);
    parents.truncate(n_start);
    let mut suffix_previous = previous_siblings.split_off(n_end);
    previous_siblings.truncate(n_start);

    let old_root_index = old_root.0 as usize - n_end;
    let old_root_children = std::mem::take(&mut suffix_nodes[old_root_index].children);
    let mut prefix_children: Vec<Element> = Vec::new();
    let mut suffix_children: Vec<Element> = Vec::new();
    for child in old_root_children {
        match child {
            Element::Node(id) if (id.0 as usize) < n_start => prefix_children.push(child),
            Element::Node(id) if (id.0 as usize) >= n_end => suffix_children.push(child),
            Element::Token(id) if (id as usize) < t_start => prefix_children.push(child),
            Element::Token(id) if (id as usize) >= t_end => suffix_children.push(child),
            // Items (and trivia) inside the region are replaced by the
            // snippet's parse.
            _ => {}
        }
    }

    for (index, node) in suffix_nodes.iter_mut().enumerate() {
        if index != old_root_index {
            node.span = shift(node.span, plan.delta)?;
        }
        for child in &mut node.children {
            *child = shift_refs(*child, token_shift, node_shift)?;
        }
    }
    for token in &mut suffix_tokens {
        token.span = shift(token.span, plan.delta)?;
    }
    for child in &mut suffix_children {
        *child = shift_refs(*child, token_shift, node_shift)?;
    }
    for parent in &mut suffix_parents {
        *parent = shift_id(*parent, node_shift)?;
    }
    for sibling in &mut suffix_previous {
        *sibling = shift_id(*sibling, node_shift)?;
    }

    nodes.extend(s_nodes.into_iter().take(s_count));
    let new_root = old_root.0 as i64 + node_shift;
    let new_root = u32::try_from(new_root).ok()?;
    nodes.extend(suffix_nodes);
    tokens.extend(s_tokens);
    tokens.extend(suffix_tokens);
    parents.extend(s_parents.into_iter().take(s_count));
    parents.extend(suffix_parents);
    previous_siblings.extend(s_previous.into_iter().take(s_count));
    previous_siblings.extend(suffix_previous);

    let mut children = prefix_children;
    children.extend(snippet_children);
    children.extend(suffix_children);
    set_root_children(
        &mut nodes,
        &mut parents,
        &mut previous_siblings,
        new_root as usize,
        children,
    )?;
    let root_node = nodes.get_mut(new_root as usize)?;
    root_node.span = Span::new(file, 0, u32::try_from(text.len()).ok()?);

    let tree = Tree::from_parts(
        file,
        tokens,
        nodes,
        parents,
        previous_siblings,
        NodeId(new_root),
    );
    #[cfg(debug_assertions)]
    if let Err(error) = tree.check_invariants() {
        debug_assert!(false, "spliced tree is inconsistent: {error}");
        return None;
    }
    Some(Spliced {
        tree,
        diagnostics,
        body_only,
        item,
        fast,
    })
}

/// Replace the root's direct child list and relink each node child to
/// the root and its predecessor.
fn set_root_children(
    nodes: &mut [Node],
    parents: &mut [u32],
    previous_siblings: &mut [u32],
    root_index: usize,
    children: Vec<Element>,
) -> Option<()> {
    let root = u32::try_from(root_index).ok()?;
    let mut last = u32::MAX;
    for child in &children {
        if let Element::Node(id) = *child {
            *parents.get_mut(id.0 as usize)? = root;
            *previous_siblings.get_mut(id.0 as usize)? = last;
            last = id.0;
        }
    }
    nodes.get_mut(root_index)?.children = children;
    Some(())
}

fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

fn common_suffix(a: &[u8], b: &[u8]) -> usize {
    a.iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count()
}

fn copy_element(
    tree: &Tree,
    element: Element,
    offset: i64,
    nodes: &mut Vec<Node>,
    tokens: &mut Vec<Token>,
) -> Option<Element> {
    match element {
        Element::Token(id) => {
            let mut token = tree.token(id);
            token.span = shift(token.span, offset)?;
            tokens.push(token);
            Some(Element::Token((tokens.len() - 1) as u32))
        }
        Element::Node(id) => {
            let source = tree.node(id);
            let children = source
                .children
                .iter()
                .map(|child| copy_element(tree, *child, offset, nodes, tokens))
                .collect::<Option<Vec<_>>>()?;
            let span = shift(source.span, offset)?;
            nodes.push(Node::new(source.kind, span, children));
            Some(Element::Node(NodeId((nodes.len() - 1) as u32)))
        }
    }
}

/// Re-base a child reference (token or node id) after a splice.
fn shift_refs(element: Element, token: i64, node: i64) -> Option<Element> {
    match element {
        Element::Token(id) => Some(Element::Token(u32::try_from(i64::from(id) + token).ok()?)),
        Element::Node(id) => Some(Element::Node(NodeId(
            u32::try_from(i64::from(id.0) + node).ok()?,
        ))),
    }
}

/// Re-base a relation value (`u32::MAX` is "none" and stays put).
fn shift_id(id: u32, offset: i64) -> Option<u32> {
    if id == u32::MAX {
        return Some(id);
    }
    u32::try_from(i64::from(id) + offset).ok()
}

fn shift(span: Span, offset: i64) -> Option<Span> {
    let start = u32::try_from(i64::from(span.start) + offset).ok()?;
    let end = u32::try_from(i64::from(span.end) + offset).ok()?;
    Some(Span::new(span.file, start, end))
}

fn shift_label(label: &mut Label, offset: u32) -> Option<()> {
    label.span = shift(label.span, i64::from(offset))?;
    Some(())
}

fn shift_diagnostic(diagnostic: &mut Diagnostic, offset: u32) -> Option<()> {
    shift_label(&mut diagnostic.primary, offset)?;
    for label in &mut diagnostic.secondary {
        shift_label(label, offset)?;
    }
    if let Some(fix) = &mut diagnostic.fix {
        for edit in &mut fix.edits {
            edit.span = shift(edit.span, i64::from(offset))?;
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node::Element;

    const BASE: &str = "fn add(a: int, b: int) -> int {\n    a + b\n}\n\nfn mul(a: int, b: int) -> int {\n    a * b\n}\n\nfn main() -> () {\n    print(add(1, 2));\n}\n";

    /// Pre-order node shapes plus every token leaf, as a comparable form.
    fn shape(tree: &Tree, source: &str) -> Vec<String> {
        fn walk(tree: &Tree, id: NodeId, source: &str, out: &mut Vec<String>) {
            out.push(format!(
                "{:?} {}..{}",
                tree.kind(id),
                tree.span(id).start,
                tree.span(id).end
            ));
            for child in tree.children(id) {
                match *child {
                    Element::Node(node) => walk(tree, node, source, out),
                    Element::Token(token) => {
                        let t = tree.token(token);
                        out.push(format!(
                            "{:?} {:?} {}..{}",
                            t.kind,
                            t.text(source),
                            t.span.start,
                            t.span.end
                        ));
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(tree, tree.root(), source, &mut out);
        out
    }

    fn check_edits(edits: &[(&str, &str)]) {
        let before = crate::parse(BASE, FileId(0)).0;
        for (old, new) in edits {
            let edited = BASE.replacen(old, new, 1);
            assert_ne!(edited, BASE, "edit `{old}` did not apply");
            let (spliced, diagnostics) =
                reparse(&before, BASE, &edited, FileId(0)).expect("edit should splice");
            assert!(
                diagnostics.is_empty(),
                "spliced parse diagnostics: {diagnostics:?}"
            );
            spliced
                .check_invariants()
                .unwrap_or_else(|error| panic!("edit `{old}` broke invariants: {error}"));
            let (full, _) = crate::parse(&edited, FileId(0));
            assert_eq!(
                shape(&spliced, &edited),
                shape(&full, &edited),
                "edit `{old}` -> `{new}` spliced a different tree than a full parse"
            );
            // The owning splice must agree with the borrowing one.
            let owned = reparse_owned(before.clone(), BASE, &edited, FileId(0))
                .expect("edit should splice (owned)");
            assert_eq!(owned.diagnostics.len(), diagnostics.len());
            owned
                .tree
                .check_invariants()
                .unwrap_or_else(|error| panic!("edit `{old}` broke owned invariants: {error}"));
            assert_eq!(
                shape(&owned.tree, &edited),
                shape(&full, &edited),
                "edit `{old}` -> `{new}` owned splice differs from a full parse"
            );
        }
    }

    #[test]
    fn body_edits_mark_body_only() {
        let before = crate::parse(BASE, FileId(0)).0;
        let skeleton = crate::skeleton_hash(&before, BASE);
        for (old, new) in [
            ("a + b", "a + b * 3"),
            ("a * b", "b * a"),
            ("print(add(1, 2));", "print(add(3, 4));"),
            ("a + b", "a + (b - 1) / 2"),
            ("a + b", "a"),
        ] {
            let edited = BASE.replacen(old, new, 1);
            let spliced = reparse_owned(before.clone(), BASE, &edited, FileId(0))
                .unwrap_or_else(|| panic!("edit `{old}` should splice"));
            assert!(spliced.body_only, "edit `{old}` should be body-only");
            assert!(spliced.item.is_some(), "edit `{old}` should name its item");
            assert_eq!(
                crate::skeleton_hash(&spliced.tree, &edited),
                skeleton,
                "edit `{old}` -> `{new}` changed the skeleton hash"
            );
        }
    }

    #[test]
    fn same_shape_edits_take_the_fast_splice() {
        let before = crate::parse(BASE, FileId(0)).0;
        for (old, new) in [
            // Same length, same node/token counts: no suffix work at all.
            ("a + b", "a * b"),
            // Longer identifier: same counts, suffix spans move by +1.
            ("a + b", "aa + b"),
            ("a + b", "a + bbbb"),
            ("a + b", "a + 12"),
        ] {
            let edited = BASE.replacen(old, new, 1);
            let spliced = reparse_owned(before.clone(), BASE, &edited, FileId(0)).expect("splice");
            assert!(
                spliced.fast,
                "edit `{old}` -> `{new}` should use the fast path"
            );
            let (full, _) = crate::parse(&edited, FileId(0));
            assert_eq!(
                shape(&spliced.tree, &edited),
                shape(&full, &edited),
                "fast splice for `{old}` -> `{new}` differs from a full parse"
            );
        }
    }

    #[test]
    fn one_item_body_edits_match_a_full_parse() {
        check_edits(&[
            ("a + b", "a + b * 3"),
            ("a * b", "b * a"),
            ("print(add(1, 2));", "print(add(3, 4));"),
            ("a + b", "a + (b - 1) / 2"),
            // Multi-byte deletions/insertions still keep the suffix map affine.
            ("a + b", "a"),
            ("a + b", "a + b + b + b"),
        ]);
    }

    #[test]
    fn insertion_at_an_item_start_matches_a_full_parse() {
        check_edits(&[("fn main()", "fn extra() -> int {\n    1\n}\n\nfn main()")]);
    }

    #[test]
    fn unsplittable_edits_fall_back() {
        let before = crate::parse(BASE, FileId(0)).0;
        // Appending a new item after the last one is not an in-item edit.
        let appended = format!("{BASE}\nfn extra() -> int {{\n    1\n}}\n");
        assert!(reparse(&before, BASE, &appended, FileId(0)).is_none());
        // Unchanged text is not a reparse.
        assert!(reparse(&before, BASE, BASE, FileId(0)).is_none());
    }

    #[test]
    fn trivia_edits_agree_when_spliced() {
        let before = crate::parse(BASE, FileId(0)).0;
        for (old, new) in [
            ("}\n\nfn mul", "}\nfn mul"),
            ("}\n\nfn mul", "}\n\n\nfn mul"),
        ] {
            let edited = BASE.replacen(old, new, 1);
            if let Some((spliced, _)) = reparse(&before, BASE, &edited, FileId(0)) {
                spliced.check_invariants().expect("invariants");
                let (full, _) = crate::parse(&edited, FileId(0));
                assert_eq!(
                    shape(&spliced, &edited),
                    shape(&full, &edited),
                    "trivia edit `{old}` must not splice a different tree"
                );
            }
        }
    }
}

#[cfg(test)]
mod randomized_tests {
    use super::tests_support::*;
    use super::*;
    use crate::node::Element;

    fn shape(tree: &Tree, source: &str) -> Vec<String> {
        fn walk(tree: &Tree, id: NodeId, source: &str, out: &mut Vec<String>) {
            out.push(format!(
                "{:?} {}..{}",
                tree.kind(id),
                tree.span(id).start,
                tree.span(id).end
            ));
            for child in tree.children(id) {
                match *child {
                    Element::Node(node) => walk(tree, node, source, out),
                    Element::Token(token) => {
                        let t = tree.token(token);
                        out.push(format!(
                            "{:?} {:?} {}..{}",
                            t.kind,
                            t.text(source),
                            t.span.start,
                            t.span.end
                        ));
                    }
                }
            }
        }
        let mut out = Vec::new();
        walk(tree, tree.root(), source, &mut out);
        out
    }

    #[test]
    fn random_single_edits_never_diverge_from_a_full_parse() {
        let source = workspace_source();
        let before = crate::parse(&source, FileId(0)).0;
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let alphabet: &[u8] = b"abc(){}[] \n:=+*,\"0123456789";
        let mut spliced = 0;
        for _ in 0..400 {
            let bytes = source.as_bytes();
            let at = (next() as usize) % (bytes.len() + 1);
            let edited = match next() % 3 {
                0 if at < bytes.len() => {
                    let mut text = source.clone();
                    text.remove(at);
                    text
                }
                1 => {
                    let mut text = source.clone();
                    let ch = alphabet[(next() as usize) % alphabet.len()] as char;
                    text.insert(at, ch);
                    text
                }
                _ if at < bytes.len() => {
                    let mut text = source.clone();
                    let ch = alphabet[(next() as usize) % alphabet.len()] as char;
                    let len = text[at..].chars().next().map(char::len_utf8).unwrap_or(1);
                    text.replace_range(at..at + len, &ch.to_string());
                    text
                }
                _ => continue,
            };
            let Some((tree, _)) = reparse(&before, &source, &edited, FileId(0)) else {
                continue;
            };
            spliced += 1;
            tree.check_invariants()
                .unwrap_or_else(|error| panic!("spliced invariants: {error}\nedit at {at}"));
            let (full, _) = crate::parse(&edited, FileId(0));
            assert_eq!(
                shape(&tree, &edited),
                shape(&full, &edited),
                "random edit at byte {at} spliced a different tree"
            );
            let owned = crate::parse(&source, FileId(0)).0;
            let owned = reparse_owned(owned, &source, &edited, FileId(0)).unwrap_or_else(|| {
                panic!("owned splice rejected an edit the copy splice took: {at}")
            });
            assert_eq!(
                shape(&owned.tree, &edited),
                shape(&full, &edited),
                "random edit at byte {at} owned splice differs from a full parse"
            );
        }
        assert!(spliced > 20, "expected some splices, got {spliced}");
    }
}

#[cfg(test)]
mod tests_support {
    /// A multi-item file with bodies and nested blocks to splice into.
    pub fn workspace_source() -> String {
        let mut text = String::new();
        for i in 0..12 {
            text.push_str(&format!("fn f_{i}(x: int) -> int {{\n"));
            text.push_str("    let mut y = x;\n");
            text.push_str(&format!("    y = y + {};\n", i % 7));
            text.push_str("    if y > 10 {\n        y = y - 3;\n    }\n");
            text.push_str("    y\n");
            text.push_str("}\n\n");
        }
        text.push_str("fn main() -> () {\n    print(f_0(1));\n}\n");
        text
    }
}
