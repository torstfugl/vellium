// SPDX-License-Identifier: MIT
//! AccessKit indices belong to the projected reading order, after aria-owns.

use std::{collections::BTreeMap, ops::Range};
use vellium_types::a11y::accesskit::{Node, NodeId, Role};

/// A sparse segment tree over column indices. An explicitly positioned cell
/// can overlap another span. Count covers so expiring one cannot open a hole
/// through the other. A full subtree is skipped in one step.
#[derive(Default)]
struct Columns {
    covers: usize,
    full: bool,
    halves: Option<Box<[Columns; 2]>>,
}

impl Columns {
    fn update(&mut self, bounds: Range<usize>, span: &Range<usize>, add: bool) {
        if span.end <= bounds.start || span.start >= bounds.end {
            return;
        }
        if span.start <= bounds.start && span.end >= bounds.end {
            if add {
                self.covers += 1;
            } else {
                self.covers -= 1;
            }
        } else {
            let mid = bounds.start.midpoint(bounds.end);
            let halves = self.halves.get_or_insert_with(Default::default);
            halves[0].update(bounds.start..mid, span, add);
            halves[1].update(mid..bounds.end, span, add);
            if !add && halves.iter().all(|h| h.covers == 0 && h.halves.is_none()) {
                self.halves = None;
            }
        }
        self.full =
            self.covers != 0 || self.halves.as_ref().is_some_and(|h| h[0].full && h[1].full);
    }

    fn first_free(&self, bounds: Range<usize>, from: usize) -> Option<usize> {
        if self.full || from >= bounds.end {
            return None;
        }
        let Some(halves) = &self.halves else {
            return Some(from.max(bounds.start));
        };
        let mid = bounds.start.midpoint(bounds.end);
        halves[0]
            .first_free(bounds.start..mid, from)
            .or_else(|| halves[1].first_free(mid..bounds.end, from))
    }
}

#[derive(Default)]
struct RowSpans {
    columns: Columns,
    endings: BTreeMap<usize, Vec<Range<usize>>>,
}

impl RowSpans {
    fn expire(&mut self, row: usize) {
        while self
            .endings
            .first_key_value()
            .is_some_and(|(&end, _)| end <= row)
        {
            let (_, spans) = self.endings.pop_first().unwrap();
            for span in spans {
                self.columns.update(0..usize::MAX, &span, false);
            }
        }
    }

    fn insert(&mut self, span: Range<usize>, until: usize) {
        if !span.is_empty() {
            self.columns.update(0..usize::MAX, &span, true);
            self.endings.entry(until).or_default().push(span);
        }
    }
}

/// The nodes whose places are counted, before any place is set.
pub(crate) trait Nodes {
    type Id: Copy;
    fn children(&self, id: Self::Id) -> impl DoubleEndedIterator<Item = Self::Id>;
    fn role(&self, id: Self::Id) -> Role;
    /// The node with only the indices that the author gave it.
    fn node(&self, id: Self::Id) -> &Node;
    fn declared_size(&self, id: Self::Id) -> Option<usize>;
}

/// The place of a node in a list or table, or what a list or table holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Place {
    List { size: usize },
    Item { position: usize },
    Table { rows: usize, columns: usize },
    Row { row: usize },
    Cell { row: usize, column: usize },
}

impl Place {
    pub fn set(self, node: &mut Node) {
        match self {
            Self::List { size } => node.set_size_of_set(size),
            Self::Item { position } => node.set_position_in_set(position),
            Self::Table { rows, columns } => {
                node.set_row_count(rows);
                node.set_column_count(columns);
            }
            Self::Row { row } => node.set_row_index(row),
            Self::Cell { row, column } => {
                node.set_row_index(row);
                node.set_column_index(column);
            }
        }
    }
}

pub(crate) fn is_list(role: Role) -> bool {
    matches!(role, Role::List | Role::ListBox | Role::TabList)
}

pub(crate) fn is_table(role: Role) -> bool {
    matches!(role, Role::Table | Role::Grid)
}

/// Whether a list, table or row looks for its members in such a node.
pub(crate) fn is_transparent(role: Role) -> bool {
    matches!(role, Role::GenericContainer | Role::Group | Role::RowGroup)
}

fn members<N: Nodes>(nodes: &N, root: N::Id, accept: impl Fn(Role) -> bool) -> Vec<N::Id> {
    let mut pending: Vec<_> = nodes.children(root).rev().collect();
    let mut result = Vec::new();
    while let Some(id) = pending.pop() {
        match nodes.role(id) {
            role if accept(role) => result.push(id),
            role if is_transparent(role) => pending.extend(nodes.children(id).rev()),
            _ => {}
        }
    }
    result
}

/// Counts what is in one list or table.
pub(crate) fn count<N: Nodes>(nodes: &N, root: N::Id, mut put: impl FnMut(N::Id, Place)) {
    if is_list(nodes.role(root)) {
        let items = members(nodes, root, |r| {
            matches!(r, Role::ListItem | Role::ListBoxOption | Role::Tab)
        });
        let mut size = items.len();
        for (index, item) in items.into_iter().enumerate() {
            let position = nodes.node(item).position_in_set().unwrap_or(index);
            size = size
                .max(position.saturating_add(1))
                .max(nodes.declared_size(item).unwrap_or(0));
            put(item, Place::Item { position });
        }
        put(root, Place::List { size });
    } else if is_table(nodes.role(root)) {
        let rows = members(nodes, root, |r| r == Role::Row);
        let mut columns = 0;
        let mut height = 0;
        let mut spans = RowSpans::default();
        for (r, row) in rows.into_iter().enumerate() {
            let row_index = nodes.node(row).row_index().unwrap_or(r);
            put(row, Place::Row { row: row_index });
            height = height.max(row_index.saturating_add(1));
            spans.expire(row_index);
            let cells = members(nodes, row, |r| {
                matches!(
                    r,
                    Role::Cell | Role::GridCell | Role::ColumnHeader | Role::RowHeader
                )
            });
            let mut col = nodes.node(row).column_index().unwrap_or(0);
            for cell in cells {
                let node = nodes.node(cell);
                col = node.column_index().unwrap_or_else(|| {
                    spans
                        .columns
                        .first_free(0..usize::MAX, col)
                        .unwrap_or(usize::MAX)
                });
                let end = col.saturating_add(node.column_span().unwrap_or(1));
                let place = Place::Cell {
                    row: node.row_index().unwrap_or(row_index),
                    column: col,
                };
                if let Some(span) = node.row_span().filter(|n| *n > 1) {
                    spans.insert(col..end, row_index.saturating_add(span));
                }
                put(cell, place);
                col = end;
            }
            columns = columns.max(col);
        }
        let table = nodes.node(root);
        let place = Place::Table {
            rows: table.row_count().unwrap_or(height),
            columns: table.column_count().unwrap_or(columns),
        };
        put(root, place);
    }
}

/// The nodes of a projection by their index in it.
struct Projected<'a, F> {
    nodes: &'a [(NodeId, Node)],
    index: BTreeMap<NodeId, usize>,
    declared_size: F,
}

impl<F: Fn(NodeId) -> Option<usize>> Nodes for Projected<'_, F> {
    type Id = usize;
    fn children(&self, id: usize) -> impl DoubleEndedIterator<Item = usize> {
        self.nodes[id]
            .1
            .children()
            .iter()
            .map(|child| self.index[child])
    }
    fn role(&self, id: usize) -> Role {
        self.nodes[id].1.role()
    }
    fn node(&self, id: usize) -> &Node {
        &self.nodes[id].1
    }
    fn declared_size(&self, id: usize) -> Option<usize> {
        (self.declared_size)(self.nodes[id].0)
    }
}

/// Counts what is in every list and table, and returns the places by index.
pub(crate) fn apply(
    nodes: &mut [(NodeId, Node)],
    declared_size: impl Fn(NodeId) -> Option<usize>,
) -> Vec<(usize, Place)> {
    let projected = Projected {
        nodes,
        index: nodes
            .iter()
            .enumerate()
            .map(|(i, (id, _))| (*id, i))
            .collect(),
        declared_size,
    };
    let mut places = Vec::new();
    for root in 0..nodes.len() {
        count(&projected, root, |id, place| places.push((id, place)));
    }
    for &(id, place) in &places {
        place.set(&mut nodes[id].1);
    }
    places
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_explicit_spans_expire_independently() {
        let mut spans = RowSpans::default();
        for (range, until) in [(1..6, 7), (3..8, 4), (8..usize::MAX, 5)] {
            spans.insert(range, until);
        }
        let free = |s: &RowSpans, col| s.columns.first_free(0..usize::MAX, col);
        assert_eq!(free(&spans, 0), Some(0));
        assert_eq!(free(&spans, 3), None);
        spans.expire(4);
        assert_eq!(free(&spans, 3), Some(6));
        spans.expire(7);
        assert_eq!(free(&spans, 1), Some(1));
        assert!(spans.columns.halves.is_none());
    }

    #[test]
    fn ten_thousand_spanning_cells_leave_the_next_column_available() {
        let mut table = Node::new(Role::Table);
        table.set_children([NodeId(1), NodeId(2), NodeId(3)]);
        let mut first = Node::new(Role::Row);
        first.set_children((4..10_004).map(NodeId).collect::<Vec<_>>());
        let mut second = Node::new(Role::Row);
        second.set_children([NodeId(10_004)]);
        let mut third = Node::new(Role::Row);
        third.set_children([NodeId(10_005)]);
        let mut nodes = vec![
            (NodeId(0), table),
            (NodeId(1), first),
            (NodeId(2), second),
            (NodeId(3), third),
        ];
        for i in 4..10_006 {
            let mut cell = Node::new(Role::Cell);
            if i < 10_004 {
                cell.set_row_span(2);
            }
            nodes.push((NodeId(i), cell));
        }
        let start = std::time::Instant::now();
        apply(&mut nodes, |_| None);
        eprintln!("10k spanning cells: {:?}", start.elapsed());
        for (i, (_, cell)) in nodes.iter().skip(4).take(10_001).enumerate() {
            assert_eq!(cell.column_index(), Some(i));
        }
        assert_eq!(nodes[10_005].1.column_index(), Some(0));
    }
}
