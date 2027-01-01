// SPDX-License-Identifier: MIT
//! Collapsed table borders (CSS 2.1 § 17.6.2). Boxes that share an edge of the
//! grid share its border, and half of its width is on each side of the edge.
//! As in Chromium the table draws them all, so they stay when a row moves.

use std::{cmp::Reverse, ops::Range};

use rustc_hash::FxHashMap;
use style::properties::ComputedValues;

use vellium_types::{
    Point, Rect as CssRect,
    fragment::{BorderStyle, CollapsedBorder, CollapsedSide, Edges},
};

use super::{Cell, ColumnPart, Part, Tracks};
use crate::Css;

/// The edges of the grid. Those of columns are in the inline direction, so the
/// first is the right one in a right-to-left table.
#[derive(Debug)]
pub(crate) struct Borders {
    columns: usize,
    rows: usize,
    /// The different borders of the edges.
    sides: Vec<CollapsedSide>,
    /// For each edge above a row, or below the last one, those of the columns.
    across: Vec<Edge>,
    /// For each row, those before each column and after the last.
    down: Vec<Edge>,
    /// Where the edges of the columns are in the table's border box.
    lines: Vec<f32>,
    /// How many edges of each row Chromium keeps.
    kept: usize,
}

/// What an edge draws, by its index in the sides, and the box that it is from,
/// by the order in which they win.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Edge {
    side: u32,
    order: u32,
}

const NONE: Edge = Edge {
    side: u32::MAX,
    order: u32::MAX,
};

/// An edge inside a cell that spans it.
const INSIDE: Edge = Edge {
    side: u32::MAX,
    order: 0,
};

/// The borders of a box as Chromium compares them.
fn precedence(side: &CollapsedSide) -> (bool, Reverse<u32>, Reverse<u8>) {
    let style = match side.side.style {
        BorderStyle::Double => 8,
        BorderStyle::Solid => 7,
        BorderStyle::Dashed => 6,
        BorderStyle::Dotted => 5,
        BorderStyle::Ridge => 4,
        BorderStyle::Outset => 3,
        BorderStyle::Groove => 2,
        BorderStyle::Inset => 1,
        BorderStyle::None | BorderStyle::Hidden => 0,
    };
    (
        side.side.style != BorderStyle::Hidden,
        // Widths are not negative, and so are in order by their bits.
        Reverse(side.width.to_bits()),
        Reverse(style),
    )
}

/// Collects the borders of one box after the other, those that win first.
struct Collector {
    borders: Borders,
    /// The top, bottom, start and end border of each style, by its address. The
    /// entry keeps it alive.
    styles: FxHashMap<*const ComputedValues, (Css, [CollapsedSide; 4])>,
    order: u32,
}

impl Collector {
    /// Lets the borders of a box take part, over these rows and columns.
    fn add(&mut self, css: &Css, rtl: bool, rows: Range<usize>, columns: Range<usize>) {
        if rows.is_empty() || columns.is_empty() {
            return;
        }
        let (_, sides) = self.styles.entry(&raw const **css).or_insert_with(|| {
            let sides = crate::paint::collapsed_sides(css);
            let (start, end) = if rtl {
                (sides.right, sides.left)
            } else {
                (sides.left, sides.right)
            };
            (css.clone(), [sides.top, sides.bottom, start, end])
        });
        let [top, bottom, start, end] = *sides;
        let borders = &mut self.borders;
        let order = self.order;
        self.order += 1;
        let shows = |side: CollapsedSide| side.side.style != BorderStyle::None;
        if shows(top) || shows(bottom) || shows(end) {
            borders.kept = borders.kept.max(columns.end + 1);
        } else if shows(start) {
            borders.kept = borders.kept.max(columns.start + 2);
        }
        for (side, row) in [(top, rows.start), (bottom, rows.end)] {
            let from = row * borders.columns;
            let edges = from + columns.start..from + columns.end;
            merge(&mut borders.sides, &mut borders.across, edges, side, order);
        }
        for (side, column) in [(start, columns.start), (end, columns.end)] {
            for row in rows.clone() {
                let edge = row * (borders.columns + 1) + column;
                merge(
                    &mut borders.sides,
                    &mut borders.down,
                    edge..edge + 1,
                    side,
                    order,
                );
            }
        }
    }
}

fn merge(
    sides: &mut Vec<CollapsedSide>,
    edges: &mut [Edge],
    range: Range<usize>,
    side: CollapsedSide,
    order: u32,
) {
    if side.side.style == BorderStyle::None {
        return;
    }
    let mut own = None;
    for edge in &mut edges[range] {
        let wins = *edge == NONE
            || *edge != INSIDE && precedence(&side) < precedence(&sides[edge.side as usize]);
        if !wins {
            continue;
        }
        let side = *own.get_or_insert_with(|| {
            let known = sides.iter().rposition(|known| *known == side);
            let index = known.unwrap_or_else(|| {
                sides.push(side);
                sides.len() - 1
            });
            u32::try_from(index).expect("fewer borders than boxes")
        });
        *edge = Edge { side, order };
    }
}

impl Borders {
    /// `cells` has the style of each cell, and `parts` those of the rows and
    /// row groups.
    pub(crate) fn new(
        table: &Css,
        (rows, columns): (usize, usize),
        cells: &[(&Cell, &Css)],
        parts: &[(&Part, &Css)],
        column_parts: &[ColumnPart],
    ) -> Self {
        let rtl = *table.get_direction() == style::computed_values::direction::T::Rtl;
        let mut borders = Self {
            columns,
            rows,
            sides: Vec::new(),
            across: vec![NONE; (rows + 1) * columns],
            down: vec![NONE; rows * (columns + 1)],
            lines: Vec::new(),
            kept: 0,
        };
        for (cell, _) in cells {
            let (rows, own) = borders.area(cell);
            for row in rows.clone() {
                for column in own.clone() {
                    if row > rows.start {
                        borders.across[row * columns + column] = INSIDE;
                        borders.kept = borders.kept.max(column + 2);
                    }
                    if column > own.start {
                        borders.down[row * (columns + 1) + column] = INSIDE;
                        borders.kept = borders.kept.max(column + 2);
                    }
                }
            }
        }
        let mut collector = Collector {
            borders,
            styles: FxHashMap::default(),
            order: 1,
        };
        for (cell, css) in cells {
            let (rows, columns) = collector.borders.area(cell);
            collector.add(css, rtl, rows, columns);
        }
        // Rows win over row groups.
        let (row, group): (Vec<_>, Vec<_>) = parts.iter().partition(|(part, _)| !part.is_group);
        for (part, css) in row.into_iter().chain(group) {
            collector.add(css, rtl, part.rows.clone(), 0..columns);
        }
        // Then columns, each with borders of its own, and column groups.
        for is_group in [false, true] {
            for part in column_parts.iter().filter(|part| part.is_group == is_group) {
                let own = part.columns.start.min(columns)..part.columns.end.min(columns);
                if is_group {
                    collector.add(&part.css, rtl, 0..rows, own);
                } else {
                    for column in own {
                        collector.add(&part.css, rtl, 0..rows, column..column + 1);
                    }
                }
            }
        }
        collector.add(table, rtl, 0..rows, 0..columns);
        let mut borders = collector.borders;
        borders.sides.shrink_to_fit();
        borders
    }

    /// The rows and columns of a cell.
    pub(super) fn area(&self, cell: &Cell) -> (Range<usize>, Range<usize>) {
        (
            cell.row..(cell.row + cell.rows).min(self.rows),
            cell.column..(cell.column + cell.columns).min(self.columns),
        )
    }

    /// Keeps where the edges of the columns are, from their left edges.
    pub(super) fn place(&mut self, lefts: &[f32], widths: &[f32], rtl: bool) {
        self.lines.clear();
        let edges = lefts.iter().zip(widths);
        let edges = edges.map(|(&left, width)| (left, left + width));
        let last = edges.clone().next_back();
        if rtl {
            self.lines.extend(edges.map(|(_, right)| right));
            self.lines.extend(last.map(|(left, _)| left));
        } else {
            self.lines.extend(edges.map(|(left, _)| left));
            self.lines.extend(last.map(|(_, right)| right));
        }
    }

    fn width(&self, edge: Edge) -> f32 {
        let side = self.sides.get(edge.side as usize);
        side.filter(|side| side.side.style != BorderStyle::Hidden)
            .map_or(0.0, |side| side.width)
    }

    fn widest(&self, edges: impl Iterator<Item = Edge>) -> f32 {
        edges.map(|edge| self.width(edge)).fold(0.0, f32::max)
    }

    /// The widths that a cell over these rows and columns has of its borders.
    pub(crate) fn around(
        &self,
        rows: Range<usize>,
        columns: Range<usize>,
        rtl: bool,
    ) -> Edges<f32> {
        let across = |row: usize| {
            let edges = &self.across[row * self.columns..][columns.clone()];
            self.widest(edges.iter().copied()) / 2.0
        };
        let down = |column: usize| {
            let edges = rows.clone().filter_map(|row| {
                let (mut row, mut column) = (row, column);
                // Chromium keeps the edges up to the last with a border, one row after the
                // other, and finds one of a later row past those. It makes room for that
                // at the end of a cell, but draws none.
                if column >= self.kept && columns.start < self.kept {
                    let at = row * self.kept + column;
                    (row, column) = (at / self.kept, at % self.kept);
                }
                let edge = row * (self.columns + 1) + column;
                self.down
                    .get(edge)
                    .filter(|_| column <= self.columns)
                    .copied()
            });
            self.widest(edges) / 2.0
        };
        let (start, end) = (down(columns.start), down(columns.end));
        let (left, right) = if rtl { (end, start) } else { (start, end) };
        Edges {
            top: across(rows.start),
            right,
            bottom: across(rows.end),
            left,
        }
    }

    /// The same for the table.
    pub(crate) fn around_all(&self, rtl: bool) -> Edges<f32> {
        if self.rows == 0 || self.columns == 0 {
            return Edges::default();
        }
        self.around(0..self.rows, 0..self.columns, rtl)
    }

    /// Whether an edge is drawn over another one where they meet.
    fn covers(&self, edge: Edge, other: Edge) -> bool {
        let (Some(own), Some(other_side)) = (
            self.sides.get(edge.side as usize),
            self.sides.get(other.side as usize),
        ) else {
            return true;
        };
        other_side.side.style == BorderStyle::Hidden
            || (precedence(own), edge.order) <= (precedence(other_side), other.order)
    }

    /// What the table draws, in its border box. As in Chromium the borders go
    /// with a relative row group, which `moved` says of a row, but not with a
    /// relative row. The edge between two groups is of the first one.
    pub(crate) fn drawn(
        &self,
        tracks: &Tracks,
        moved: impl Fn(usize) -> Point,
    ) -> Box<[CollapsedBorder]> {
        let line_of_row = |row: usize| tracks.rows.get(row).map_or(tracks.end, |row| row.start);
        let mut drawn: Vec<CollapsedBorder> = Vec::new();
        // Rows without cells have no edges.
        if self.columns == 0 {
            return Box::default();
        }
        let across = |row: usize, column: usize| self.across[row * self.columns + column];
        let down = |row: usize, column: usize| self.down[row * (self.columns + 1) + column];
        let above = |row: usize, column| (row > 0).then(|| down(row - 1, column));
        let below = |row, column| (row < self.rows).then(|| down(row, column));
        let before = |row, column: usize| (column > 0).then(|| across(row, column - 1));
        let after = |row, column| (column < self.columns).then(|| across(row, column));
        // How far an edge goes past the point where it meets others: to the far
        // side of those across it, or not even to the near one.
        let past = |edge: Edge, beside: Option<Edge>, crossing: [Option<Edge>; 2]| {
            let half = self.widest(crossing.into_iter().flatten()) / 2.0;
            let mut others = crossing.into_iter().chain([beside]).flatten();
            if others.all(|other| self.covers(edge, other)) {
                half
            } else {
                -half
            }
        };
        let mut add =
            |edge: Edge, row: usize, [start, end]: [f32; 2], line: f32, vertical: bool| {
                let width = self.width(edge);
                if width == 0.0 || end <= start {
                    return;
                }
                let side = self.sides[edge.side as usize];
                let solid = side.side.style == BorderStyle::Solid && side.side.color.alpha == 1.0;
                let at = line - width / 2.0;
                let by = moved(row);
                let (along, across) = if vertical { (by.y, by.x) } else { (by.x, by.y) };
                let (start, end, at) = (start + along, end + along, at + across);
                let rect = if vertical {
                    CssRect::new(at, start, width, end - start)
                } else {
                    CssRect::new(start, at, end - start, width)
                };
                // Most tables have the same line from one end to the other.
                if let Some(last) = drawn.last_mut().filter(|last| solid && last.side == side)
                    && last.vertical == vertical
                {
                    let old = last.rect;
                    if vertical && old.origin.x == rect.origin.x && start <= old.max_y() {
                        last.rect.size.height = end - old.origin.y;
                        return;
                    }
                    if !vertical
                        && old.origin.y == rect.origin.y
                        && start <= old.max_x()
                        && old.origin.x <= end
                    {
                        let left = old.origin.x.min(start);
                        last.rect.origin.x = left;
                        last.rect.size.width = old.max_x().max(end) - left;
                        return;
                    }
                }
                drawn.push(CollapsedBorder {
                    rect,
                    vertical,
                    side,
                });
            };
        for row in 0..=self.rows {
            for column in 0..self.columns {
                let edge = across(row, column);
                let from = self.lines[column];
                let to = self.lines[column + 1];
                let at = |column| [above(row, column), below(row, column)];
                let start = past(edge, before(row, column), at(column));
                let end = past(edge, after(row, column + 1), at(column + 1));
                let ends = if from <= to {
                    [from - start, to + end]
                } else {
                    [to - end, from + start]
                };
                add(edge, row.saturating_sub(1), ends, line_of_row(row), false);
            }
        }
        for column in 0..=self.columns {
            for row in 0..self.rows {
                let edge = down(row, column);
                let at = |row| [before(row, column), after(row, column)];
                let start = past(edge, above(row, column), at(row));
                let end = past(edge, below(row + 1, column), at(row + 1));
                let ends = [line_of_row(row) - start, line_of_row(row + 1) + end];
                add(edge, row, ends, self.lines[column], true);
            }
        }
        drawn.into_boxed_slice()
    }
}
