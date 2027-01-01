// SPDX-License-Identifier: MIT
//! Inline boxes with `position: relative` that are not atomic, such as the
//! `<sup>` of most CSS resets. Lines are laid out as if they were static.
//! What is inside one then moves by its offset, and the absolute boxes in it
//! are placed against it. A static one with an effect such as `opacity` is
//! here too, since the effect is one for all that is in it. It moves nothing
//! and places nothing.
use std::{collections::BTreeMap, rc::Rc};

use parley::{InlineBoxKind, Layout as TextLayout, PositionedLayoutItem};
use style::computed_values::position::T as Position;
use taffy::{
    ContainingBlockClaims, LayoutContainingBlock, OofCandidate, OofCandidates, OofPositioningArea,
    Point, Rect, ResolveOrZero, Size,
};
use vellium_text::TextBrush;
use vellium_types::NodeId;

use crate::{
    Css, Id,
    anchored::PlacingInline,
    css::Calcs,
    inline::{Inline, collapses_spaces},
    tree::{BoxTree, Content},
};

/// Whether an inline box with this style places the absolute boxes in it.
pub(crate) fn is_relative(css: &style::properties::ComputedValues) -> bool {
    matches!(
        css.get_box().position,
        Position::Relative | Position::Sticky
    )
}

/// The element of a relative inline box, or one with an effect, with the style
/// that moves it.
#[derive(Clone, Debug)]
pub(crate) struct Mover {
    pub owner: NodeId,
    pub css: Css,
    style: Rc<taffy::Style<style::Atom>>,
}

impl PartialEq for Mover {
    fn eq(&self, other: &Self) -> bool {
        self.owner == other.owner && style::servo_arc::Arc::ptr_eq(&self.css, &other.css)
    }
}

impl Mover {
    pub fn new(owner: NodeId, css: Css, style: taffy::Style<style::Atom>) -> Self {
        Self {
            owner,
            css,
            style: Rc::new(style),
        }
    }

    /// Whether it places the absolute boxes in it, as a sticky one does as well.
    pub fn is_relative(&self) -> bool {
        is_relative(&self.css)
    }

    fn moves(&self) -> bool {
        self.css.get_box().position == Position::Relative
    }

    /// The offset in a containing block of the size `basis`.
    pub fn offset(
        &self,
        basis: Size<Option<f32>>,
        rtl: bool,
        calcs: &Calcs,
    ) -> vellium_types::Point {
        if !self.moves() {
            return vellium_types::Point::default();
        }
        let Point { x, y } = crate::relative_offset(&self.style, basis, rtl, calcs);
        vellium_types::Point { x, y }
    }

    pub fn takes_percent_of_height(&self) -> bool {
        let inset = self.style.inset;
        self.moves()
            && (crate::stacks::is_percent(inset.top) || crate::stacks::is_percent(inset.bottom))
    }

    /// The element and its level, where it makes a stacking context.
    pub fn level(&self) -> Option<(NodeId, i32)> {
        match self.css.get_position().z_index {
            style::values::computed::ZIndex::Integer(index) if self.is_relative() => {
                Some((self.owner, index))
            }
            _ => crate::paint::groups_inline(&self.css).then_some((self.owner, 0)),
        }
    }
}

/// A relative inline box in the paragraph that holds it.
#[derive(Debug)]
pub(crate) struct Relative {
    pub mover: Mover,
    /// The relative inline box around it, which comes before it.
    pub around: Option<usize>,
    /// How far it moves, with those around it.
    pub offset: vellium_types::Point,
    pub pieces: Vec<Piece>,
    /// The out-of-flow boxes it places.
    pub placed: Vec<Id>,
}

/// The content box of an inline box on one line, before it moves.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Piece {
    pub line: usize,
    /// From the left to the right border edge.
    pub x: [f32; 2],
    /// The same without the spaces that hang past the end of the line.
    pub kept: [f32; 2],
    pub y: [f32; 2],
    /// Whether the left and the right edge of the box are on this line.
    pub edges: [bool; 2],
    /// Whether only edges are. Parley can wrap between them and the text.
    pub bare: bool,
}

impl Piece {
    /// Whether it has no edges and nothing in it, so that nothing scrolls to it.
    fn is_empty(&self) -> bool {
        self.x[0] == self.x[1] && self.edges == [false; 2]
    }
}

impl Relative {
    pub fn new(mover: Mover, around: Option<usize>) -> Self {
        Self {
            mover,
            around,
            offset: Default::default(),
            pieces: Vec::new(),
            placed: Vec::new(),
        }
    }

    /// The widths of its padding and its border.
    fn edges(&self, basis: Option<f32>, calcs: &Calcs) -> [Rect<f32>; 2] {
        let resolve = |calc, basis| calcs.resolve(calc, basis);
        let style = &self.mover.style;
        [
            style.padding.resolve_or_zero(basis, resolve),
            style.border.resolve_or_zero(basis, resolve),
        ]
    }

    /// The border box around all of it, for the boxes that it is an anchor of.
    pub fn bounds(&self, basis: Option<f32>, calcs: &Calcs) -> Option<Rect<f32>> {
        let [padding, border] = self.edges(basis, calcs);
        let edges = padding + border;
        let rects = self.pieces.iter().map(|piece| Rect {
            left: self.offset.x + piece.x[0],
            right: self.offset.x + piece.x[1],
            top: self.offset.y + piece.y[0] - edges.top,
            bottom: self.offset.y + piece.y[1] + edges.bottom,
        });
        rects.reduce(Rect::union)
    }

    /// The containing block for absolute boxes: from the start of the first
    /// piece to the end of the last one, inside the borders.
    fn area(&self, basis: Option<f32>, rtl: bool, calcs: &Calcs) -> Option<OofPositioningArea> {
        let mut full = self.pieces.iter().filter(|piece| !piece.bare);
        let (first, last) = match full.next() {
            Some(first) => (first, full.next_back().unwrap_or(first)),
            None => (self.pieces.first()?, self.pieces.last()?),
        };
        let [padding, border] = self.edges(basis, calcs);
        let inner = |piece: &Piece| {
            let [left, right] = piece.edges;
            [
                piece.x[0] + if left { border.left } else { 0.0 },
                piece.x[1] - if right { border.right } else { 0.0 },
            ]
        };
        let (start, end) = if rtl { (last, first) } else { (first, last) };
        let (left, right) = (inner(start)[0], inner(end)[1]);
        let (top, bottom) = (first.y[0] - padding.top, last.y[1] + padding.bottom);
        Some(OofPositioningArea {
            size: Size {
                width: (right - left).max(0.0),
                height: (bottom - top).max(0.0),
            },
            offset: Point {
                x: self.offset.x + left,
                y: self.offset.y + top,
            },
        })
    }
}

/// What a line has of a relative inline box.
#[derive(Clone, Default)]
struct Found {
    x: Option<[f32; 2]>,
    /// The place of an out-of-flow box, for an inline box with nothing else.
    empty: Option<f32>,
    baseline: Option<f32>,
    /// The ascent and descent, once text of its own gave them.
    own: Option<[f32; 2]>,
    edges: [bool; 2],
    /// Whether it has text or a box, in it or in a box in it.
    full: bool,
}

impl Found {
    fn extend(&mut self, [start, end]: [f32; 2]) {
        let x = self.x.unwrap_or([start, end]);
        self.x = Some([x[0].min(start), x[1].max(end)]);
    }
}

impl BoxTree<'_> {
    /// Has relative inline boxes move a block-level box inside them, which
    /// then places absolute boxes in it as they would.
    pub fn move_with(&mut self, id: Id, movers: &[Mover]) {
        let node = &mut self[id];
        if *node.movers == *movers {
            return;
        }
        let is_anchor = |mover: &Mover| crate::anchored::is_noted(&mover.css);
        // A new box is noted when it is in its place.
        let is_named = !node.fresh && node.movers.iter().chain(movers).any(is_anchor);
        if is_named {
            self.anchors.forget(id, &self.boxes[id]);
        }
        let node = &mut self[id];
        node.movers = movers.into();
        node.claims = crate::css::containing_block_claims(
            node.css.as_ref().expect("a block-level box's style"),
        );
        node.claims.absolute |= movers.iter().any(Mover::is_relative);
        node.cache.clear();
        if is_named {
            self.anchors.note(id, &self.boxes[id]);
        }
        self.boxes.mark_stale(id);
    }

    /// How far the relative inline boxes around a block-level box move it.
    pub fn moved_by(&self, id: Id) -> vellium_types::Point {
        let node = &self[id];
        let mut offset = vellium_types::Point::default();
        if node.movers.is_empty() {
            return offset;
        }
        let basis = node
            .asked
            .as_ref()
            .map_or(Size::NONE, |asked| asked.input.parent_size);
        let rtl = node
            .parent
            .is_some_and(|parent| self[parent].style.direction.is_rtl());
        for mover in &node.movers {
            offset = offset.offset(mover.offset(basis, rtl, &self.calcs));
        }
        offset
    }

    /// Adds the blocks that relative inline boxes move to what `id` scrolls.
    pub fn reach_moved_children(
        &self,
        id: Id,
        basis: Option<f32>,
        output: &mut taffy::LayoutOutput,
    ) {
        if !self[id].moves_children {
            return;
        }
        let border = self[id]
            .style
            .border
            .resolve_or_zero(basis, |calc, basis| self.calcs.resolve(calc, basis));
        let mut overflow = output.scrollable_overflow_rect.rect();
        for &child in &self[id].children {
            if self[child].movers.is_empty() {
                continue;
            }
            let layout = &self[child].layout;
            let by = self.moved_by(child);
            let mut left = layout.location.x + by.x - border.left;
            let mut top = layout.location.y + by.y - border.top;
            let segments = std::iter::successors(self[child].segment, |&id| self[id].segment);
            for segment in segments {
                left += self[segment].layout.location.x;
                top += self[segment].layout.location.y;
            }
            overflow = overflow.union(Rect {
                left,
                right: left + layout.size.width,
                top,
                bottom: top + layout.size.height,
            });
        }
        output.scrollable_overflow_rect =
            taffy::ScrollableOverflow::new(overflow, output.scrollable_overflow_rect.is_reversed());
    }

    /// Finds the relative inline boxes on the lines of a paragraph.
    fn find_relatives(
        &mut self,
        id: Id,
        inline: &mut Inline,
        layout: &TextLayout<TextBrush>,
        collapsible: bool,
    ) {
        let container = self[id].owner;
        let mut found = BTreeMap::<usize, Found>::new();
        for relative in &mut inline.relatives {
            relative.pieces.clear();
        }
        let mut carried: Vec<usize> = Vec::new();
        for (index, line) in layout.lines().enumerate() {
            let metrics = line.metrics();
            // The space a soft wrap removes is not in the box.
            let start = metrics.inline_min_coord + metrics.offset;
            for relative in carried.drain(..) {
                let mut next = Some(relative);
                while let Some(relative) = next {
                    found.entry(relative).or_default().empty = Some(start);
                    next = inline.relatives[relative].around;
                }
            }
            let mut kept = [start, start + line.justified_advance()];
            if layout.is_rtl() {
                kept[0] += metrics.hanging_advance;
            } else {
                kept[1] -= metrics.hanging_advance;
            }
            let visible = if collapsible {
                kept
            } else {
                [start, start + line.justified_advance()]
            };
            for item in line.items() {
                let mut inside = None;
                let (innermost, part) = match item {
                    PositionedLayoutItem::GlyphRun(run) => {
                        let owner = inline.style_owner(run.style().brush.0, container);
                        let Some(innermost) = inline.relative_of(owner) else {
                            continue;
                        };
                        let span = run.span_metrics();
                        let left = run.offset().max(visible[0]);
                        let right = (run.offset() + run.advance()).min(visible[1]);
                        let own = inline.relatives[innermost].mover.owner == owner;
                        // The spaces where the line wraps can be far from the
                        // text before them.
                        let hangs = right <= left && run.advance() > 0.0;
                        (
                            innermost,
                            Found {
                                x: (!hangs).then_some([left, right.max(left)]),
                                empty: hangs.then_some(left.min(visible[1])),
                                baseline: Some(run.baseline()),
                                own: own.then_some([span.ascent, span.descent]),
                                full: true,
                                ..Found::default()
                            },
                        )
                    }
                    PositionedLayoutItem::InlineBox(item) => {
                        let child = Id::from(item.id as usize);
                        let Some(innermost) = inline.relative_around(child) else {
                            continue;
                        };
                        let mut part = Found::default();
                        if item.kind != InlineBoxKind::InFlow {
                            if inline.starts_next_line(&line, child) {
                                carried.push(innermost);
                                continue;
                            }
                            part.empty = Some(item.x);
                        } else {
                            let x = [item.x, item.x + item.width];
                            part.x = Some(x);
                            part.full = !matches!(self[child].content, Content::InlineEdge(_));
                            if let Content::InlineEdge(left) = self[child].content
                                && self[child].owner == inline.relatives[innermost].mover.owner
                            {
                                part.edges[usize::from(!left)] = true;
                                // Its margin is in the boxes around it only.
                                let margin = self[child].layout.margin;
                                inside = Some(if left {
                                    [x[0] + margin.left, x[1]]
                                } else {
                                    [x[0], x[1] - margin.right]
                                });
                            }
                        }
                        (innermost, part)
                    }
                };
                let mut next = Some(innermost);
                while let Some(relative) = next {
                    let found = found.entry(relative).or_default();
                    if let Some(x) = inside.take().or(part.x) {
                        found.extend(x);
                    }
                    found.empty = found.empty.or(part.empty);
                    found.full |= part.full;
                    if relative == innermost {
                        found.edges[0] |= part.edges[0];
                        found.edges[1] |= part.edges[1];
                    }
                    if relative == innermost && part.own.is_some() {
                        found.own = part.own;
                        found.baseline = part.baseline;
                    } else if found.own.is_none() {
                        found.baseline = found.baseline.or(part.baseline);
                    }
                    next = inline.relatives[relative].around;
                }
            }
            for (relative, found) in std::mem::take(&mut found) {
                let relative = &mut inline.relatives[relative];
                let Some(x) = found.x.or(found.empty.map(|x| [x, x])) else {
                    continue;
                };
                let y = if inline.text.is_empty() {
                    // Nothing on the line gives it a height.
                    [metrics.block_min_coord; 2]
                } else {
                    let [ascent, descent] = match found.own {
                        Some(own) => own,
                        None => self.strut(&relative.mover.css).extent,
                    };
                    let baseline = found.baseline.unwrap_or(metrics.baseline);
                    [baseline - ascent, baseline + descent]
                };
                relative.pieces.push(Piece {
                    line: index,
                    x,
                    kept: x.map(|x| x.max(kept[0]).min(kept[1])),
                    y,
                    edges: found.edges,
                    bare: !found.full && found.empty.is_none(),
                });
            }
        }
    }

    /// The height of an inline box with this style.
    pub fn strut(&mut self, css: &Css) -> &crate::inline::Strut {
        let key = &raw const **css;
        if !self.lines.struts.contains_key(&key) {
            let strut = self.line_of(css, None);
            self.lines.struts.insert(key, strut);
        }
        let strut = self.lines.struts.get_mut(&key).expect("one from before");
        strut.used = true;
        strut
    }

    /// The same, for a font of another size if one is given.
    pub fn line_of(&mut self, css: &Css, font_size: Option<f32>) -> crate::inline::Strut {
        const TEXT: &str = " ";
        let fonts = &mut self.fonts;
        let mut style = vellium_text::style(NodeId::NONE, css);
        style.vertical_align = parley::VerticalAlign::BASELINE;
        style.font_size = font_size.unwrap_or(style.font_size);
        let style = fonts.with_web_fonts(TEXT, style);
        let mut builder = fonts
            .layout
            .style_run_builder(&mut fonts.context, TEXT, 1.0, true);
        let style = builder.push_style(style);
        builder.push_style_run(style, ..);
        let mut layout = builder.build(TEXT);
        layout.break_all_lines(None);
        let line = layout.lines().next();
        let run = line.as_ref().and_then(|line| {
            line.items().find_map(|item| match item {
                PositionedLayoutItem::GlyphRun(run) => Some(run.span_metrics()),
                PositionedLayoutItem::InlineBox(_) => None,
            })
        });
        let extent = run.map_or([0.0; 2], |span| [span.ascent, span.descent]);
        let x_height = run.map_or(0.0, |span| span.x_height);
        let line = line.map_or([0.0; 2], |line| {
            let metrics = line.metrics();
            let over = metrics.baseline - metrics.block_min_coord;
            [over, metrics.line_height - over]
        });
        crate::inline::Strut {
            _css: css.clone(),
            extent,
            line,
            x_height,
            used: true,
        }
    }

    /// Lays out the absolute boxes that the relative inline boxes of a
    /// paragraph contain. `waiting` has the out-of-flow boxes in each one,
    /// and `rest` gets those that it does not place. Returns how far the moved
    /// inline boxes and the placed boxes reach.
    pub fn place_in_relatives(
        &mut self,
        id: Id,
        inline: &mut Inline,
        layout: &TextLayout<TextBrush>,
        mut waiting: BTreeMap<usize, Vec<OofCandidate>>,
        rest: &mut OofCandidates,
        basis: Option<f32>,
    ) -> [Rect<f32>; 2] {
        let mut reach = self.reach(id, basis);
        let mut moved = self.reach(id, basis);
        let collapsible = self[id].css.as_ref().is_some_and(collapses_spaces);
        self.find_relatives(id, inline, layout, collapsible);
        self.clear_hoisted_children(id);
        let calcs = Rc::clone(&self.calcs);
        let rtl = self[id].style.direction.is_rtl();
        if self.anchors.is_used() {
            let anchors = inline
                .relatives
                .iter()
                .filter(|relative| crate::anchored::has_anchor_name(&relative.mover.css));
            let anchors = anchors.filter_map(|relative| {
                Some((relative.mover.owner, relative.bounds(basis, &calcs)?))
            });
            self.anchors.placing = Some(PlacingInline {
                paragraph: id,
                anchors: anchors.collect(),
            });
        }
        for index in (0..inline.relatives.len()).rev() {
            let relative = &mut inline.relatives[index];
            relative.placed.clear();
            let offset = relative.offset;
            if offset != vellium_types::Point::default() {
                let [padding, border] = relative.edges(basis, &calcs);
                for piece in relative.pieces.iter().filter(|piece| !piece.is_empty()) {
                    moved.add(Rect {
                        left: offset.x + piece.kept[0],
                        right: offset.x + piece.kept[1],
                        top: offset.y + piece.y[0] - padding.top - border.top,
                        bottom: offset.y + piece.y[1] + padding.bottom + border.bottom,
                    });
                }
            }
            let Some(own) = waiting.remove(&index) else {
                continue;
            };
            if !relative.mover.is_relative() {
                match relative.around {
                    Some(around) => waiting.entry(around).or_default().extend(own),
                    None => own.into_iter().for_each(|candidate| rest.push(candidate)),
                }
                continue;
            }
            let Some(area) = relative.area(basis, rtl, &calcs) else {
                continue;
            };
            let result = taffy::compute_oof_layout_for_area(
                self,
                id,
                &own,
                area,
                relative.mover.style.direction,
                ContainingBlockClaims {
                    absolute: true,
                    fixed: false,
                },
            );
            let placed = result.scrollable_overflow_rect;
            reach.add(Rect {
                left: area.offset.x + placed.left,
                right: area.offset.x + placed.right,
                top: area.offset.y + placed.top,
                bottom: area.offset.y + placed.bottom,
            });
            self.add_hoisted_children(id, &result.hoisted);
            for &candidate in result.unclaimed.iter() {
                match relative.around {
                    Some(around) => waiting.entry(around).or_default().push(candidate),
                    None => rest.push(candidate),
                }
            }
            relative.placed = result.hoisted;
        }
        self.anchors.placing = None;
        [moved.rect, reach.rect]
    }
}
