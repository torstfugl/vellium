// SPDX-License-Identifier: MIT
//! Vellium: grids that take the tracks of the grid around them.
//! <https://drafts.csswg.org/css-grid-2/#subgrids>
//!
//! The items of a subgrid count in the tracks of the outer grid as if they were
//! its own, each with what is between it and the edges of those tracks. The outer
//! grid then hands the tracks down ([`Subgrid`]), and the subgrid places its items
//! in them.
use super::track_sizing::{resolve_item_baselines, resolve_nested_item};
use super::types::{GridItem, GridTrack, NamedLineResolver, NestedItem, TrackCounts};
use super::{
    GridContainerConstants, GridSetUp, ItemPlacement, OriginZeroLine, align_columns, compute_container_constants, set_up_grid,
    size_columns,
};
use crate::geometry::{AbsoluteAxis, AbstractAxis, InBothAbsAxis, Line, Rect, Size};
use crate::style::{AvailableSpace, CheapCloneStr, LengthPercentage, MaxTrackSizingFunction, MinTrackSizingFunction,
    OriginZeroGridPlacement, Overflow};
use crate::style_helpers::{TaffyAuto, TaffyMinContent};
use crate::tree::{LayoutInput, LayoutPartialTreeExt, NodeId, RequestedAxis, RunMode, SizingMode};
use crate::util::sys::{GridTrackVec, Vec, f32_max, f32_min};
use crate::util::{MaybeMath, ResolveOrZero};
use crate::{CoreStyle, GridContainerStyle, LayoutGridContainer};
use alloc::rc::Rc;

/// What the style of a grid says about the axes in which it is a subgrid
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SubgridTemplate<S: CheapCloneStr> {
    /// The line names of its columns, if they are those of the grid around it
    pub columns: Option<SubgridLineNames<S>>,
    /// The line names of its rows, if they are those of the grid around it
    pub rows: Option<SubgridLineNames<S>>,
    /// Whether its gaps are `normal`, so that they are those of the grid around it
    pub normal_gap: Size<bool>,
    /// Whether its content is laid out on its own, also in another grid
    pub is_independent: bool,
}

/// A `<line-name-list>`, with the names of one line in each entry
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SubgridLineNames<S: CheapCloneStr> {
    /// The names before `repeat(auto-fill, ...)`, or all of them
    pub before: Vec<Vec<S>>,
    /// The names in `repeat(auto-fill, ...)`
    pub repeated: Vec<Vec<S>>,
    /// The names after that
    pub after: Vec<Vec<S>>,
}

impl<S: CheapCloneStr> SubgridLineNames<S> {
    /// The names of `line_count` lines, with the number of the line that each is for, from 1
    fn expand(&self, line_count: usize) -> impl Iterator<Item = (u32, &S)> {
        let single = self.before.len() + self.after.len();
        let repetitions = line_count.saturating_sub(single).checked_div(self.repeated.len()).unwrap_or(0);
        let repeated = core::iter::repeat_n(&self.repeated, repetitions).flatten();
        let lines = self.before.iter().chain(repeated).chain(&self.after).take(line_count);
        (1..).zip(lines).flat_map(|(line, names)| names.iter().map(move |name| (line, name)))
    }
}

impl<S: CheapCloneStr> SubgridTemplate<S> {
    /// The axes in which the grid is a subgrid
    fn axes(&self) -> InBothAbsAxis<bool> {
        let is_nested = !self.is_independent;
        InBothAbsAxis { horizontal: is_nested && self.columns.is_some(), vertical: is_nested && self.rows.is_some() }
    }
}

/// What a grid hands down to a subgrid in it. The layout of the subgrid goes by it as much
/// as by its input.
#[derive(Debug, Clone, PartialEq)]
pub struct Subgrid<S: CheapCloneStr> {
    /// The columns, if they are those of the outer grid
    columns: Option<SubgridAxis<S>>,
    /// The rows, if they are those of the outer grid
    rows: Option<SubgridAxis<S>>,
}

/// The tracks of the outer grid in one axis of a subgrid
#[derive(Debug, Clone, PartialEq)]
struct SubgridAxis<S: CheapCloneStr> {
    /// How many there are
    span: u16,
    /// The gap between them in the outer grid
    gap: f32,
    /// Where they are, once the outer grid has sized them
    tracks: Option<Vec<SubgridTrack>>,
    /// The names of the lines between them
    lines: Rc<OuterLines<S>>,
}

/// A track of a subgrid, in the coordinates of its border box
#[derive(Debug, Clone, Copy, PartialEq)]
struct SubgridTrack {
    /// The left or top edge
    start: f32,
    /// The right or bottom edge
    end: f32,
    /// How far down the baseline is that the items in the row share, also with those of the outer grid
    baseline: Option<f32>,
}

/// The names that a subgrid gets from the outer grid for its lines, which are counted from 1
#[derive(Debug, Clone, PartialEq)]
struct OuterLines<S: CheapCloneStr> {
    /// The named lines
    names: Vec<(u32, S)>,
    /// The areas of `grid-template-areas`, cut off at the edges of the subgrid
    areas: Vec<(S, Line<u32>)>,
}

impl<S: CheapCloneStr> Subgrid<S> {
    /// The tracks in an axis, if they are those of the outer grid
    fn axis(&self, axis: AbsoluteAxis) -> Option<&SubgridAxis<S>> {
        match axis {
            AbsoluteAxis::Horizontal => self.columns.as_ref(),
            AbsoluteAxis::Vertical => self.rows.as_ref(),
        }
    }

    /// How many tracks of the outer grid it has in an axis, if any
    pub(super) fn span(&self, axis: AbsoluteAxis) -> Option<u16> {
        self.axis(axis).map(|axis| axis.span)
    }

    /// Whether the outer grid has sized the tracks in an axis
    pub(super) fn is_sized(&self, axis: AbsoluteAxis) -> bool {
        self.axis(axis).is_some_and(|axis| axis.tracks.is_some())
    }

    /// Takes the sizes away that an outer grid does not go by
    pub(super) fn without_own_size<T: Copy>(&self, size: Size<Option<T>>) -> Size<Option<T>> {
        Size {
            width: size.width.filter(|_| self.columns.is_none()),
            height: size.height.filter(|_| self.rows.is_none()),
        }
    }

    /// Adds the names that the lines have here and in the outer grid
    pub(super) fn name_lines(&self, names: &mut NamedLineResolver<S>, template: &SubgridTemplate<S>) {
        for (axis, own) in [(AbsoluteAxis::Horizontal, &template.columns), (AbsoluteAxis::Vertical, &template.rows)] {
            let (Some(outer), Some(own)) = (self.axis(axis), own) else { continue };
            let areas = outer.lines.areas.iter().map(|(name, lines)| (name, *lines));
            let own = own.expand(outer.span as usize + 1);
            names.add_lines(axis, areas, own.chain(outer.lines.names.iter().map(|(line, name)| (*line, name))));
        }
    }

    /// The tracks in an axis for the track sizing algorithm, which leaves those alone that have a size
    pub(super) fn grid_tracks(
        &self,
        axis: AbsoluteAxis,
        own_gap: Option<LengthPercentage>,
        is_reversed: bool,
    ) -> Option<GridTrackVec<GridTrack>> {
        let outer = self.axis(axis)?;
        let mut tracks = GridTrackVec::with_capacity(outer.span as usize * 2 + 1);
        match &outer.tracks {
            Some(sized) => {
                let first = sized.first().map_or(0.0, |track| if is_reversed { track.end } else { track.start });
                let gutter = |offset: f32, size: f32| {
                    let mut gutter = GridTrack::gutter(LengthPercentage::length(size));
                    gutter.offset = offset;
                    gutter.base_size = size;
                    gutter
                };
                tracks.push(gutter(first, 0.0));
                for (index, track) in sized.iter().enumerate() {
                    // It can have less room than there is between it and the outer track.
                    let size = f32_max(track.end - track.start, 0.0);
                    let fixed = LengthPercentage::length(size);
                    let mut sized_track = GridTrack::new(fixed.into(), fixed.into());
                    sized_track.offset = track.start;
                    sized_track.base_size = size;
                    tracks.push(sized_track);
                    let next = sized.get(index + 1);
                    tracks.push(match (next, is_reversed) {
                        (Some(next), false) => gutter(track.end, next.start - track.end),
                        (Some(next), true) => gutter(next.end, track.start - next.end),
                        (None, false) => gutter(track.end, 0.0),
                        (None, true) => gutter(track.start, 0.0),
                    });
                }
            }
            None => {
                let gap = own_gap.unwrap_or(LengthPercentage::length(outer.gap));
                tracks.push(GridTrack::gutter(gap));
                for _ in 0..outer.span {
                    tracks.push(GridTrack::new(MinTrackSizingFunction::AUTO, MaxTrackSizingFunction::AUTO));
                    tracks.push(GridTrack::gutter(gap));
                }
            }
        }
        tracks.first_mut()?.collapse();
        tracks.last_mut()?.collapse();
        Some(tracks)
    }

    /// The gap of the outer grid in an axis
    fn gap(&self, axis: AbsoluteAxis) -> Option<f32> {
        self.axis(axis).map(|axis| axis.gap)
    }
}

/// Puts an item that reaches out of a subgrid into it, as there are no implicit tracks
fn clamp_to_span(lines: Line<OriginZeroLine>, span: u16) -> Line<OriginZeroLine> {
    let start = lines.start.0.clamp(0, span as i16 - 1);
    Line { start: OriginZeroLine(start), end: OriginZeroLine(lines.end.0.clamp(start + 1, span as i16)) }
}

/// Prepares the lines that the items of a subgrid ask for in one axis for the placement algorithm, and gives
/// back how many tracks to add at the end. There are no implicit tracks, but as in Chromium the items go by
/// those that there would be.
pub(super) fn prepare_placements(
    placements: &mut [ItemPlacement],
    axis: AbsoluteAxis,
    is_primary: bool,
    span: u16,
) -> u16 {
    let asked = |placement: &ItemPlacement, axis: AbsoluteAxis| {
        let line = placement.get(axis);
        line.is_definite().then(|| line.resolve_definite_grid_lines())
    };
    let before = placements.iter().filter_map(|placement| asked(placement, axis));
    let before = before.map(|lines| lines.start.implied_negative_implicit_tracks()).max().unwrap_or(0);
    for placement in placements {
        let is_moved = is_moved(placement, axis, is_primary);
        let prepared = match asked(placement, axis) {
            Some(lines) if is_moved => lines.map(|line| OriginZeroGridPlacement::Line(line + before)),
            Some(lines) => clamp_to_span(lines, span).map(OriginZeroGridPlacement::Line),
            None if is_primary => {
                let within = placement.get(axis).indefinite_span().min(span);
                Line { start: OriginZeroGridPlacement::Span(within), end: OriginZeroGridPlacement::Auto }
            }
            None => continue,
        };
        match axis {
            AbsoluteAxis::Horizontal => placement.horizontal = prepared,
            AbsoluteAxis::Vertical => placement.vertical = prepared,
        }
    }
    before
}

/// Whether an item keeps its lines until all items have a place. One that asks for lines in both axes does not
/// stand in the way of others when it is outside.
fn is_moved(placement: &ItemPlacement, axis: AbsoluteAxis, is_primary: bool) -> bool {
    placement.get(axis).is_definite() && (!is_primary || placement.get(axis.other_axis()).is_definite())
}

/// Takes an item back from the tracks that `prepare_placements` counted
pub(super) fn settle_placement(
    lines: Line<OriginZeroLine>,
    placement: &ItemPlacement,
    axis: AbsoluteAxis,
    is_primary: bool,
    span: u16,
    before: u16,
) -> Line<OriginZeroLine> {
    let is_moved = is_moved(placement, axis, is_primary);
    clamp_to_span(if is_moved { lines.map(|line| line - before) } else { lines }, span)
}

/// An item of a grid that is a subgrid
pub(super) struct InnerGrid<S: CheapCloneStr> {
    /// Its index among the items
    item: usize,
    /// Whether its columns run the other way
    is_reversed: bool,
    /// The names it gets for its lines, in the axes in which it is a subgrid
    lines: InBothAbsAxis<Option<Rc<OuterLines<S>>>>,
}

impl<S: CheapCloneStr> InnerGrid<S> {
    /// Whether it is a subgrid in an axis
    fn is_nested_in(&self, axis: AbstractAxis) -> bool {
        match axis {
            AbstractAxis::Inline => self.lines.horizontal.is_some(),
            AbstractAxis::Block => self.lines.vertical.is_some(),
        }
    }
}

/// The subgrids among the items of a grid, which have their places
pub(super) fn inner_grids<Tree: LayoutGridContainer>(
    tree: &Tree,
    style: &Tree::GridContainerStyle<'_>,
    around: Option<&Subgrid<Tree::CustomIdent>>,
    template: Option<&SubgridTemplate<Tree::CustomIdent>>,
    names: &NamedLineResolver<Tree::CustomIdent>,
    items: &[GridItem],
) -> Vec<InnerGrid<Tree::CustomIdent>> {
    let mut inner = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let axes = item.subgridded;
        if !axes.horizontal && !axes.vertical {
            continue;
        }
        let is_reversed = tree.get_grid_container_style(item.node).direction() != style.direction();
        let lines = |axis: AbsoluteAxis| {
            let Line { start, end } = item.placement(match axis {
                AbsoluteAxis::Horizontal => AbstractAxis::Inline,
                AbsoluteAxis::Vertical => AbstractAxis::Block,
            });
            let (start, end) = (start.0 as i32, end.0 as i32);
            let place = |line: u32| {
                let line = (line as i32 - 1).clamp(start, end);
                let is_reversed = is_reversed && axis == AbsoluteAxis::Horizontal;
                (if is_reversed { end - line } else { line - start }) as u32 + 1
            };
            let named = names.line_name_pairs(axis).iter().map(|(line, name)| (*line, name));
            // As in Chromium, the names after `subgrid` in a grid that is none count for those in it.
            let unused = template.filter(|_| around.is_none_or(|around| around.axis(axis).is_none()));
            let unused = unused.and_then(|template| match axis {
                AbsoluteAxis::Horizontal => template.columns.as_ref(),
                AbsoluteAxis::Vertical => template.rows.as_ref(),
            });
            let unused = unused.into_iter().flat_map(|names| names.expand(end.max(0) as usize + 1));
            let named = named.chain(unused).filter(|(line, _)| (start..=end).contains(&(*line as i32 - 1)));
            let mut areas: Vec<(Tree::CustomIdent, Line<u32>)> = Vec::new();
            let mut add_area = |name: &Tree::CustomIdent, from: u32, to: u32| {
                if from as i32 - 1 <= end && to as i32 > start {
                    // As in Chromium, these do not turn around with the direction as the lines do.
                    let place = |line: u32| ((line as i32 - 1).clamp(start, end) - start) as u32 + 1;
                    areas.push((name.clone(), Line { start: place(from), end: place(to) }));
                }
            };
            for area in style.grid_template_areas().into_iter().flatten() {
                match axis {
                    AbsoluteAxis::Horizontal => add_area(&area.name, area.column_start as u32, area.column_end as u32),
                    AbsoluteAxis::Vertical => add_area(&area.name, area.row_start as u32, area.row_end as u32),
                }
            }
            for (name, lines) in around.and_then(|around| around.axis(axis)).iter().flat_map(|axis| &axis.lines.areas) {
                add_area(name, lines.start, lines.end);
            }
            Rc::new(OuterLines { names: named.map(|(line, name)| (place(line), name.clone())).collect(), areas })
        };
        inner.push(InnerGrid {
            item: index,
            is_reversed,
            lines: InBothAbsAxis {
                horizontal: axes.horizontal.then(|| lines(AbsoluteAxis::Horizontal)),
                vertical: axes.vertical.then(|| lines(AbsoluteAxis::Vertical)),
            },
        });
    }
    inner
}

/// The left and right or top and bottom edge of the tracks between two lines
pub(super) fn area_between(tracks: &[GridTrack], lines: Line<u16>, is_reversed: bool) -> Line<f32> {
    let Line { start, end } = lines.map(|line| line as usize);
    // What a subgrid has at its edges can leave less than nothing.
    if is_reversed {
        let end = tracks[start].offset;
        Line { start: f32_min(tracks[lines.end as usize - 1].offset, end), end }
    } else {
        let start = tracks[start + 1].offset;
        Line { start, end: f32_max(tracks[end].offset, start) }
    }
}

/// What is between the edges of a subgrid's area and its items in one axis
struct Edges {
    /// The margin at the left or top
    margin: f32,
    /// All that is at the left or top
    before: f32,
    /// All that is at the right or bottom
    after: f32,
    /// The gap between its tracks, if that is not the one of the outer grid
    gap: Option<f32>,
}

/// Resolves the edges of a subgrid for the size of its area, where that is known
fn edges(tree: &impl LayoutGridContainer, item: &GridItem, axis: AbsoluteAxis, area: Size<Option<f32>>) -> Edges {
    let margin = item.margin.resolve_or_zero(area.width, |val, basis| tree.calc(val, basis));
    let padding = item.padding.resolve_or_zero(area.width, |val, basis| tree.calc(val, basis));
    let border = item.border.resolve_or_zero(area.width, |val, basis| tree.calc(val, basis));
    let style = tree.get_grid_container_style(item.node);
    let gutter = style.overflow().transpose().map(|overflow| match overflow {
        Overflow::Scroll => style.scrollbar_width(),
        _ => 0.0,
    });
    let is_rtl = style.direction().is_rtl();
    let inset = padding
        + border
        + Rect {
            left: if is_rtl { gutter.x } else { 0.0 },
            right: if is_rtl { 0.0 } else { gutter.x },
            top: 0.0,
            bottom: gutter.y,
        };
    let (margin, inset) = match axis {
        AbsoluteAxis::Horizontal => (margin.horizontal_components(), inset.horizontal_components()),
        AbsoluteAxis::Vertical => (margin.vertical_components(), inset.vertical_components()),
    };
    let (before, after) = (margin.start + inset.start, margin.end + inset.end);
    let has_normal_gap = tree.subgrid_template(item.node).is_some_and(|template| template.normal_gap.get_abs(axis));
    let gap = (!has_normal_gap).then(|| {
        let content = area.get_abs(axis).map(|size| f32_max(size - before - after, 0.0));
        style.gap().get_abs(axis).resolve_or_zero(content, |val, basis| tree.calc(val, basis))
    });
    Edges { margin: margin.start, before, after, gap }
}

/// The gap in an axis that a grid has before its size is known, or the one it takes from the grid around it
fn nominal_gap<Tree: LayoutGridContainer>(
    tree: &Tree,
    grid: &GridSetUp<Tree::CustomIdent>,
    axis: AbsoluteAxis,
    inner_node_size: Size<Option<f32>>,
) -> f32 {
    match (grid.own_gap.get(axis), &grid.around) {
        (Some(gap), _) => gap.resolve_or_zero(inner_node_size.get_abs(axis), |val, basis| tree.calc(val, basis)),
        (None, around) => around.as_ref().and_then(|around| around.gap(axis)).unwrap_or(0.0),
    }
}

/// Hands the tracks of a grid down to the subgrids in it, with the places of its columns and rows
/// if these have them
pub(super) fn share_tracks<Tree: LayoutGridContainer>(
    tree: &mut Tree,
    grid: &GridSetUp<Tree::CustomIdent>,
    is_placed: InBothAbsAxis<bool>,
    inner_node_size: Size<Option<f32>>,
) {
    let is_rtl = grid.direction.is_rtl();
    for inner in &grid.inner {
        let item = &grid.items[inner.item];
        let area = InBothAbsAxis {
            horizontal: is_placed.horizontal.then(|| area_between(&grid.columns, item.column_indexes, is_rtl)),
            vertical: is_placed.vertical.then(|| area_between(&grid.rows, item.row_indexes, false)),
        };
        let area_size = Size { width: area.horizontal, height: area.vertical }
            .map(|area| area.map(|area| area.end - area.start));
        let axis = |axis: AbsoluteAxis| {
            let lines = match axis {
                AbsoluteAxis::Horizontal => inner.lines.horizontal.clone(),
                AbsoluteAxis::Vertical => inner.lines.vertical.clone(),
            }?;
            let (tracks, indexes, span) = match axis {
                AbsoluteAxis::Horizontal => (&grid.columns, item.column_indexes, item.column.span()),
                AbsoluteAxis::Vertical => (&grid.rows, item.row_indexes, item.row.span()),
            };
            let is_horizontal = axis == AbsoluteAxis::Horizontal;
            let tracks = area.get(axis).map(|area| {
                let edges = edges(tree, item, axis, area_size);
                let tracks = &tracks[indexes.start as usize + 1..indexes.end as usize];
                let baselines = grid.row_baselines.iter().skip(indexes.start as usize / 2).copied();
                let baselines = baselines.filter(|_| !is_horizontal).chain(core::iter::repeat(None));
                let mut shared: Vec<SubgridTrack> = tracks
                    .iter()
                    .step_by(2)
                    .zip(baselines)
                    .map(|(track, baseline)| SubgridTrack {
                        start: track.offset,
                        end: track.offset + track.base_size,
                        baseline,
                    })
                    .collect();
                if is_horizontal && is_rtl {
                    shared.reverse();
                }
                // Half of what the gap is wider goes to each side of it.
                let mut before = edges.before;
                let origin = area.start + edges.margin;
                for index in 0..shared.len() {
                    let next = shared.get(index + 1).map(|next| next.start);
                    let track = &mut shared[index];
                    let after = next.map_or(edges.after, |next| {
                        edges.gap.map_or(0.0, |gap| (gap - (next - track.end)) / 2.0)
                    });
                    track.start += before - origin;
                    track.end -= after + origin;
                    track.baseline = track.baseline.map(|baseline| baseline - before);
                    before = after;
                }
                if is_horizontal && is_rtl != inner.is_reversed {
                    shared.reverse();
                }
                shared
            });
            let gap = nominal_gap(tree, grid, axis, inner_node_size);
            Some(SubgridAxis { span, gap, tracks, lines })
        };
        let subgrid = Subgrid { columns: axis(AbsoluteAxis::Horizontal), rows: axis(AbsoluteAxis::Vertical) };
        tree.set_subgrid(item.node, Rc::new(subgrid));
    }
}

/// The items in the subgrids of a grid that count in the size of its columns or rows. For rows, its
/// columns have their places.
pub(super) fn nested_items<Tree: LayoutGridContainer>(
    tree: &mut Tree,
    grid: &GridSetUp<Tree::CustomIdent>,
    axis: AbstractAxis,
    inner_node_size: Size<Option<f32>>,
) -> Vec<GridItem> {
    let is_inline = axis == AbstractAxis::Inline;
    let absolute = axis.as_abs_naive();
    let is_rtl = grid.direction.is_rtl();
    let outer_gap = nominal_gap(tree, grid, absolute, inner_node_size);
    let mut nested = Vec::new();
    for inner in grid.inner.iter().filter(|inner| inner.is_nested_in(axis)) {
        let item = &grid.items[inner.item];
        let width = (!is_inline).then(|| {
            let area = area_between(&grid.columns, item.column_indexes, is_rtl);
            area.end - area.start
        });
        // Percentages count for nothing before the tracks have a size.
        let edges = edges(tree, item, absolute, Size::NONE);
        let (at_start, at_end) =
            if is_inline && is_rtl { (edges.after, edges.before) } else { (edges.before, edges.after) };
        let between = edges.gap.map_or(0.0, |gap| (gap - outer_gap) / 2.0);
        let lines = item.placement(axis);
        let is_reversed = is_inline && inner.is_reversed;
        let (counts, tracks) = match axis {
            AbstractAxis::Inline => (grid.column_counts, &grid.columns),
            AbstractAxis::Block => (grid.row_counts, &grid.rows),
        };
        let mut add = |mut item: GridItem, place: Line<OriginZeroLine>, nesting: NestedItem| {
            item.set_nested(axis, place.map(|line| line + lines.start), nesting);
            resolve_nested_item(&mut item, axis, counts, tracks);
            nested.push(item);
        };
        let line = |line: i16| OriginZeroLine(line);
        let span = lines.span() as i16;
        for (item, mut nesting) in items_of_subgrid(tree, item, axis, width) {
            let mut place = item.placement(axis);
            if is_reversed {
                place = Line { start: line(span - place.end.0), end: line(span - place.start.0) };
                nesting.extra = Line { start: nesting.extra.end, end: nesting.extra.start };
                nesting.edge = nesting.edge.map(|edge| Line { start: edge.end, end: edge.start });
            }
            let sides = nesting.edge.unwrap_or(Line::TRUE);
            if sides.start {
                nesting.extra.start += if place.start.0 == 0 { at_start } else { between };
            }
            if sides.end {
                nesting.extra.end += if place.end.0 == span { at_end } else { between };
            }
            add(item, place, nesting);
        }
        // Its margin, border and padding count also where no item is beside them.
        let mut add_edge = |start: i16, edge: Line<bool>| {
            let extra =
                Line { start: if edge.start { at_start } else { 0.0 }, end: if edge.end { at_end } else { 0.0 } };
            let nesting = NestedItem { extra, other_size: None, edge: Some(edge) };
            add(item.clone(), Line { start: line(start), end: line(start + 1) }, nesting);
        };
        if span == 1 {
            add_edge(0, Line::TRUE);
        } else {
            add_edge(0, Line { start: true, end: false });
            add_edge(span - 1, Line { start: false, end: true });
        }
    }
    nested
}

/// The items of a subgrid, and those of the subgrids in it, that count in the tracks of the grid around it
fn items_of_subgrid<Tree: LayoutGridContainer>(
    tree: &mut Tree,
    item: &GridItem,
    axis: AbstractAxis,
    area_width: Option<f32>,
) -> Vec<(GridItem, NestedItem)> {
    let node = item.node;
    let area = Size { width: area_width, height: None };
    let mut known = Size::NONE;
    if let Some(area_width) = area_width {
        known.width = item.known_dimensions(tree, area).width.or_else(|| {
            let margin = item.margin.resolve_or_zero(area.width, |val, basis| tree.calc(val, basis));
            let available = f32_max(area_width - margin.horizontal_axis_sum(), 0.0);
            let available = Size { width: AvailableSpace::Definite(available), height: AvailableSpace::MaxContent };
            let mode = SizingMode::InherentSize;
            Some(tree.measure_child_size(node, known, area, available, mode, AbsoluteAxis::Horizontal, Line::FALSE))
        });
    }
    let input = LayoutInput {
        run_mode: RunMode::ComputeSize,
        sizing_mode: SizingMode::InherentSize,
        axis: RequestedAxis::Both,
        known_dimensions: known,
        known_dimensions_are_definite: Size { width: true, height: true },
        parent_size: area,
        available_space: known.map(|size| size.map_or(AvailableSpace::MaxContent, AvailableSpace::Definite)),
        vertical_margins_are_collapsible: Line::FALSE,
    };
    let around = tree.subgrid(node);
    let style = tree.get_grid_container_style(node);
    let constants = compute_container_constants(tree, &style, input, around.as_deref(), tree.scrollbars_in_border(node));
    let mut grid = set_up_grid(tree, node, &style, &constants, around);
    drop(style);
    let mut inner_node_size = constants.inner_node_size;
    let mut nested = if axis == AbstractAxis::Inline {
        share_tracks(tree, &grid, InBothAbsAxis { horizontal: false, vertical: false }, inner_node_size);
        nested_items(tree, &grid, axis, inner_node_size)
    } else {
        size_columns(tree, &mut grid, &constants, inner_node_size, false, true);
        inner_node_size.width = Some(place_columns(&mut grid, &constants));
        share_tracks(tree, &grid, InBothAbsAxis { horizontal: true, vertical: false }, inner_node_size);
        nested_items(tree, &grid, axis, inner_node_size)
    };
    let is_rtl = grid.direction.is_rtl();
    let own = grid.items.iter().filter(|item| !item.is_subgridded(axis)).map(|item| {
        let other_size = match axis {
            AbstractAxis::Inline => {
                let estimate = |track: &GridTrack, basis| {
                    track.max_track_sizing_function.definite_value(basis, |val, basis| tree.calc(val, basis))
                };
                let calc = |val, basis| tree.calc(val, basis);
                item.grid_area_size(axis, &grid.columns, &grid.rows, inner_node_size, estimate, &calc).height
            }
            AbstractAxis::Block => {
                let area = area_between(&grid.columns, item.column_indexes, is_rtl);
                Some(area.end - area.start)
            }
        };
        (item.clone(), NestedItem { extra: Line { start: 0.0, end: 0.0 }, other_size, edge: None })
    });
    let mut items: Vec<_> = own.collect();
    items.extend(nested.drain(..).filter_map(|mut item| {
        let nesting = *item.nested.take()?;
        Some((item, nesting))
    }));
    items
}

/// Gives the columns of a grid their places for the subgrids in it, and gives back the width of its content box
pub(super) fn place_columns<S: CheapCloneStr>(grid: &mut GridSetUp<S>, constants: &GridContainerConstants) -> f32 {
    let inset = constants.content_box_inset.horizontal_axis_sum();
    let width = constants
        .outer_node_size
        .width
        .unwrap_or_else(|| grid.columns.iter().map(|track| track.base_size).sum::<f32>() + inset)
        .maybe_clamp(constants.min_size.width, constants.max_size.width)
        .max(constants.padding_border_size.width);
    let content = f32_max(width - inset, 0.0);
    if !grid.has_placed(AbsoluteAxis::Horizontal) {
        align_columns(constants, &mut grid.columns, width, content);
    }
    content
}

/// Aligns the baselines of the items in each row with those of the items of subgrids in it
pub(super) fn share_baselines(
    tree: &mut impl LayoutGridContainer,
    grid: &mut GridSetUp<impl CheapCloneStr>,
    nested: &mut Vec<GridItem>,
    inner_node_size: Size<Option<f32>>,
) {
    if !grid.items.iter().chain(&*nested).any(GridItem::participates_in_baseline_alignment) {
        return;
    }
    let own = grid.items.len();
    grid.items.append(nested);
    let lines = resolve_item_baselines(tree, AbstractAxis::Inline, &mut grid.items, inner_node_size, false);
    grid.row_baselines.clear();
    grid.row_baselines.resize(grid.row_counts.len(), None);
    for (line, baseline) in lines {
        grid.row_baselines[(line.0 + grid.row_counts.negative_implicit as i16) as usize] = Some(baseline);
    }
    nested.extend(grid.items.drain(own..));
}

/// Aligns the baselines of the items in rows of the outer grid as that one says
pub(super) fn follow_baselines(
    tree: &mut impl LayoutGridContainer,
    grid: &mut GridSetUp<impl CheapCloneStr>,
    inner_node_size: Size<Option<f32>>,
) {
    let Some(tracks) = grid.around.as_ref().and_then(|around| around.rows.as_ref()?.tracks.as_ref()) else {
        return;
    };
    grid.row_baselines = tracks.iter().map(|track| track.baseline).collect();
    for item in &mut grid.items {
        let Some(baseline) = grid.row_baselines[item.row.start.0 as usize] else { continue };
        if item.participates_in_baseline_alignment() {
            let own = item.measure_baseline(tree, inner_node_size);
            item.baseline_shim = f32_max(baseline - own, 0.0);
        }
    }
}

/// Sets up the tracks of a grid that asks for those of a grid around it and has none
pub(super) fn leave_tracks(tracks: &mut [GridTrack]) {
    // As in Chromium, they are narrow until they stretch, whatever `grid-auto-columns` says.
    for track in tracks.iter_mut().skip(1).step_by(2) {
        track.min_track_sizing_function = MinTrackSizingFunction::AUTO;
        track.max_track_sizing_function = MaxTrackSizingFunction::MIN_CONTENT;
        track.stretches = true;
    }
}

/// The number of tracks in an axis in which all are those of the outer grid
pub(super) fn subgrid_counts(span: u16) -> TrackCounts {
    TrackCounts::from_raw(0, span, 0)
}

/// Which axes of an item are those of a subgrid
pub(super) fn subgridded_axes(tree: &impl LayoutGridContainer, node: NodeId) -> InBothAbsAxis<bool> {
    tree.subgrid_template(node).map_or(InBothAbsAxis { horizontal: false, vertical: false }, SubgridTemplate::axes)
}
