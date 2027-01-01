// SPDX-License-Identifier: MIT
//! Table layout (CSS 2.1 § 17, CSS Tables 3) as Chromium implements it.
//!
//! Columns are sized from their cells' min- and max-content contributions,
//! rows from their cells' heights, and every cell box fills its rows while
//! `vertical-align` places the cell's content inside it. A table's baseline
//! is its first row's baseline.

pub(crate) mod captioned;
mod collapsed;
mod heights;

use std::{cmp::Reverse, collections::BTreeMap, ops::Range, rc::Rc};

use rustc_hash::FxHashMap;
use taffy::{
    AvailableSpace, Baselines, BoxSizing, Dimension, Display, FlexDirection, Layout, LayoutInput,
    LayoutOutput, LayoutPartialTree, LengthPercentage, LengthPercentageAuto, Line, MaybeMath,
    MaybeResolve, OofCandidates, OofPositioningArea, Overflow, Point, Rect, RequestedAxis,
    ResolveOrZero, RunMode, ScrollableOverflow, Size, SizingMode,
    prelude::TaffyAuto,
    style::{ExpandedDimension, ExpandedLengthPercentageAuto},
};
use vellium_types::{
    NodeId, Point as CssPoint, Rect as CssRect,
    fragment::{CellArea, CollapsedBorder, Edges, FragmentId},
};

use self::heights::Track;
use crate::{
    Css, Id,
    paint::cell_area,
    reach::moved,
    stacks::{self, Segment},
    tree::{BoxTree, Content},
};

#[derive(Debug)]
pub(crate) struct Table {
    /// `border-spacing`, or zero when borders collapse.
    pub(crate) spacing: Size<f32>,
    /// What the captions around it need.
    pub(crate) least_width: f32,
    /// `table-layout: fixed`, which applies only when the table's width is
    /// not `auto`.
    pub(crate) fixed: bool,
    pub(crate) rows: Vec<Row>,
    /// One cell for each child box of the table, in the same order.
    pub(crate) cells: Vec<Cell>,
    pub(crate) columns: usize,
    /// Whether each row has a box.
    pub(crate) is_long: bool,
    /// The `width` and `min-width` that `<col>` and `<colgroup>` give the first
    /// columns.
    pub(crate) column_sizes: Vec<ColumnSizes>,
    pub(crate) column_parts: Vec<ColumnPart>,
    pub(crate) parts: Vec<Part>,
    /// The parts with a box of their own, by their index, each group before
    /// the rows in it. Other cells are right in the box around.
    pub(crate) boxes: Vec<(usize, Id)>,
    /// `border-collapse: collapse`.
    pub(crate) collapsed: Option<Box<collapsed::Borders>>,
    /// `visibility: collapse` of rows and columns.
    pub(crate) hidden: Option<Box<Hidden>>,
    /// Row edges and the column extent of the last full layout, relative to
    /// the table's border box.
    pub(crate) tracks: Tracks,
}

/// The rows and columns that take no room, though cells are measured as if they did.
#[derive(Debug, Default)]
pub(crate) struct Hidden {
    pub(crate) rows: Vec<bool>,
    pub(crate) columns: Vec<bool>,
}

impl Hidden {
    /// Whether nothing shows of a cell.
    fn hides(&self, cell: &Cell) -> bool {
        let columns = &self.columns[cell.column..];
        let all = |tracks: &[bool]| !tracks.is_empty() && !tracks.contains(&false);
        self.rows[cell.row] || all(&columns[..cell.columns.min(columns.len())])
    }

    fn hides_part(&self, part: &Part) -> bool {
        !part.rows.is_empty() && !self.rows[part.rows.clone()].contains(&false)
    }
}

/// Takes the sizes of hidden tracks away and gives where each track starts, in groups with
/// the spacing between them, and where the last ends. A hidden track has no spacing.
fn place_tracks(
    sizes: &mut [f32],
    hidden: &[bool],
    groups: impl Iterator<Item = Range<usize>>,
    start: f32,
    spacing: f32,
) -> (Vec<f32>, f32) {
    let mut starts = Vec::with_capacity(sizes.len());
    let mut edge = start;
    for (index, group) in groups.enumerate() {
        if index > 0 {
            edge += spacing;
        }
        let mut is_first = true;
        for track in group {
            if hidden[track] {
                sizes[track] = 0.0;
            } else if !std::mem::take(&mut is_first) {
                edge += spacing;
            }
            starts.push(edge);
            edge += sizes[track];
        }
    }
    (starts, edge)
}

#[derive(Debug)]
pub(crate) struct Row {
    /// The row's own `height`, a minimum for the row.
    pub(crate) height: Dimension,
    /// Whether `visibility: collapse` takes its room away.
    pub(crate) is_hidden: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ColumnSizes {
    pub(crate) width: Dimension,
    pub(crate) min_width: LengthPercentageAuto,
}

impl ColumnSizes {
    pub(crate) const AUTO: Self = Self {
        width: Dimension::AUTO,
        min_width: LengthPercentageAuto::AUTO,
    };

    pub(crate) fn is_auto(&self) -> bool {
        self.width == Dimension::AUTO && self.min_width == LengthPercentageAuto::AUTO
    }
}

/// A column or column group. It has a place and borders to share, and a box
/// only to draw its background.
#[derive(Debug)]
pub(crate) struct ColumnPart {
    pub(crate) owner: NodeId,
    pub(crate) css: Css,
    pub(crate) columns: Range<usize>,
    pub(crate) is_group: bool,
}

/// A cell's place in the table grid and the size properties that the table
/// resolves itself. The cell's box style keeps automatic sizes, so laying
/// the box out measures its content.
#[derive(Debug)]
pub(crate) struct Cell {
    pub(crate) row: usize,
    pub(crate) column: usize,
    pub(crate) rows: usize,
    pub(crate) columns: usize,
    /// Its `colspan`. Fewer columns can be left of those that it spans.
    pub(crate) span: usize,
    pub(crate) align: Align,
    pub(crate) size: Size<Dimension>,
    pub(crate) min_width: LengthPercentageAuto,
    pub(crate) max_width: LengthPercentageAuto,
}

/// The sizes that a table takes over from a cell box, so that a kept box can
/// go into a rebuilt table.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CellSizes {
    pub(crate) size: Size<Dimension>,
    pub(crate) min_width: LengthPercentageAuto,
    pub(crate) max_width: LengthPercentageAuto,
}

/// A cell's `vertical-align`. Every value other than `top`, `middle` and
/// `bottom` aligns the cell's baseline with its row's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Align {
    Top,
    Middle,
    Bottom,
    Baseline,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Tracks {
    rows: Vec<Line<f32>>,
    /// The left and right edges of the columns.
    columns: [f32; 2],
    /// Those of each column, for a table with `<col>` or `<colgroup>`.
    each_column: Vec<[f32; 2]>,
    end: f32,
}

/// What a row, a row group or a column keeps besides its box.
#[derive(Debug)]
pub(crate) struct PartContent {
    /// Its index in the table's parts, or in those of its columns.
    pub(crate) index: usize,
    /// Where it draws its background: in the place and shape of each cell.
    pub(crate) areas: Vec<CellArea>,
}

pub(crate) type Parts = BTreeMap<NodeId, (FragmentId, CssRect)>;

#[derive(Debug)]
pub(crate) struct Part {
    pub(crate) owner: NodeId,
    pub(crate) rows: Range<usize>,
    pub(crate) is_group: bool,
    /// Whether it is a row group that is neither a header nor a footer.
    pub(crate) is_body: bool,
    /// The `height` of a group, a minimum for its rows together.
    pub(crate) height: Dimension,
}

impl Tracks {
    /// Where the rows are in the table's border box, over all columns.
    fn rect(&self, rows: &Range<usize>) -> CssRect {
        let row = |index: usize| self.rows.get(index);
        let top = row(rows.start).map_or(self.end, |row| row.start);
        let end = if rows.is_empty() {
            top
        } else {
            row(rows.end - 1).map_or(self.end, |row| row.end)
        };
        let [left, right] = self.columns;
        CssRect::new(left, top, right - left, end - top)
    }

    /// Where columns are, over all rows. Those that the table has no room for
    /// are empty and at its start.
    fn column_rect(&self, columns: &Range<usize>) -> CssRect {
        let rows = self.rect(&(0..self.rows.len()));
        let columns = columns.start..columns.end.min(self.each_column.len());
        let Some(columns) = self.each_column.get(columns).filter(|all| !all.is_empty()) else {
            let origin = rows.origin;
            return CssRect::new(origin.x, origin.y, 0.0, 0.0);
        };
        let left = columns
            .iter()
            .map(|[left, _]| *left)
            .fold(f32::MAX, f32::min);
        let right = columns
            .iter()
            .map(|[_, right]| *right)
            .fold(f32::MIN, f32::max);
        CssRect::new(left, rows.origin.y, right - left, rows.size.height)
    }
}

impl Table {
    /// The parts in the one with this index, which come right after it.
    fn parts_in(&self, index: usize) -> Range<usize> {
        let end = self.parts[index].rows.end;
        let after = &self.parts[index + 1..];
        let count = after.iter().take_while(|part| part.rows.start < end);
        index + 1..index + 1 + count.count()
    }

    /// The rows of a row, a row group or a segment of them.
    fn rows_of(&self, tree: &BoxTree<'_>, id: Id) -> Range<usize> {
        match &tree[id].content {
            Content::Part(part) => self.parts[part.index].rows.clone(),
            _ => {
                let rows = &tree[id].children;
                let [first, last] = [rows[0], rows[rows.len() - 1]];
                self.rows_of(tree, first).start..self.rows_of(tree, last).end
            }
        }
    }

    /// Places segments of rows in a box or segment that starts at `top`, and notes how
    /// far the rows reach. Tells whether any of them is new, moved or has another size.
    fn place_segments(&self, tree: &mut BoxTree<'_>, segments: &[Id], top: f32) -> bool {
        let mut changed = false;
        for &id in segments {
            if !tree.is_segment(id) {
                continue;
            }
            let rect = self.tracks.rect(&self.rows_of(tree, id));
            let inside = tree[id].children.clone();
            let inside_changed = self.place_segments(tree, &inside, rect.origin.y);
            let mut segment = Segment::default();
            let mut overflow = None;
            for &item in &inside {
                let node = &tree[item];
                let at = node.layout.location;
                let area = stacks::overflow_contribution(node);
                include(&mut overflow, area.map(|area| moved(area, at)));
                match (&node.content, area) {
                    (Content::Segment(inner), _) => segment.add(at, inner.far, inner.near),
                    (_, Some(area)) => segment.add(at, area, area),
                    _ => {}
                }
            }
            if let Content::Segment(old) = &mut tree[id].content {
                segment.ink = old.ink;
                **old = segment;
            }
            let layout = Layout {
                location: Point {
                    x: 0.0,
                    y: rect.origin.y - top,
                },
                size: Size {
                    width: rect.size.width,
                    height: rect.size.height,
                },
                scrollable_overflow_rect: finalize_overflow(overflow.unwrap_or(Rect::ZERO), false),
                ..Layout::new()
            };
            let old = tree[id].layout;
            let elsewhere = Layout {
                location: layout.location,
                ..old
            };
            if tree[id].emission.fragment.is_none() || inside_changed || elsewhere != layout {
                tree.boxes.mark_laid_out(id);
                changed = true;
            } else if old != layout {
                tree.boxes.touch(id);
                changed = true;
            }
            tree.set_unrounded_layout(id, &layout);
        }
        changed
    }

    /// The row groups with rows in them. Rows without a group are in one of
    /// their own, as in Chromium.
    fn groups(&self, resolve: impl Fn(Dimension) -> Option<f32>) -> Vec<heights::Group> {
        let open = |rows| heights::Group {
            rows,
            height: None,
            percent: None,
            is_body: true,
        };
        let mut groups = Vec::new();
        let mut next = 0;
        for part in self.parts.iter().filter(|part| part.is_group) {
            if part.rows.is_empty() {
                continue;
            }
            if next < part.rows.start {
                groups.push(open(next..part.rows.start));
            }
            next = part.rows.end;
            groups.push(heights::Group {
                rows: part.rows.clone(),
                height: resolve(part.height),
                percent: percent_of(part.height),
                is_body: part.is_body,
            });
        }
        if next < self.rows.len() {
            groups.push(open(next..self.rows.len()));
        }
        groups
    }
}

/// The share that a column wants, which a `max-width` in percent limits.
fn at_most(percent: f32, max: LengthPercentageAuto) -> f32 {
    match max.expand() {
        ExpandedLengthPercentageAuto::Percent(max) => percent.min(max),
        _ => percent,
    }
}

fn percent_of(size: Dimension) -> Option<f32> {
    match size.expand() {
        ExpandedDimension::Percent(percent) => Some(percent.max(0.0)),
        _ => None,
    }
}

/// Records the client rects of the columns, and of the rows and row groups
/// without a box of their own that are right in the box `id`: that of the table, or that of the part
/// with the index `within`. Each spans the table's columns over its rows.
pub(crate) fn record_parts(
    table: &Table,
    within: Option<usize>,
    id: FragmentId,
    border_box: CssRect,
    output: &mut Parts,
) {
    let (range, start) = match within {
        Some(part) => {
            let start = table.tracks.rect(&table.parts[part].rows).origin;
            (table.parts_in(part), start)
        }
        None => (0..table.parts.len(), CssPoint::default()),
    };
    if within.is_none() {
        for part in &table.column_parts {
            let mut rect = table.tracks.column_rect(&part.columns);
            rect.origin = rect.origin.offset(border_box.origin);
            output.insert(part.owner, (id, rect));
        }
    }
    let mut index = range.start;
    while index < range.end {
        if table
            .boxes
            .binary_search_by_key(&index, |&(part, _)| part)
            .is_ok()
        {
            index = table.parts_in(index).end;
            continue;
        }
        let part = &table.parts[index];
        let mut rect = table.tracks.rect(&part.rows);
        rect.origin.x += border_box.origin.x - start.x;
        rect.origin.y += border_box.origin.y - start.y;
        output.insert(part.owner, (id, rect));
        index += 1;
    }
}

/// The boxes of the rows and row groups that have one, in the final layout.
struct PartBoxes {
    boxes: Vec<PartBox>,
    /// For each row, the innermost box around its cells.
    of_rows: Vec<Option<usize>>,
}

struct PartBox {
    id: Id,
    rows: Range<usize>,
    around: Option<usize>,
    /// Its border box in the table's, before it moves as a relative one.
    rect: CssRect,
    overflow: Option<Rect<f32>>,
    candidates: OofCandidates,
    areas: Vec<CellArea>,
    /// Whether something in it is in another place or has another size now.
    changed: bool,
}

impl PartBoxes {
    fn new(table: &Table) -> Self {
        let mut of_rows = vec![None; table.rows.len()];
        let mut boxes: Vec<PartBox> = Vec::with_capacity(table.boxes.len());
        let mut group = None;
        for &(part, id) in &table.boxes {
            let rows = table.parts[part].rows.clone();
            let is_group = table.parts[part].is_group;
            let around =
                group.filter(|&group: &usize| !is_group && boxes[group].rows.contains(&rows.start));
            if is_group {
                group = Some(boxes.len());
            }
            of_rows[rows.clone()].fill(Some(boxes.len()));
            boxes.push(PartBox {
                id,
                rect: table.tracks.rect(&rows),
                rows,
                around,
                overflow: None,
                candidates: OofCandidates::new(),
                areas: Vec::new(),
                changed: false,
            });
        }
        Self { boxes, of_rows }
    }

    /// Where the box with this index starts in the table's.
    fn origin(&self, index: Option<usize>) -> CssPoint {
        index.map_or(CssPoint::default(), |index| self.boxes[index].rect.origin)
    }

    /// Places the boxes, those in others first, with the out-of-flow boxes
    /// that they contain. What they do not contain goes to `candidates`, and
    /// how far they reach to `overflow`. `same_tracks` says that the rows are
    /// where they were.
    fn place(
        mut self,
        tree: &mut BoxTree<'_>,
        (of, table): (Id, &Table),
        (width, rtl, same_tracks): (f32, bool, bool),
        overflow: &mut Option<Rect<f32>>,
        candidates: &mut OofCandidates,
    ) {
        let calcs = Rc::clone(&tree.calcs);
        for index in (0..self.boxes.len()).rev() {
            let start = self.origin(self.boxes[index].around);
            let part = &mut self.boxes[index];
            let (id, around, mut changed) = (part.id, part.around, part.changed);
            let part_rect = part.rect;
            let areas = std::mem::take(&mut part.areas);
            let size = Size {
                width: part.rect.size.width,
                height: part.rect.size.height,
            };
            let basis = Size {
                width: Some(width),
                height: None,
            };
            let relative = crate::relative_offset(&tree[id].style, basis, rtl, &calcs);
            let location = Point {
                x: part.rect.origin.x - start.x + relative.x,
                y: part.rect.origin.y - start.y + relative.y,
            };
            let mut output = LayoutOutput::from_sizes_and_baselines(
                size,
                finalize_overflow(part.overflow.unwrap_or(Rect::ZERO), false),
                Baselines::NONE,
            );
            output.oof_candidates = part.candidates.take();
            output.oof_positioning_area = Some(OofPositioningArea {
                size,
                offset: Point::ZERO,
            });
            taffy::compute_oof_layout(tree, id, &mut output);
            // It is placed in its segment, if it has one.
            let top = tree[id].segment.map_or(start.y, |segment| {
                let rows = table.rows_of(tree, segment);
                table.tracks.rect(&rows).origin.y
            });
            let layout = Layout {
                size,
                location: Point {
                    y: location.y + start.y - top,
                    ..location
                },
                scrollable_overflow_rect: output.scrollable_overflow_rect,
                ..Layout::new()
            };
            let moved = tree[id].layout != layout;
            tree.set_unrounded_layout(id, &layout);
            if let Content::Part(content) = &mut tree[id].content {
                changed |= content.areas != areas;
                // The rows of a group that have no box tell where they are by its.
                changed |= !same_tracks && table.parts[content.index].is_group;
                content.areas.clone_from(&areas);
            }
            if changed || moved || !tree[id].hoisted.is_empty() {
                tree.boxes.mark_stale(id);
            }
            if moved && let Some(segment) = tree[id].segment {
                tree.boxes.mark_laid_out(segment);
            }
            let reach = overflow_contribution(
                location,
                size,
                output.scrollable_overflow_rect.rect(),
                Rect::ZERO,
                tree[id].style.overflow,
                false,
            );
            let (overflow, candidates) = match around {
                Some(around) => {
                    let around = &mut self.boxes[around];
                    around.changed |= moved;
                    around.areas.extend(areas.iter().cloned().map(|mut area| {
                        area.rect.origin.x += location.x;
                        area.rect.origin.y += location.y;
                        area
                    }));
                    (&mut around.overflow, &mut around.candidates)
                }
                None => (&mut *overflow, &mut *candidates),
            };
            let is_hidden = match (&table.hidden, &tree[id].content) {
                (Some(hidden), Content::Part(part)) => hidden.hides_part(&table.parts[part.index]),
                _ => false,
            };
            if !is_hidden {
                include(overflow, reach);
            }
            output.oof_candidates.translate(location);
            candidates.append(&mut output.oof_candidates);
            if let Some(stack) = &tree[id].stack {
                let segments = stack.top.clone();
                table.place_segments(tree, &segments, part_rect.origin.y);
            }
        }
        if let Some(stack) = &tree[of].stack {
            let segments = stack.top.clone();
            table.place_segments(tree, &segments, 0.0);
        }
    }
}

fn include(overflow: &mut Option<Rect<f32>>, reach: Option<Rect<f32>>) {
    *overflow = match (*overflow, reach) {
        (Some(all), Some(reach)) => Some(all.union(reach)),
        (all, reach) => all.or(reach),
    };
}

/// A column's width constraints, merged from the cells in it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Column {
    min: f32,
    max: f32,
    percent: Option<f32>,
    /// Whether a cell in the column has a fixed width.
    fixed: bool,
    /// What a fixed layout adds to the share in percent for the cell's edges.
    edges: f32,
}

impl Column {
    /// Merges a single-column cell's constraint. A column with a fixed-width
    /// cell takes its maximum from fixed-width cells only.
    fn encompass(&mut self, cell: Column) {
        self.min = self.min.max(cell.min);
        match (self.fixed, cell.fixed) {
            (true, false) => {}
            (false, true) => {
                self.max = cell.max;
                self.fixed = true;
            }
            _ => self.max = self.max.max(cell.max),
        }
        self.max = self.max.max(self.min);
        self.percent = match (self.percent, cell.percent) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }
}

/// What the table needs from a cell's content-sized layout.
#[derive(Clone, Copy, Debug, Default)]
struct Measure {
    /// The border-box height of the content.
    content: f32,
    /// The cell's `height` as a border-box minimum.
    specified: f32,
    has_height: bool,
    /// The first baseline from the cell's top, or its content box bottom.
    baseline: f32,
    /// The cell's bottom padding and border.
    end: f32,
    /// Whether it is on the baseline of its row. An empty cell is not.
    on_baseline: bool,
}

/// What a table found out about a cell, kept with the answers that it is from. A
/// change in one cell of a long table then asks the others nothing.
#[derive(Debug, Default)]
pub(crate) struct InTable {
    constraint: Option<Column>,
    /// The height at a width, with the width that percentages are of and the way the
    /// cell aligns.
    measure: Option<([f32; 2], Align, Measure)>,
    /// Whether that is from the layout that places what is in the cell. One at
    /// another height takes the place of it, and the height is found anew.
    from_placed: bool,
}

pub(crate) fn compute(tree: &mut BoxTree<'_>, id: Id, input: LayoutInput) -> LayoutOutput {
    let Content::Table(mut table) = std::mem::replace(&mut tree[id].content, Content::Container)
    else {
        unreachable!("table layout expected")
    };
    let output = layout(tree, id, &mut table, input);
    tree[id].content = Content::Table(table);
    output
}

impl Table {
    /// The collapsed borders that the table draws, in its border box.
    pub(crate) fn borders(&self, tree: &BoxTree<'_>) -> Option<Box<[CollapsedBorder]>> {
        let borders = self.collapsed.as_ref()?;
        let groups: Vec<_> = self
            .boxes
            .iter()
            .map(|&(part, id)| (&self.parts[part], &tree[id]))
            .filter(|(part, node)| {
                part.is_group && node.style.position == taffy::Position::Relative
            })
            .collect();
        Some(borders.drawn(&self.tracks, |row| {
            let group = groups.iter().find(|(part, _)| part.rows.contains(&row));
            group.map_or(CssPoint::default(), |(part, node)| {
                let start = self.tracks.rect(&part.rows).origin;
                let at = node.layout.location;
                CssPoint {
                    x: at.x - start.x,
                    y: at.y - start.y,
                }
            })
        }))
    }
}

/// Has the boxes of a table with `border-collapse: collapse` share their
/// borders. `parts` has the styles of the rows and row groups.
pub(crate) fn collapse(tree: &mut BoxTree<'_>, id: Id, parts: &[Css]) {
    let Content::Table(mut table) = std::mem::replace(&mut tree[id].content, Content::Container)
    else {
        unreachable!("a table was built")
    };
    let boxes = cells_in(tree, id, &table);
    let styled = |id: Id| tree[id].css.as_ref().expect("the style of a table box");
    let css = boxes.iter().map(|&id| styled(id));
    let borders = collapsed::Borders::new(
        styled(id),
        (table.rows.len(), table.columns),
        &table.cells.iter().zip(css).collect::<Vec<_>>(),
        &table.parts.iter().zip(parts).collect::<Vec<_>>(),
        &table.column_parts,
    );
    let rtl = tree[id].style.direction.is_rtl();
    let mut styles = SharedStyles::default();
    share_borders(tree, id, borders.around_all(rtl), &mut styles);
    for (cell, &child) in table.cells.iter().zip(&boxes) {
        let (rows, columns) = borders.area(cell);
        let widths = borders.around(rows, columns, rtl);
        share_borders(tree, child, widths, &mut styles);
    }
    table.collapsed = Some(Box::new(borders));
    tree[id].content = Content::Table(table);
}

/// The box styles made for the cells of one table, by the one that each was made
/// from, which the entry keeps alive, and its borders. Most cells share one.
type SharedStyles = FxHashMap<(*const BoxStyle, [u32; 4]), (Rc<BoxStyle>, Rc<BoxStyle>)>;

type BoxStyle = taffy::Style<style::Atom>;

/// Lays a box out with half of the borders that it shares.
fn share_borders(tree: &mut BoxTree<'_>, id: Id, widths: Edges<f32>, styles: &mut SharedStyles) {
    let Edges {
        top,
        right,
        bottom,
        left,
    } = widths;
    let old = &tree[id].style;
    let key = (
        Rc::as_ptr(old),
        [top, right, bottom, left].map(f32::to_bits),
    );
    let (_, new) = styles.entry(key).or_insert_with(|| {
        let style = BoxStyle {
            border: Rect {
                top: LengthPercentage::length(top),
                right: LengthPercentage::length(right),
                bottom: LengthPercentage::length(bottom),
                left: LengthPercentage::length(left),
            },
            ..BoxStyle::clone(old)
        };
        (Rc::clone(old), Rc::new(style))
    });
    let new = Rc::clone(new);
    set_style(tree, id, new);
}

/// Gives a box another style to lay it out by.
pub(crate) fn set_style(tree: &mut BoxTree<'_>, id: Id, style: Rc<BoxStyle>) {
    let node = &mut tree[id];
    let scrolled = node.gutter != Edges::default();
    if scrolled || node.style.border != style.border {
        node.style = style;
        node.cache.clear();
        node.emission.stale = true;
        node.emission.outdated = true;
    }
    tree.bordered.push(id);
}

/// The boxes of a table's cells in the order of the table's list, from its own
/// box and those of its rows and row groups.
fn cells_in(tree: &BoxTree<'_>, id: Id, table: &Table) -> Vec<Id> {
    let mut cells = Vec::with_capacity(table.cells.len());
    let mut pending: Vec<Id> = tree[id].children.iter().rev().copied().collect();
    while let Some(id) = pending.pop() {
        match tree[id].content {
            Content::Part(_) => pending.extend(tree[id].children.iter().rev()),
            Content::Column(_) => {}
            _ => cells.push(id),
        }
    }
    cells
}

fn layout(tree: &mut BoxTree<'_>, id: Id, table: &mut Table, input: LayoutInput) -> LayoutOutput {
    let calcs = Rc::clone(&tree.calcs);
    let resolve = |handle, basis| calcs.resolve(handle, basis);
    let style = &tree[id].style;
    let parent = input.parent_size;
    let padding = style.padding.resolve_or_zero(parent.width, resolve);
    let border = style.border.resolve_or_zero(parent.width, resolve);
    let inset = Rect {
        left: padding.left + border.left,
        right: padding.right + border.right,
        top: padding.top + border.top,
        bottom: padding.bottom + border.bottom,
    };
    let inherent = input.sizing_mode == SizingMode::InherentSize;
    // Sizes below are border-box sizes.
    let (adjust_width, adjust_height) = match style.box_sizing {
        BoxSizing::ContentBox => (inset.left + inset.right, inset.top + inset.bottom),
        BoxSizing::BorderBox => (0.0, 0.0),
    };
    let width_of = |value: Option<f32>| value.map(|width| width + adjust_width);
    let height_of = |value: Option<f32>| value.map(|height| height + adjust_height);
    let css_width = width_of(
        inherent
            .then(|| style.size.width.maybe_resolve(parent.width, resolve))
            .flatten(),
    );
    let min_width = width_of(style.min_size.width.maybe_resolve(parent.width, resolve));
    let max_width = width_of(style.max_size.width.maybe_resolve(parent.width, resolve));
    let css_height = height_of(
        inherent
            .then(|| style.size.height.maybe_resolve(parent.height, resolve))
            .flatten(),
    );
    // One in percent counts even where there is nothing for it to be of.
    let has_height = !style.size.height.is_auto();
    let min_height = height_of(style.min_size.height.maybe_resolve(parent.height, resolve));
    let max_height = height_of(style.max_size.height.maybe_resolve(parent.height, resolve));
    let style_width = style.size.width;
    let rtl = style.direction.is_rtl();
    let overflow = style.overflow;
    let contain = style.contain;
    let spacing = table.spacing;
    let column_count = table.columns;
    let row_count = table.rows.len();
    let inline_spacing = if column_count > 0 {
        spacing.width * (column_count + 1) as f32
    } else {
        0.0
    };
    // Chromium shares a height out as if rows without cells had spacing around them, but
    // places them without.
    let row_spacing = if column_count > 0 {
        spacing.height
    } else {
        0.0
    };
    let block_spacing = if row_count > 0 && column_count > 0 {
        spacing.height * (row_count + 1) as f32
    } else {
        0.0
    };
    let children = cells_in(tree, id, table);

    // Column widths.
    let keyword = Some(style.size.width).filter(|&size| {
        [
            Dimension::min_content(),
            Dimension::max_content(),
            Dimension::fit_content(),
        ]
        .contains(&size)
    });
    let fixed_layout = table.fixed
        && (css_width.is_some() || keyword.is_some_and(|size| size != Dimension::max_content()));
    let mut columns = column_constraints(tree, table, &children, fixed_layout);
    // Shares of more than all of it are scaled down in a fixed layout. In
    // others, later columns get what the ones before them leave.
    let total: f32 = columns.iter().filter_map(|column| column.percent).sum();
    if total > 1.0 {
        let mut left = 1.0;
        for percent in columns
            .iter_mut()
            .filter_map(|column| column.percent.as_mut())
        {
            *percent = match fixed_layout {
                true => *percent / total,
                false => percent.min(left),
            };
            left -= *percent;
        }
    }
    let intrinsic = !matches!(input.available_space.width, AvailableSpace::Definite(_));
    // Chromium has the spacing around no columns when a keyword sets the width
    // or the box around is sized by its content.
    let inline_spacing = if column_count == 0 && (keyword.is_some() || intrinsic) {
        2.0 * spacing.width
    } else {
        inline_spacing
    };
    let extras = inline_spacing + inset.left + inset.right;
    let min_sum: f32 = columns.iter().map(|column| column.min).sum();
    let table_min = (min_sum + extras).max(table.least_width);
    // The share that columns want of the table does not widen what a flex or
    // grid box or a cell around it gets for its content.
    let content_max = if fixed_layout && keyword == Some(Dimension::fit_content()) {
        // The content of the first row counts for how wide the table can be.
        let mut max = 0.0;
        for (cell, &child) in table.cells.iter().zip(&children) {
            if cell.row == 0 {
                let inner = spacing.width * (cell.columns - 1) as f32;
                let set: f32 = columns[cell.column..cell.column + cell.columns]
                    .iter()
                    .map(|column| column.max)
                    .sum();
                let constraint = cell_constraint(tree, child, cell);
                max += match constraint.fixed {
                    true => set,
                    false => (constraint.max - inner).max(0.0),
                };
            }
        }
        max
    } else if keyword.is_some_and(|size| size != Dimension::fit_content())
        || (intrinsic || keyword.is_some()) && in_flex_grid_or_cell(tree, id)
    {
        columns.iter().map(|column| column.max).sum()
    } else {
        max_content(&columns)
    };
    let table_max = (content_max.max(min_sum) + extras).max(table_min);
    // As in Chromium, one with a fixed layout and a share of what is around it
    // takes all there is.
    let takes_all = table.fixed && css_width.is_none() && percent_of(style_width).is_some();
    let table_max = if takes_all { WIDEST } else { table_max };
    let css_width = css_width.or(match keyword {
        Some(size) if size == Dimension::min_content() => Some(table_min),
        Some(size) if size == Dimension::max_content() => Some(table_max),
        _ => None,
    });
    let width = input.known_dimensions.width.unwrap_or_else(|| {
        css_width
            .unwrap_or(match input.available_space.width {
                AvailableSpace::MinContent => table_min,
                AvailableSpace::MaxContent => table_max,
                AvailableSpace::Definite(available) => table_max.min(available),
            })
            .maybe_clamp(min_width, max_width)
            .max(table_min)
    });
    if input.run_mode == RunMode::ComputeSize && input.axis == RequestedAxis::Horizontal {
        return LayoutOutput::from_outer_size(Size { width, height: 0.0 });
    }
    let grid_width = width.max(table_min);
    let target = (grid_width - extras).max(0.0);
    let mut widths = if fixed_layout {
        distribute_fixed(&columns, target)
    } else {
        distribute_auto(&columns, target, true)
    };
    let hidden = table.hidden.as_deref();
    let mut lefts = Vec::with_capacity(column_count);
    if rtl {
        let mut edge = grid_width - inset.right - spacing.width;
        for width in &widths {
            lefts.push(edge - width);
            edge -= width + spacing.width;
        }
    } else {
        let mut edge = inset.left + spacing.width;
        for width in &widths {
            lefts.push(edge);
            edge += width + spacing.width;
        }
    }
    // Percentages of cells, in their padding and offsets, are of the rows.
    let row_width =
        widths.iter().sum::<f32>() + spacing.width * column_count.saturating_sub(1) as f32;
    // Chromium measures the rows with the spacing around them in it.
    let measured_width = row_width + 2.0 * spacing.width;
    let percent_padding: Vec<bool> = children
        .iter()
        .map(|&child| pads_by_percent(&tree[child].style))
        .collect();
    let span_width = |cell: &Cell, widths: &[f32]| {
        let range = cell.column..(cell.column + cell.columns).min(column_count);
        widths[range.clone()].iter().sum::<f32>()
            + spacing.width * range.len().saturating_sub(1) as f32
    };

    // Row heights from the cells' content laid out at their widths.
    let mut rows: Vec<Track> = table
        .rows
        .iter()
        .map(|row| {
            let height = row.height.maybe_resolve(None, resolve);
            let percent = percent_of(row.height);
            Track {
                height: height.unwrap_or(0.0).max(0.0),
                percent,
                sized: height.is_some() || percent.is_some(),
                starts_span: false,
            }
        })
        .collect();
    let places = input.run_mode == RunMode::PerformLayout;
    // Nothing in these cells goes by the height of the row.
    let as_measured: Vec<bool> = (table.cells.iter().zip(&children))
        .map(|(cell, &child)| {
            places && !has_height && hidden.is_none() && stays_as_measured(tree, child, cell)
        })
        .collect();
    let mut measures = Vec::with_capacity(table.cells.len());
    for (order, (cell, &child)) in table.cells.iter().zip(&children).enumerate() {
        let by_percent = percent_padding[order];
        let width = span_width(cell, &widths);
        let basis = if by_percent { measured_width } else { width };
        // The lines that a clamp shows depend on what is before them.
        let known = tree[child].cache.found.as_ref();
        let known = known.filter(|_| tree.clamp.is_none());
        let known = known.map(|known| &known.in_table);
        let known = known.filter(|known| as_measured[order] || !known.from_placed);
        if let Some((at, align, measure)) = known.and_then(|known| known.measure)
            && at == [width, basis]
            && align == cell.align
        {
            measures.push(measure);
            continue;
        }
        let output = if as_measured[order] {
            tree.compute_child_layout(child, alone(width, basis))
        } else {
            // Size-only results are cached without baselines, so cells on the
            // baseline are measured with a full layout.
            let run_mode = if cell.align == Align::Baseline {
                RunMode::PerformLayout
            } else {
                RunMode::ComputeSize
            };
            let question = LayoutInput {
                run_mode,
                ..alone(width, basis)
            };
            measure(tree, child, question)
        };
        let node = &tree[child];
        let is_empty = matches!(node.content, Content::Container) && node.children.is_empty();
        let style = &node.style;
        let padding = style.padding.resolve_or_zero(Some(basis), resolve);
        let border = style.border.resolve_or_zero(Some(basis), resolve);
        let adjustment = match style.box_sizing {
            BoxSizing::ContentBox => {
                padding.top + padding.bottom + border.top + border.bottom
                    - tree[child].gutter.bottom
            }
            BoxSizing::BorderBox => 0.0,
        };
        // Chromium leaves out `min-height` and `max-height` of cells.
        let specified = cell.size.height.maybe_resolve(None, resolve);
        let has_height = specified.is_some();
        let specified = specified.map_or(0.0, |height| (height + adjustment).max(0.0));
        let content = output.size.height;
        let end = padding.bottom + border.bottom;
        let baseline = output
            .baselines
            .first
            .map(|baseline| {
                if style.overflow.y.is_scroll_container() {
                    baseline.min(content).max(0.0)
                } else {
                    baseline
                }
            })
            .unwrap_or(content - end);
        let measure = Measure {
            content,
            specified,
            has_height,
            baseline,
            end,
            on_baseline: cell.align == Align::Baseline && !is_empty,
        };
        let known = &mut tree[child].cache.found.get_or_insert_default().in_table;
        known.measure = Some(([width, basis], cell.align, measure));
        known.from_placed = as_measured[order];
        measures.push(measure);
    }
    // Cells aligned on the baseline share their first row's baseline.
    let mut baselines: Vec<Option<f32>> = vec![None; row_count];
    for (cell, measure) in table.cells.iter().zip(&measures) {
        if measure.on_baseline {
            let baseline = &mut baselines[cell.row];
            *baseline = Some(baseline.map_or(measure.baseline, |b| b.max(measure.baseline)));
        }
    }
    let needed = |cell: &Cell, measure: &Measure| {
        let content = match (measure.on_baseline, baselines[cell.row]) {
            (true, Some(baseline)) => baseline - measure.baseline + measure.content,
            _ => measure.content,
        };
        content.max(measure.specified)
    };
    // Where only cells over more rows are on the baseline, the row reaches down to it.
    let mut hangs = baselines.clone();
    let single = table.cells.iter().zip(&measures);
    for (cell, _) in single.filter(|(cell, measure)| cell.rows == 1 && measure.on_baseline) {
        hangs[cell.row] = None;
    }
    for (cell, measure) in table.cells.iter().zip(&measures) {
        let row = &mut rows[cell.row];
        if cell.rows > 1 {
            row.starts_span = true;
            row.height = row.height.max(hangs[cell.row].unwrap_or(0.0));
            continue;
        }
        row.height = row.height.max(needed(cell, measure));
        let percent = percent_of(cell.size.height);
        row.sized |= measure.has_height || percent.is_some();
        row.percent = match (row.percent, percent) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
    }
    let mut spanning: Vec<usize> = (0..table.cells.len())
        .filter(|&index| table.cells[index].rows > 1)
        .collect();
    // A cell within the rows of another one comes before that, and any others go from the
    // top down.
    spanning.sort_by_key(|&index| {
        let cell = &table.cells[index];
        (cell.row + cell.rows, Reverse(cell.row))
    });
    for index in spanning {
        let cell = &table.cells[index];
        let range = cell.row..(cell.row + cell.rows).min(row_count);
        let measure = &measures[index];
        let height = measure.content.max(measure.specified);
        heights::hold_cell(&mut rows[range], height, spacing.height);
    }
    let groups = table.groups(|height| height.maybe_resolve(None, resolve));
    heights::hold_groups(&mut rows, &groups, spacing.height);
    let edges = inset.top + inset.bottom;
    let content_height = rows.iter().map(|row| row.height).sum::<f32>() + block_spacing + edges;
    let height = input.known_dimensions.height.unwrap_or_else(|| {
        css_height
            .unwrap_or(content_height)
            .maybe_clamp(min_height, max_height)
    });
    let height = height.max(content_height);
    let around_groups = spacing.height * (groups.len() + 1) as f32;
    heights::fill(
        &mut rows,
        &groups,
        height - edges - around_groups,
        spacing.height,
    );
    let mut heights: Vec<f32> = rows.iter().map(|row| row.height).collect();

    // A row with no baseline-aligned cell takes its baseline from the lowest
    // content box bottom among its cells.
    let mut row_baselines = baselines.clone();
    let mut occupied = vec![false; row_count];
    for (cell, measure) in table.cells.iter().zip(&measures) {
        occupied[cell.row] = true;
        if cell.rows == 1 && baselines[cell.row].is_none() {
            let bottom = heights[cell.row] - measure.end;
            let baseline = &mut row_baselines[cell.row];
            *baseline = Some(baseline.map_or(bottom, |b| b.max(bottom)));
        }
    }
    let mut size = Size { width, height };
    let mut row_width = row_width;
    let tops = if let Some(hidden) = hidden {
        let top = inset.top + row_spacing;
        let all = heights.iter().sum::<f32>() + row_spacing * row_count.max(1) as f32 + top;
        let groups = groups.iter().map(|group| group.rows.clone());
        let (tops, end) = place_tracks(&mut heights, &hidden.rows, groups, top, row_spacing);
        size.height -= (all - row_spacing - end).max(0.0);
        let start = inset.left + spacing.width;
        let columns = std::iter::once(0..column_count);
        let (starts, end) =
            place_tracks(&mut widths, &hidden.columns, columns, start, spacing.width);
        let taken = (row_width - (end - start)).max(0.0);
        // As in Chromium one that is given its width keeps it, and so do its rows, but
        // not in a grid.
        let in_grid = tree[id].parent.is_some_and(|around| {
            let around = &tree[around];
            matches!(around.content, Content::Container) && around.style.display == Display::Grid
        });
        if input.known_dimensions.width.is_none() || in_grid {
            size.width -= taken;
            row_width = end - start;
        }
        lefts = starts;
        if rtl {
            for (left, width) in lefts.iter_mut().zip(&widths) {
                *left = size.width - (*left - inset.left) - inset.right - width;
            }
        }
        tops
    } else {
        let mut edge = inset.top + row_spacing;
        let place = |height: &f32| {
            let top = edge;
            edge += height + row_spacing;
            top
        };
        heights.iter().map(place).collect()
    };
    let first_baseline = (0..row_count)
        .find(|&row| occupied[row])
        .and_then(|row| {
            let is_hidden = hidden.is_some_and(|hidden| hidden.rows[row]);
            let baseline = row_baselines[row].filter(|_| !is_hidden);
            (baseline.is_some() || is_hidden).then(|| tops[row] + baseline.unwrap_or(0.0))
        })
        .filter(|_| !contain.suppresses_baseline());
    let baselines = Baselines {
        first: first_baseline,
        // Chromium gives a table the same first and last baseline.
        last: first_baseline,
    };
    if input.run_mode == RunMode::ComputeSize {
        let mut output = LayoutOutput::from_outer_size(size);
        output.baselines = baselines;
        return output;
    }

    // Final layout: each cell fills its rows, and its content moves down by
    // the cell's alignment offset.
    let mut overflow_rect: Option<Rect<f32>> = None;
    let mut candidates = OofCandidates::new();
    let tracks = {
        let rows = tops
            .iter()
            .zip(&heights)
            .map(|(&start, height)| Line {
                start,
                end: start + height,
            })
            .collect::<Vec<_>>();
        let columns = if column_count == 0 {
            [inset.left, (size.width - inset.right).max(inset.left)]
        } else {
            let first = lefts.iter().copied().fold(f32::INFINITY, f32::min);
            let last = lefts
                .iter()
                .zip(&widths)
                .map(|(left, width)| left + width)
                .fold(f32::NEG_INFINITY, f32::max);
            [
                first,
                if hidden.is_some() {
                    first + row_width
                } else {
                    last
                },
            ]
        };
        let each_column = if table.column_parts.is_empty() {
            Vec::new()
        } else {
            let edges = lefts.iter().zip(&widths);
            edges.map(|(&left, width)| [left, left + width]).collect()
        };
        Tracks {
            each_column,
            end: rows.last().map_or(inset.top, |row| row.end),
            rows,
            columns,
        }
    };
    let same_tracks = table.tracks == tracks;
    table.tracks = tracks;
    if let Some(borders) = &mut table.collapsed {
        borders.place(&lefts, &widths, rtl);
    }
    let mut parts = PartBoxes::new(table);
    for (order, ((cell, measure), &child)) in
        table.cells.iter().zip(&measures).zip(&children).enumerate()
    {
        let mut width = span_width(cell, &widths);
        let rows = cell.row..(cell.row + cell.rows).min(row_count);
        let mut height = heights[rows.clone()].iter().sum::<f32>()
            + spacing.height * rows.len().saturating_sub(1) as f32;
        let mut is_hidden = false;
        if let Some(hidden) = &table.hidden {
            // It goes from the start of its first track to the end of its last.
            let [first, last] = match rtl {
                false => [
                    cell.column,
                    (cell.column + cell.columns).min(column_count) - 1,
                ],
                true => [
                    (cell.column + cell.columns).min(column_count) - 1,
                    cell.column,
                ],
            };
            width = lefts[last] + widths[last] - lefts[first];
            height = match hidden.rows[cell.row] {
                true => 0.0,
                false => tops[rows.end - 1] + heights[rows.end - 1] - tops[cell.row],
            };
            is_hidden = hidden.hides(cell);
        }
        if tree[child].in_hidden_track != is_hidden {
            tree[child].in_hidden_track = is_hidden;
            tree.boxes.mark_stale(child);
        }
        let last_column = (cell.column + cell.columns).min(column_count) - 1;
        let x = if rtl {
            lefts[last_column]
        } else {
            lefts[cell.column]
        };
        let y = tops[cell.row];
        let size = Size { width, height };
        let by_percent = percent_padding[order];
        let basis = if by_percent { row_width } else { width };
        let style = &tree[child].style;
        let padding = style.padding.resolve_or_zero(Some(basis), resolve);
        let border = style.border.resolve_or_zero(Some(basis), resolve);
        // Percentages in a cell resolve against a height set on it, or on the
        // table where the cell is taller than its content, as in Chromium.
        let definite = has_height && height > measure.content + 0.01
            || cell.size.height.maybe_resolve(None, resolve).is_some();
        let question = if as_measured[order] {
            alone(width, basis)
        } else {
            LayoutInput {
                known_dimensions: size.map(Some),
                known_dimensions_are_definite: Size {
                    width: true,
                    height: definite,
                },
                parent_size: Size {
                    width: Some(basis),
                    height: Some(height),
                },
                available_space: size.map(AvailableSpace::Definite),
                ..alone(width, basis)
            }
        };
        let mut output = tree.compute_child_layout(child, question);
        let mut measure = *measure;
        if by_percent {
            let style = &tree[child].style;
            let measured = style.padding.resolve_or_zero(Some(measured_width), resolve);
            measure.content -= measured.vertical_axis_sum() - padding.vertical_axis_sum();
            measure.baseline -= measured.top - padding.top;
            measure.end -= measured.bottom - padding.bottom;
        }
        let content = if definite {
            filled_height(tree, child, &measure, size, basis)
        } else {
            measure.content
        };
        let offset = match cell.align {
            Align::Top => 0.0,
            // Chromium halves the free space in 1/64 px layout units.
            Align::Middle => ((height - content) * 32.0).floor().max(0.0) / 64.0,
            Align::Bottom => (height - content).max(0.0),
            Align::Baseline => row_baselines[cell.row]
                .map_or(0.0, |baseline| (baseline - measure.baseline).max(0.0)),
        };
        let before = tree[child].content_offset;
        if before != 0.0 && before != offset {
            // Going back from the offset before would round what is in the cell twice.
            let measured = tree[child].cache.measured;
            tree[child].cache.full = None;
            output = tree.compute_child_layout(child, question);
            tree[child].cache.measured |= measured;
        }
        shift_content(tree, child, offset);
        let style = &tree[child].style;
        let relative = crate::relative_offset(
            style,
            Size {
                width: Some(row_width),
                height: None,
            },
            rtl,
            &calcs,
        );
        let part = parts.of_rows[cell.row];
        let start = parts.origin(part);
        let location = Point {
            x: x - start.x + relative.x,
            y: y - start.y + relative.y,
        };
        let scrollbar = |overflow: Overflow| {
            if overflow == Overflow::Scroll {
                style.scrollbar_width
            } else {
                0.0
            }
        };
        let scrollbar_size = Size {
            width: scrollbar(style.overflow.y),
            height: scrollbar(style.overflow.x),
        };
        let cell_overflow = style.overflow;
        let cell_contain = style.contain;
        let content_overflow = if offset == 0.0 || tree[child].hoisted.is_empty() {
            shift_overflow(output.scrollable_overflow_rect, offset)
        } else {
            shifted_overflow(tree, child, border)
        };
        let layout = Layout {
            order: order as u32,
            location,
            size,
            scrollable_overflow_rect: content_overflow,
            scrollbar_size,
            padding,
            border,
            margin: Rect::ZERO,
        };
        let old = tree[child].layout;
        let moved = old != layout;
        if old.size != layout.size
            || old.scrollable_overflow_rect != layout.scrollable_overflow_rect
        {
            // Its row can have another height without a new layout of the cell.
            tree.boxes.mark_laid_out(child);
        }
        tree.set_unrounded_layout(child, &layout);
        let shift = |baseline: Option<f32>| baseline.map(|baseline| baseline + offset);
        tree[child].baselines = Baselines {
            first: shift(output.baselines.first),
            last: shift(output.baselines.last),
        };
        let (overflow, candidates) = match part {
            Some(part) => {
                let part = &mut parts.boxes[part];
                part.changed |= moved;
                let mut area = CssRect::new(location.x, location.y, width, height);
                if table.collapsed.is_some() {
                    area = crate::fragments::inset(area, crate::fragments::edges(border));
                }
                part.areas.extend(
                    tree[child]
                        .css
                        .as_ref()
                        .and_then(|css| cell_area(area, css)),
                );
                (&mut part.overflow, &mut part.candidates)
            }
            None => (&mut overflow_rect, &mut candidates),
        };
        let mut bubbled = output.oof_candidates.take();
        if !bubbled.is_empty() {
            bubbled.translate(Point {
                x: location.x,
                y: location.y + offset,
            });
            candidates.append(&mut bubbled);
        }
        let reach = overflow_contribution(
            location,
            size,
            content_overflow.rect(),
            border,
            cell_overflow,
            cell_contain.contains_scrollable_overflow(),
        );
        // A hidden row still scrolls what is in it, but nothing around does.
        if !is_hidden || part.is_some() && width > 0.0 {
            include(overflow, reach);
        }
    }
    let place = (row_width, rtl, same_tracks);
    parts.place(
        tree,
        (id, table),
        place,
        &mut overflow_rect,
        &mut candidates,
    );
    place_columns(tree, id, table, &children);
    // Cells are placed in the border-box frame; overflow is relative to the
    // padding box.
    let overflow_rect = overflow_rect.map_or(Rect::ZERO, |rect| Rect {
        left: rect.left - border.left,
        right: rect.right - border.left,
        top: rect.top - border.top,
        bottom: rect.bottom - border.top,
    });
    let is_scroll_container = overflow.x.is_scroll_container() || overflow.y.is_scroll_container();
    let mut output = LayoutOutput::from_sizes_and_baselines(
        size,
        finalize_overflow(overflow_rect, is_scroll_container),
        baselines,
    );
    output.oof_candidates = candidates;
    output.oof_positioning_area = Some(OofPositioningArea {
        size: Size {
            width: (size.width - border.left - border.right).max(0.0),
            height: (size.height - border.top - border.bottom).max(0.0),
        },
        offset: Point {
            x: border.left,
            y: border.top,
        },
    });
    output
}

/// The question for the layout of a cell at a width, as high as its content is.
fn alone(width: f32, basis: f32) -> LayoutInput {
    LayoutInput {
        run_mode: RunMode::PerformLayout,
        sizing_mode: SizingMode::InherentSize,
        axis: RequestedAxis::Both,
        known_dimensions: Size {
            width: Some(width),
            height: None,
        },
        known_dimensions_are_definite: Size {
            width: true,
            height: false,
        },
        parent_size: Size {
            width: Some(basis),
            height: None,
        },
        available_space: Size {
            width: AvailableSpace::Definite(width),
            height: AvailableSpace::MaxContent,
        },
        vertical_margins_are_collapsible: Line::FALSE,
    }
}

/// Whether what is in a cell is in the same place however high its row is, but for
/// how the cell aligns it. The layout that measures the cell then is the one that
/// places what is in it.
fn stays_as_measured(tree: &BoxTree<'_>, id: Id, cell: &Cell) -> bool {
    let node = &tree[id];
    let style = &node.style;
    let visible = Overflow::Visible;
    tree.clamp.is_none()
        && cell.size.height.is_auto()
        && matches!(node.content, Content::Container)
        && matches!(style.display, Display::Block | Display::FlowRoot)
        && style.align_content.keyword == taffy::style::AlignContentKeyword::Normal
        && (style.overflow.x, style.overflow.y) == (visible, visible)
        && style.contain == taffy::Contain::NONE
        && node.hoisted.is_empty()
        && node.limits.is_none()
        && node.legend.is_none()
        && !pads_by_percent(style)
        && !node
            .children
            .iter()
            .any(|&child| tree[child].escapes.goes_by_height())
}

/// The size of a cell and its baselines. Those come from a full layout, which the
/// one that places the cell replaces, so the cell keeps it for the next time.
fn measure(tree: &mut BoxTree<'_>, cell: Id, input: LayoutInput) -> LayoutOutput {
    let known = tree[cell].cache.measured_before(&input);
    if let Some(known) = known.filter(|_| tree.clamp.is_none()) {
        return known.clone();
    }
    if input.run_mode != RunMode::PerformLayout {
        return tree.compute_child_layout(cell, input);
    }
    let around = std::mem::replace(&mut tree.measuring, true);
    let output = tree.compute_child_layout(cell, input);
    tree.measuring = around;
    tree[cell].cache.keep_measured();
    output
}

/// Places the boxes of the columns, with the cells that start in each. As in
/// Chromium they draw their backgrounds in all of such a cell.
fn place_columns(tree: &mut BoxTree<'_>, id: Id, table: &Table, cells: &[Id]) {
    for index in 0..tree[id].children.len() {
        let column = tree[id].children[index];
        let Content::Column(content) = &tree[column].content else {
            break;
        };
        let columns = &table.column_parts[content.index].columns;
        let rect = table.tracks.column_rect(columns);
        let areas = table.cells.iter().zip(cells);
        let areas = areas.filter(|(cell, _)| columns.contains(&cell.column));
        let areas = areas.filter_map(|(_, &cell)| {
            let layout = tree[cell].layout;
            let mut area = CssRect::new(
                layout.location.x - rect.origin.x,
                layout.location.y - rect.origin.y,
                layout.size.width,
                layout.size.height,
            );
            let mut parent = tree[cell].parent;
            while let Some(part) = parent.filter(|&part| part != id) {
                area.origin.x += tree[part].layout.location.x;
                area.origin.y += tree[part].layout.location.y;
                parent = tree.boxes.layout_parent(part);
            }
            if table.collapsed.is_some() {
                area = crate::fragments::inset(area, crate::fragments::edges(layout.border));
            }
            cell_area(area, tree[cell].css.as_ref()?)
        });
        let areas = areas.collect();
        tree.set_unrounded_layout(
            column,
            &Layout {
                location: Point {
                    x: rect.origin.x,
                    y: rect.origin.y,
                },
                size: Size {
                    width: rect.size.width,
                    height: rect.size.height,
                },
                ..Layout::new()
            },
        );
        if let Content::Column(content) = &mut tree[column].content {
            content.areas = areas;
        }
        tree.boxes.mark_stale(column);
    }
}

/// Whether a table is in a flex or grid box or a cell, at any depth. Its width
/// can depend on that, so `Update::check_tables` looks for changes.
pub(crate) fn in_flex_grid_or_cell(tree: &BoxTree<'_>, id: Id) -> bool {
    std::iter::successors(tree[id].parent, |&around| tree[around].parent).any(|around| {
        let around = &tree[around];
        let display = around.style.display;
        // The content of a table is taken out while it is laid out.
        around.cell.is_some()
            || matches!(display, taffy::Display::Flex | taffy::Display::Grid)
                && !matches!(around.content, Content::Captioned)
    })
}

/// Merges the cells' width contributions into column constraints. Fixed
/// table layout takes the columns from the first row's cell widths alone.
fn column_constraints(
    tree: &mut BoxTree<'_>,
    table: &Table,
    children: &[Id],
    fixed_layout: bool,
) -> Vec<Column> {
    let calcs = Rc::clone(&tree.calcs);
    let resolve = |handle, basis| calcs.resolve(handle, basis);
    let mut columns = vec![Column::default(); table.columns];
    for (column, sizes) in columns.iter_mut().zip(&table.column_sizes) {
        let min = sizes.min_width.maybe_resolve(None, resolve);
        let min = min.unwrap_or(0.0).max(0.0);
        let (width, percent) = match sizes.width.expand() {
            ExpandedDimension::Percent(percent) => (None, Some(percent)),
            _ => (sizes.width.maybe_resolve(None, resolve), None),
        };
        // A table with a fixed layout is no narrower than those.
        let min = if fixed_layout {
            min.max(width.unwrap_or(0.0))
        } else {
            min
        };
        *column = Column {
            min,
            max: width.unwrap_or(0.0).max(min),
            percent,
            fixed: width.is_some(),
            edges: 0.0,
        };
    }
    if fixed_layout {
        let from_columns: Vec<bool> = columns
            .iter()
            .map(|column| column.fixed || column.percent.is_some())
            .collect();
        for (cell, &child) in table.cells.iter().zip(children) {
            if cell.row != 0 {
                continue;
            }
            let span = cell.columns.min(table.columns - cell.column);
            let edges = horizontal_edges(tree, child);
            let column = match cell.size.width.expand() {
                ExpandedDimension::Percent(percent) => Column {
                    percent: Some(at_most(percent, cell.max_width) / span as f32),
                    edges: if span == 1 {
                        edges.adjustment.max(0.0)
                    } else {
                        0.0
                    },
                    ..Column::default()
                },
                _ => match cell.size.width.maybe_resolve(None, resolve) {
                    Some(width) => {
                        let most = cell.max_width.maybe_resolve(None, resolve);
                        let width = (width.maybe_min(most) + edges.adjustment).max(edges.sum);
                        let inner = table.spacing.width * (span - 1) as f32;
                        let width = (width - inner).max(0.0) / span as f32;
                        Column {
                            min: width,
                            max: width,
                            percent: None,
                            fixed: true,
                            edges: 0.0,
                        }
                    }
                    None => Column::default(),
                },
            };
            // The widths of `<col>` win over those of cells.
            for index in cell.column..cell.column + span {
                if !from_columns[index] {
                    columns[index] = column;
                } else if let Some(percent) = columns[index].percent
                    && column.percent > Some(percent)
                {
                    // Of two shares the larger one counts.
                    columns[index] = column;
                }
            }
        }
        return columns;
    }
    let mut order: Vec<usize> = (0..table.cells.len()).collect();
    order.sort_by_key(|&index| {
        let cell = &table.cells[index];
        (cell.span, if cell.span > 1 { cell.column } else { 0 })
    });
    for index in order {
        let cell = &table.cells[index];
        let constraint = cell_constraint(tree, children[index], cell);
        let count = cell.columns.min(table.columns - cell.column);
        let spanned = &mut columns[cell.column..cell.column + count];
        match spanned {
            [column] if cell.span == 1 => column.encompass(constraint),
            _ => hold_span(spanned, constraint, table.spacing.width),
        }
    }
    columns
}

/// Makes columns wide enough for a cell across them, as Chromium does. The cell
/// gives them no fixed width, but first what they leave of its share in percent.
fn hold_span(columns: &mut [Column], cell: Column, spacing: f32) {
    let percent = |column: &Column| column.percent;
    let left = cell.percent.unwrap_or(0.0) - columns.iter().filter_map(percent).sum::<f32>();
    if left > 0.0 {
        let open = || columns.iter().filter(|column| column.percent.is_none());
        let count = open().count() as f32;
        let total: f32 = open().map(|column| column.max).sum();
        let share = |max: f32| {
            if total > 0.0 {
                max / total
            } else {
                1.0 / count
            }
        };
        for column in columns.iter_mut() {
            column.percent = column.percent.or(Some(left * share(column.max)));
        }
    }
    let inner = spacing * columns.len().saturating_sub(1) as f32;
    let share = |columns: &[Column], width: f32, grows_fixed| {
        distribute_auto(columns, (width - inner).max(0.0), grows_fixed)
    };
    let mins = share(columns, cell.min, true);
    for (column, min) in columns.iter_mut().zip(mins) {
        column.min = column.min.max(min);
        column.max = column.max.max(column.min);
    }
    let maxes = share(columns, cell.max, cell.fixed);
    for (column, max) in columns.iter_mut().zip(maxes) {
        column.max = column.max.max(max);
    }
}

struct HorizontalEdges {
    /// Horizontal padding and border.
    sum: f32,
    /// What a content-box width adds to become a border-box width.
    adjustment: f32,
}

/// A cell's horizontal padding and border for intrinsic sizing, where
/// percentages have no basis.
fn horizontal_edges(tree: &BoxTree<'_>, child: Id) -> HorizontalEdges {
    let style = &tree[child].style;
    let resolve = |handle, basis| tree.calcs.resolve(handle, basis);
    let padding = style.padding.resolve_or_zero(None, resolve);
    let border = style.border.resolve_or_zero(None, resolve);
    let sum = padding.left + padding.right + border.left + border.right;
    HorizontalEdges {
        sum,
        adjustment: match style.box_sizing {
            BoxSizing::ContentBox => sum - tree[child].gutter.left - tree[child].gutter.right,
            BoxSizing::BorderBox => 0.0,
        },
    }
}

/// A cell's minimum and maximum border-box widths: its min- and
/// max-content widths, raised by `min-width`, with a fixed `width` as the
/// maximum instead of the max-content width.
fn cell_constraint(tree: &mut BoxTree<'_>, child: Id, cell: &Cell) -> Column {
    let known = tree[child].cache.found.as_ref();
    if let Some(known) = known.and_then(|known| known.in_table.constraint) {
        return known;
    }
    let mut measure = |available| {
        tree.compute_child_layout(
            child,
            LayoutInput {
                run_mode: RunMode::ComputeSize,
                sizing_mode: SizingMode::InherentSize,
                axis: RequestedAxis::Horizontal,
                known_dimensions: Size::NONE,
                known_dimensions_are_definite: Size {
                    width: true,
                    height: true,
                },
                parent_size: Size::NONE,
                available_space: Size {
                    width: available,
                    height: AvailableSpace::MaxContent,
                },
                vertical_margins_are_collapsible: Line::FALSE,
            },
        )
        .size
        .width
    };
    let content_min = measure(AvailableSpace::MinContent);
    let content_max = measure(AvailableSpace::MaxContent);
    let calcs = Rc::clone(&tree.calcs);
    let resolve = |handle, basis| calcs.resolve(handle, basis);
    let edges = horizontal_edges(tree, child);
    let border_box = |width: f32| (width + edges.adjustment).max(edges.sum);
    let css_min = cell.min_width.maybe_resolve(None, resolve).map(border_box);
    let css_max = cell.max_width.maybe_resolve(None, resolve).map(border_box);
    let (width, percent) = match cell.size.width.expand() {
        ExpandedDimension::Percent(percent) => (None, Some(at_most(percent, cell.max_width))),
        _ => (
            cell.size.width.maybe_resolve(None, resolve).map(border_box),
            None,
        ),
    };
    let mut min = content_min.max(css_min.unwrap_or(0.0)).max(edges.sum);
    let mut max = width.unwrap_or(content_max).max(min);
    if let Some(css_max) = css_max {
        // `max-width` also holds for the content, but not against `min-width`.
        min = min.min(css_max).max(css_min.unwrap_or(0.0)).max(edges.sum);
        max = max.min(css_max).max(min);
    }
    let constraint = Column {
        min,
        max,
        percent,
        fixed: width.is_some(),
        edges: 0.0,
    };
    let known = &mut tree[child].cache.found.get_or_insert_default().in_table;
    known.constraint = Some(constraint);
    constraint
}

/// The width that Chromium gives a table that no width is enough for.
const WIDEST: f32 = 1_000_000.0;

/// The columns' max-content width, widened so that percentage columns get
/// their share of it.
fn max_content(columns: &[Column]) -> f32 {
    let mut total: f32 = columns.iter().map(|column| column.max).sum();
    let percent = columns
        .iter()
        .filter_map(|column| column.percent)
        .sum::<f32>()
        .min(1.0);
    if percent > 0.0 {
        for column in columns {
            if let Some(share) = column.percent.filter(|share| *share > 0.0) {
                total = total.max(column.max / share);
            }
        }
        // A column for which others leave no share is like one without.
        let has_share = |column: &Column| match column.percent {
            Some(share) => share > 0.0 || percent < 1.0,
            None => false,
        };
        let rest: f32 = columns
            .iter()
            .filter(|column| !has_share(column))
            .map(|column| column.max)
            .sum();
        // Without a share left for the rest, no width is enough.
        total = total.max(if percent < 1.0 {
            rest / (1.0 - percent)
        } else if rest > 0.0 {
            WIDEST
        } else {
            0.0
        });
    }
    total
}

/// Fixed table layout: fixed and percentage columns take their widths and
/// automatic columns share what remains, or else fixed ones, or else all.
fn distribute_fixed(columns: &[Column], target: f32) -> Vec<f32> {
    let share_of = |column: &Column| Some(column.percent? * target + column.edges);
    let shares: f32 = columns.iter().filter_map(share_of).sum();
    let others = columns.iter().filter(|column| column.percent.is_none());
    // Shares get no more than what fixed widths leave.
    let left = (target - others.map(|column| column.max).sum::<f32>()).max(0.0);
    let scale = if shares > left { left / shares } else { 1.0 };
    let width = |column: &Column| share_of(column).map_or(column.max, |share| share * scale);
    let mut widths: Vec<f32> = columns.iter().map(width).collect();
    let excess = target - widths.iter().sum::<f32>();
    let automatic: Vec<f32> = columns
        .iter()
        .map(|column| f32::from(u8::from(!column.fixed && column.percent.is_none())))
        .collect();
    if automatic.iter().any(|weight| *weight > 0.0) {
        share(&mut widths, &automatic, excess);
    } else {
        let any_fixed = columns.iter().any(|column| column.percent.is_none());
        let weights: Vec<f32> = widths
            .iter()
            .zip(columns)
            .map(|(&width, column)| {
                if any_fixed && column.percent.is_some() {
                    0.0
                } else {
                    width
                }
            })
            .collect();
        share(&mut widths, &weights, excess);
    }
    widths
}

/// Automatic table layout (CSS Tables 3 § 3.9.3): the used widths
/// interpolate between the min-content, percentage, specified and
/// max-content guesses, and width beyond the max-content guess goes to
/// automatic columns first. Then fixed columns get it, if they may.
fn distribute_auto(columns: &[Column], target: f32, grows_fixed: bool) -> Vec<f32> {
    let percent = |column: &Column| {
        column
            .percent
            .map_or(column.min, |percent| column.min.max(percent * target))
    };
    let guesses: [Vec<f32>; 4] = [
        columns.iter().map(|column| column.min).collect(),
        columns.iter().map(percent).collect(),
        columns
            .iter()
            .map(|column| match (column.percent, column.fixed) {
                (Some(_), _) => percent(column),
                (None, true) => column.max,
                (None, false) => column.min,
            })
            .collect(),
        columns
            .iter()
            .map(|column| {
                if column.percent.is_some() {
                    percent(column)
                } else {
                    column.max
                }
            })
            .collect(),
    ];
    let sums = guesses.each_ref().map(|guess| guess.iter().sum::<f32>());
    if target <= sums[0] {
        return guesses[0].clone();
    }
    for step in 0..3 {
        if target <= sums[step + 1] {
            let range = sums[step + 1] - sums[step];
            let t = if range > 0.0 {
                (target - sums[step]) / range
            } else {
                1.0
            };
            return guesses[step]
                .iter()
                .zip(&guesses[step + 1])
                .map(|(low, high)| low + (high - low) * t)
                .collect();
        }
    }
    let mut widths = guesses[3].clone();
    let excess = target - sums[3];
    let automatic = |column: &Column| !column.fixed && column.percent.is_none();
    // The excess goes to automatic columns, else to fixed ones, else to
    // percentage ones, in proportion to their widths.
    let candidates: Vec<bool> = if columns.iter().any(automatic) {
        columns.iter().map(automatic).collect()
    } else if grows_fixed && columns.iter().any(|column| column.percent.is_none()) {
        columns
            .iter()
            .map(|column| column.percent.is_none())
            .collect()
    } else {
        let in_percent = |column: &Column| column.percent.is_some();
        columns.iter().map(in_percent).collect()
    };
    if !candidates.contains(&true) {
        return widths;
    }
    let weights: Vec<f32> = columns
        .iter()
        .zip(&candidates)
        .map(|(column, &candidate)| match (candidate, column.percent) {
            (false, _) => 0.0,
            (true, Some(percent)) => percent,
            (true, None) => column.max,
        })
        .collect();
    if weights.iter().any(|weight| *weight > 0.0) {
        share(&mut widths, &weights, excess);
    } else {
        let equal: Vec<f32> = candidates
            .iter()
            .map(|&candidate| f32::from(u8::from(candidate)))
            .collect();
        share(&mut widths, &equal, excess);
    }
    widths
}

/// Adds `amount` to `values` in proportion to `weights`, or equally when
/// every weight is zero. Nothing is added when `amount` is not positive.
fn share(values: &mut [f32], weights: &[f32], amount: f32) {
    if amount <= 0.0 || values.is_empty() {
        return;
    }
    let total: f32 = weights.iter().sum();
    if total > 0.0 {
        for (value, weight) in values.iter_mut().zip(weights) {
            *value += amount * weight / total;
        }
    } else {
        let each = amount / values.len() as f32;
        for value in values {
            *value += each;
        }
    }
}

fn pads_by_percent(style: &BoxStyle) -> bool {
    use taffy::style::ExpandedLengthPercentage as Expanded;
    let Rect {
        left,
        right,
        top,
        bottom,
    } = style.padding;
    [left, right, top, bottom]
        .iter()
        .any(|side| !matches!(side.expand(), Expanded::Length(_)))
}

/// The height of a laid out cell's content with the cell's own edges. It
/// differs from the measured one when a percentage of the cell is in it.
/// `width` is what percentages in its padding are of.
fn filled_height(
    tree: &BoxTree<'_>,
    cell: Id,
    measure: &Measure,
    size: Size<f32>,
    width: f32,
) -> f32 {
    let node = &tree[cell];
    let in_flow = || {
        let children = node.children.iter().map(|&child| &tree[child]);
        children.filter(|child| !child.style.position.is_out_of_flow())
    };
    if !in_flow().any(|child| child.escapes.percent) {
        return measure.content;
    }
    let resolve = |handle, basis| tree.calcs.resolve(handle, basis);
    let padding = node.style.padding.resolve_or_zero(Some(width), resolve);
    let border = node.style.border.resolve_or_zero(Some(width), resolve);
    let basis = Size {
        width: size.width - padding.left - padding.right - border.left - border.right,
        height: size.height - padding.top - padding.bottom - border.top - border.bottom,
    };
    let bottom = in_flow()
        .map(|child| {
            // Where it is without its relative offset.
            let moved = crate::relative_offset(&child.style, basis.map(Some), false, &tree.calcs);
            child.layout.location.y - moved.y
                + child.layout.size.height
                + child.layout.margin.bottom
        })
        .fold(0.0, f32::max);
    bottom - node.content_offset + measure.end
}

/// Moves a cell's content down to its alignment offset. A cached
/// final layout leaves the children where the last shift put them, so only
/// the difference from that shift applies.
pub(crate) fn shift_content(tree: &mut BoxTree<'_>, cell: Id, offset: f32) {
    let delta = offset - tree[cell].content_offset;
    tree[cell].content_offset = offset;
    if delta == 0.0 {
        return;
    }
    tree.boxes.mark_laid_out(cell);
    for index in 0..tree[cell].children.len() {
        let child = tree[cell].children[index];
        if !tree[child].style.position.is_out_of_flow() {
            tree[child].layout.location.y += delta;
            tree.anchors.note_moved(child);
        }
    }
    // Those that the cell contains go with it where they have no place of
    // their own.
    for index in 0..tree[cell].hoisted.len() {
        let child = tree[cell].hoisted[index];
        let inset = tree[child].style.inset;
        if inset.top.is_auto() && inset.bottom.is_auto() {
            tree[child].layout.location.y += delta;
            tree.anchors.note_moved(child);
        }
    }
}

/// The overflow of a cell after [`shift_content`], which leaves some of the
/// out-of-flow boxes in it where they are.
fn shifted_overflow(tree: &BoxTree<'_>, cell: Id, border: Rect<f32>) -> ScrollableOverflow {
    let node = &tree[cell];
    let in_flow = node.children.iter().filter(|&&child| {
        let child = &tree[child];
        !child.style.position.is_out_of_flow()
    });
    let mut reach = Rect::ZERO;
    for &child in in_flow.chain(&node.hoisted) {
        let child = &tree[child];
        if let Some(area) = crate::stacks::overflow_contribution(child) {
            let at = child.layout.location;
            reach = reach.union(Rect {
                left: area.left + at.x - border.left,
                right: area.right + at.x - border.left,
                top: area.top + at.y - border.top,
                bottom: area.bottom + at.y - border.top,
            });
        }
    }
    finalize_overflow(reach, false)
}

fn shift_overflow(overflow: ScrollableOverflow, offset: f32) -> ScrollableOverflow {
    let rect = overflow.rect();
    if offset == 0.0 || rect.right <= rect.left || rect.bottom <= rect.top {
        return overflow;
    }
    ScrollableOverflow::new(
        Rect {
            top: (rect.top + offset).min(0.0),
            bottom: (rect.bottom + offset).max(0.0),
            ..rect
        },
        overflow.is_reversed(),
    )
}

/// The part of the table's scrollable overflow a cell accounts for: its
/// border box and, unless it clips, its own overflow.
fn overflow_contribution(
    location: Point<f32>,
    size: Size<f32>,
    overflow: Rect<f32>,
    border: Rect<f32>,
    style: Point<Overflow>,
    contained: bool,
) -> Option<Rect<f32>> {
    let scrolls = style.x.is_scroll_container() || style.y.is_scroll_container();
    let propagates = |axis: Overflow| !scrolls && !contained && axis == Overflow::Visible;
    let (left, right) = if propagates(style.x) {
        (
            (overflow.left + border.left).min(0.0),
            size.width.max(overflow.right + border.left),
        )
    } else {
        (0.0, size.width)
    };
    let (top, bottom) = if propagates(style.y) {
        (
            (overflow.top + border.top).min(0.0),
            size.height.max(overflow.bottom + border.top),
        )
    } else {
        (0.0, size.height)
    };
    (right > 0.0 && bottom > 0.0).then_some(Rect {
        left: location.x + left,
        right: location.x + right,
        top: location.y + top,
        bottom: location.y + bottom,
    })
}

fn finalize_overflow(rect: Rect<f32>, is_scroll_container: bool) -> ScrollableOverflow {
    let (left, top) = if is_scroll_container {
        (0.0, 0.0)
    } else {
        (rect.left.min(0.0), rect.top.min(0.0))
    };
    ScrollableOverflow::new(
        Rect {
            left,
            top,
            right: rect.right.max(0.0),
            bottom: rect.bottom.max(0.0),
        },
        Point { x: false, y: false },
    )
}
