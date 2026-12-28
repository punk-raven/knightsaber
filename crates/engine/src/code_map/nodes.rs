//! Walks through the tree of a file, and finds its comments.

use std::ops::Range;

use tree_sitter::{Node, TreeCursor};

/// All parts of a tree from top to bottom. Without recursion, because the nesting can be as deep as
/// the file is long.
pub(super) fn nodes(root: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    let mut cursor = root.walk();
    let mut next = Some(root);
    std::iter::from_fn(move || {
        let own = next.take()?;
        let goes_on = cursor.goto_first_child() || goto_after(&mut cursor);
        next = goes_on.then(|| cursor.node());
        Some(own)
    })
}

fn goto_after(cursor: &mut TreeCursor<'_>) -> bool {
    loop {
        if cursor.goto_next_sibling() {
            return true;
        }
        if !cursor.goto_parent() {
            return false;
        }
    }
}

pub(super) fn text<'a>(node: Node<'_>, content: &'a str) -> &'a str {
    content.get(node.byte_range()).unwrap_or_default()
}

pub(super) fn is_comment(node: Node<'_>) -> bool {
    matches!(node.kind(), "comment" | "line_comment" | "block_comment")
}

/// Whether a text of Python stands there only to describe something.
pub(super) fn is_docstring(node: Node<'_>) -> bool {
    let is_only = |own: &Node<'_>| own.named_child_count() == 1;
    node.kind() == "string"
        && node
            .parent()
            .filter(is_only)
            .is_some_and(|own| own.kind() == "expression_statement")
}

/// The lines of a node, counted from 0. Some comments of Rust end with their line break.
pub(super) fn lines(node: Node<'_>) -> Range<usize> {
    let (start, end) = (node.start_position(), node.end_position());
    let last = if end.column == 0 && end.row > start.row {
        end.row - 1
    } else {
        end.row
    };
    start.row..last + 1
}
