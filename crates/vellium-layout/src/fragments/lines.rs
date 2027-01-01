// SPDX-License-Identifier: MIT
use std::{collections::BTreeMap, ops::Range, sync::Arc};

use parley::{Alignment, Glyph, InlineBoxKind, LineMetrics, PositionedLayoutItem};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use style::computed_values::direction::T as Direction;
use vellium_types::{
    NodeId, Point, Rect,
    fragment::{
        DecorationKind, DecorationSpan, DecorationStyle, Fragment, FragmentContent, FragmentId,
        FragmentKind, PositionedGlyph, PositionedRun, TextRange,
    },
    render::FontInstanceId,
};

use super::{
    Around, Emitter, Output, caret,
    glyphs::{Listed, Lister, RunGlyphs, Shown},
    highlight, simple_fragment,
};
use crate::{
    Id, decorations, editing,
    inline::{Inline, MarkedLine, collapses_spaces},
    inline_paint::{PaintedSlice, Slices, WithBlocks},
    paint,
    relative::Piece,
    text_flow::{Displaced, Flow},
    tree::{Content, Context, Emission},
};

impl Emitter<'_, '_> {
    /// Visits a paragraph and adds its fragments to those of the box around it.
    pub(super) fn visit_lines(
        &mut self,
        node: Id,
        around: Around,
        fragments: &mut Vec<FragmentId>,
    ) {
        let data = &mut self.tree[node];
        let origin = Point {
            x: around.origin.x + data.layout.location.x,
            y: around.origin.y + data.layout.location.y,
        };
        let context = Context {
            parent: around.fragment,
            containing: around.fragment,
            scroll_owner: around.scroll_owner,
            content: around.content,
            flex_or_grid_item: false,
            atomic: false,
        };
        let Content::Inline(inline) = &data.content else {
            unreachable!("a paragraph")
        };
        let old = &data.emission;
        let moved = origin != old.origin;
        let same_place =
            origin.x == old.origin.x && old.context.is_some_and(|old| old.parent == context.parent);
        let stale = old.stale || !same_place || moved && inline.edit.is_some();
        let deep = around.deep || old.touched;
        let recolored = old.recolored;
        let outdated = old.outdated || recolored;
        data.emission = Emission {
            fragment: None,
            context: Some(context),
            origin,
            pass: self.out.pass,
            ..Emission::default()
        };
        if !(stale || moved || deep) {
            fragments.extend(&inline.tops);
            return;
        }
        let content = std::mem::replace(&mut data.content, Content::Container);
        let Content::Inline(mut inline) = content else {
            unreachable!("a paragraph")
        };
        // Another width often leaves the text where it is.
        let widened = stale && same_place && !outdated && self.widen_lines(&inline);
        if stale && !widened || recolored && !self.recolor_line(node, &inline, around) {
            let old = recolored.then(|| self.inline_paints(&inline));
            let old_placed = std::mem::take(&mut inline.placed);
            (self.out.ids).retire_own(&self.fragments.nodes, &old_placed);
            inline.tops = Box::default();
            self.emit_lines(node, &mut inline, origin, around, old_placed.len());
            self.out.ids.release_own();
            if let Some(old) = old {
                self.note_inline_paints(&inline, old);
            }
        } else {
            if moved {
                for placed in &inline.placed {
                    if let Some(fragment) = self.fragments.nodes.get_mut(&placed.id) {
                        placed.apply(fragment, origin.y);
                    }
                }
                if let Some(flow) = inline.flow {
                    self.out.flows.set_origin(flow, origin);
                }
            }
            for index in 0..self.tree[node].children.len() {
                let child = self.tree[node].children[index];
                if let Some(old) = self.tree[child].emission.context {
                    self.visit(
                        child,
                        Around {
                            fragment: old.parent,
                            origin,
                            ..around
                        },
                    );
                }
            }
        }
        fragments.extend(&inline.tops);
        self.tree[node].content = Content::Inline(inline);
        self.visit_hoisted(node, origin);
    }

    /// Gives the lines of a paragraph the width they have now, if that is all
    /// that is new since their fragments were made.
    fn widen_lines(&mut self, inline: &Inline) -> bool {
        if !only_widened(inline, self.out) {
            return false;
        }
        let Some((id, layout)) = inline.flow.zip(inline.layout.as_ref()) else {
            return false;
        };
        let Some(old) = self.out.flows.get(id) else {
            return false;
        };
        for (line, id) in layout.lines().zip(&old.lines) {
            let metrics = line.metrics();
            let width = metrics.inline_max_coord - metrics.inline_min_coord;
            let old = self.fragments.nodes.get(id);
            if old.is_some_and(|old| old.border_box.size.width != width)
                && let Some(fragment) = self.fragments.nodes.get_mut(id)
            {
                fragment.border_box.size.width = width;
                fragment.scrollable_overflow = fragment.border_box;
                self.out.made.insert(id.0);
            }
        }
        self.out.flows.set_layout(id, Arc::clone(layout));
        true
    }

    fn emit_lines(
        &mut self,
        node: Id,
        inline: &mut Inline,
        place: Point,
        around: Around,
        old_placed: usize,
    ) {
        let parent = around.fragment.expect("a box around the paragraph");
        let containing_width = inline.basis.unwrap_or(0.0);
        let owner = self.tree[node].owner;
        // The text of a menu ends where its arrow begins.
        let cut = self.tree[node].parent.is_some_and(|control| {
            matches!(&self.tree[control].content, Content::Control(control) if control.has_arrow())
        });
        inline.placed_by_width |= cut;
        let Some(layout) = inline.layout.as_ref().map(Arc::clone) else {
            if inline.edit.is_some() {
                self.out.forget_field(owner);
            }
            return;
        };
        // Everything is laid out from the paragraph's top, and `put` adds
        // the top, as a later move does.
        let top = place.y;
        let origin = Point { x: place.x, y: 0.0 };
        let on_line = |line| Around {
            fragment: Some(line),
            origin: place,
            ..around
        };
        // It mostly has as many as before, or a line and two for each run.
        let runs = inline.text_runs() + 1;
        let mut placed = Vec::with_capacity(old_placed.max(runs * 2 + layout.len()));
        let mut fragments = Vec::with_capacity(layout.len());
        let text_positions = inline.text_positions();
        let edit_style = self.tree[node].css.clone();
        let focused = self.document.focused() == Some(owner)
            && text_positions.is_some()
            && self.document.control_state(owner).bits()
                & vellium_types::journal::ElementState::DISABLED.bits()
                == 0;
        let selection = text_positions
            .as_ref()
            .filter(|_| focused)
            .map_or_else(Vec::new, |positions| positions.selection(&layout));
        let preedit = text_positions
            .as_ref()
            .filter(|_| focused)
            .map_or_else(Vec::new, |positions| positions.preedit(&layout));
        let highlight =
            (!selection.is_empty()).then(|| highlight::colors(self.document, self.cascade, owner));
        if let (Some(css), Some(colors)) = (&edit_style, highlight) {
            for &(rect, _) in &selection {
                let rect = editing::place(origin, rect);
                let id = self.out.ids.next(owner, FragmentKind::Line);
                let rectangle = self.edit_fragment(
                    (id, owner),
                    parent,
                    rect,
                    colors.background,
                    colors.inactive_background,
                    css,
                );
                fragments.push(self.put(rectangle, &mut placed, top));
            }
        }
        let mut line_ids = Vec::new();
        let mut moved = Vec::new();
        for relative in &inline.relatives {
            for &child in &relative.placed {
                if self.tree[child].containing_inline.is_some() {
                    self.tree[child].containing_inline = None;
                }
            }
        }
        let mut carried = Vec::new();
        let line_count = inline.line_count(&layout);
        // The pieces of the relative inline boxes, by the line that shows them.
        let mut pieces = Vec::new();
        for (index, relative) in inline.relatives.iter().enumerate() {
            let places = relative.pieces.iter().enumerate();
            pieces.extend(places.map(|(place, piece)| (piece.line, index, place)));
        }
        pieces.sort_unstable_by_key(|&(line, index, place)| {
            (line.min(line_count.saturating_sub(1)), index, place)
        });
        let mut next_piece = 0;
        let mut with_blocks = WithBlocks::default();
        let mut strips = Vec::new();
        let lists = self.tree.lists.as_mut();
        let listed = lists.and_then(|lists| lists.take(&layout, &inline.sources));
        // They are for these lines if nothing in them is painted in its own way.
        let listed = listed.filter(|_| highlight.is_none() && !inline.has_marker());
        let mut listed = listed.map(Vec::into_iter);
        let mut lister = Lister::default();
        for (line_index, line) in layout.lines().take(line_count).enumerate() {
            let metrics = line.metrics();
            let line_box = Rect::new(
                origin.x + metrics.inline_min_coord,
                origin.y + metrics.block_min_coord,
                metrics.inline_max_coord - metrics.inline_min_coord,
                metrics.line_height,
            );
            let line_id = self.out.ids.next(owner, FragmentKind::Line);
            let mut parts = Parts::new(line_id);
            let mut slices = Slices::new(&mut with_blocks);
            let parent_kind = self.fragments.nodes[&parent].kind;
            let line_width = Inline::line_width(&line);
            let last_shown = inline.last_shown.as_deref();
            let last_shown = last_shown.filter(|(last, _)| *last == line_index);
            let marker = last_shown.map(|(_, marker)| marker).or_else(|| {
                let marker = inline.overflow_marker.as_deref();
                marker.filter(|marker| line_width > marker.width)
            });
            let aligned_start = origin.x + metrics.inline_min_coord + metrics.offset;
            inline.placed_by_width |= marker.is_some();
            let marked = marker.map(|marker| marker.on(&line, line_width, layout.is_rtl()));
            let marker_x = marked.as_ref().map(|marked| origin.x + marked.x);
            let mut decoration_extent = [aligned_start, aligned_start + line.justified_advance()];
            if layout.is_rtl() {
                decoration_extent[0] += metrics.hanging_advance;
                if let (Some(marker), Some(x)) = (marker, marker_x) {
                    decoration_extent[0] = decoration_extent[0].max(x + marker.layout.width());
                }
            } else {
                decoration_extent[1] -= metrics.hanging_advance;
                if let Some(x) = marker_x {
                    decoration_extent[1] = decoration_extent[1].min(x);
                }
            }
            // The space where the text wraps is not in an inline box.
            let mut kept = [aligned_start, aligned_start + line.justified_advance()];
            if layout.is_rtl() {
                kept[0] += metrics.hanging_advance;
            } else {
                kept[1] -= metrics.hanging_advance;
            }
            for child in std::mem::take(&mut carried) {
                let start = kept[usize::from(layout.is_rtl())];
                if let Content::InlineMark(mark) = &self.tree[child].content {
                    if !mark.empty {
                        continue;
                    }
                    let inside = self.tree[child].owner;
                    slices.inside(self.document, inside, owner, start, 0.0);
                    continue;
                }
                if let Some(ancestor) = self.around_on_line(child) {
                    slices.inside(self.document, ancestor, owner, start, 0.0);
                }
                self.visit_in_relative(child, inline, &mut parts, on_line);
            }
            // The spaces where the line wraps can be far from the text before them.
            let mut hanging = Vec::new();
            // Of inline boxes without text of their own.
            let mut strut_baselines = Vec::new();
            // What the last text on the line is in, unless a box comes after it.
            let mut last_text = None;
            let mut items = listed.is_none().then(|| line.items());
            let mut next = || match (&mut listed, &mut items) {
                (Some(listed), _) => match listed.next()? {
                    Listed::Text(place, glyphs) => {
                        let run = line.glyph_run(&place).expect("a run on this line");
                        Some((PositionedLayoutItem::GlyphRun(run), Some(glyphs)))
                    }
                    Listed::Box(item) => Some((PositionedLayoutItem::InlineBox(item), None)),
                    Listed::End => None,
                },
                (None, items) => Some((items.as_mut()?.next()?, None)),
            };
            while let Some((item, known)) = next() {
                match item {
                    PositionedLayoutItem::InlineBox(item) => {
                        let child = Id::from(item.id as usize);
                        if item.kind == InlineBoxKind::InFlow && !layout.is_rtl() {
                            last_text = None;
                        }
                        if item.kind == InlineBoxKind::OutOfFlow
                            && line_index + 1 < line_count
                            && inline.starts_next_line(&line, child)
                        {
                            carried.push(child);
                            continue;
                        }
                        let data = &self.tree[child];
                        if let Content::InlineMark(mark) = &data.content {
                            let (marked, is_empty) = (data.owner, mark.empty);
                            let baseline = self.tree.marked_baseline(child, &line);
                            strut_baselines.push((marked, origin.y + baseline));
                            if !is_empty {
                                continue;
                            }
                            let x = origin.x + item.x;
                            let x = x.max(kept[0]).min(kept[1]);
                            slices.inside(self.document, marked, owner, x, 0.0);
                        } else if let Content::InlineEdge(left) = data.content {
                            let margin = data.layout.margin;
                            let margin = if left { margin.left } else { margin.right };
                            let x = [origin.x + item.x, item.width];
                            slices.edge(self.document, data.owner, owner, x, margin, left);
                        } else {
                            // A float is in no inline box.
                            if item.kind != InlineBoxKind::CustomOutOfFlow
                                && let Some(ancestor) = self.around_on_line(child)
                            {
                                let x = origin.x + item.x;
                                slices.inside(self.document, ancestor, owner, x, item.width);
                            }
                            self.visit_in_relative(child, inline, &mut parts, on_line);
                        }
                    }
                    PositionedLayoutItem::GlyphRun(item) => {
                        let run = item.run();
                        let RunGlyphs {
                            mut glyphs,
                            selected: mut selected_glyphs,
                            ranges,
                            first_byte,
                        } = known.unwrap_or_else(|| {
                            let show = |glyph: &Glyph, bytes: &Range<usize>| {
                                let fits =
                                    |marked: &MarkedLine| marked.shows([glyph.x, glyph.advance]);
                                let is_selected = |bytes: &Range<usize>| {
                                    text_positions
                                        .as_ref()
                                        .is_some_and(|p| p.selected_at_byte(bytes.start))
                                };
                                if !marked.as_ref().is_none_or(fits) {
                                    Shown::Not
                                } else if highlight.is_some() && is_selected(bytes) {
                                    Shown::Selected
                                } else {
                                    Shown::Plain
                                }
                            };
                            lister.list(&item, &inline.sources, show)
                        });
                        for glyph in glyphs.iter_mut().chain(&mut selected_glyphs) {
                            glyph.position.x += origin.x;
                            glyph.position.y += origin.y;
                        }
                        if ranges.is_empty() {
                            continue;
                        }
                        let style_owner = inline.style_owner(item.style().brush.0, owner);
                        let text_owner = ranges.nodes().next().unwrap_or(style_owner);
                        let css = first_byte.and_then(|byte| inline.style_at(byte));
                        let font = self.fonts.of(run, css, self.tree.fonts);
                        let baseline = origin.y + item.baseline();
                        let text_box = Rect::new(
                            origin.x + item.offset(),
                            baseline - item.span_metrics().ascent,
                            item.advance(),
                            item.span_metrics().ascent + item.span_metrics().descent,
                        );
                        let mut inside = text_box;
                        // Without such a space a box can reach further than its
                        // line, before a negative margin.
                        if metrics.hanging_advance > 0.0 && css.is_some_and(collapses_spaces) {
                            let left = text_box.origin.x.max(kept[0]);
                            let right = text_box.max_x().min(kept[1]);
                            inside.origin.x = left.min(kept[1]);
                            inside.size.width = (right - left).max(0.0);
                        }
                        if first_byte.is_some_and(|byte| inline.is_letter(byte)) {
                            // It has a size of its own, and one that is a box is beside
                            // the inline boxes that its text is in.
                            if !matches!(parent_kind, FragmentKind::FirstLetter) {
                                let (x, width) = (inside.origin.x, inside.size.width);
                                slices.inside(self.document, style_owner, owner, x, width);
                                last_text = Some(style_owner);
                            }
                        } else if inside.size.width == 0.0 && text_box.size.width > 0.0 {
                            hanging.push((style_owner, inside, baseline));
                        } else {
                            slices.text(self.document, style_owner, owner, inside, baseline);
                            // At the end of a line from the right it is on the left.
                            if last_text.is_none() || !layout.is_rtl() {
                                last_text = Some(style_owner);
                            }
                        }
                        let paint = match css {
                            Some(css) => self.paints.text(css),
                            None => self.empty_paint.clone(),
                        };
                        let relative = inline.relative_of(style_owner);
                        let around = self.relative_box(&mut parts, inline, relative);
                        let offset = relative
                            .map_or(Point::default(), |index| inline.relatives[index].offset);
                        // The underline of an element stays with it where
                        // text inside it moves away.
                        let underline_shift = |node| {
                            let around = relative
                                .and_then(|_| self.relative_of_slice(inline, node, owner))
                                .map_or(0.0, |index| inline.relatives[index].offset.y);
                            around - offset.y
                        };
                        let mut decoration_spans = css.map_or_else(Box::default, |css| {
                            decorations::spans(
                                self.document,
                                match parent_kind {
                                    FragmentKind::Before
                                    | FragmentKind::After
                                    | FragmentKind::FirstLetter => Some(style_owner),
                                    FragmentKind::Marker => None,
                                    _ => self.document.flat_parent(style_owner),
                                },
                                css,
                                &item,
                                (
                                    [
                                        text_box.origin.x.max(decoration_extent[0]),
                                        text_box.max_x().min(decoration_extent[1]),
                                    ],
                                    baseline,
                                ),
                                underline_shift,
                                |band| {
                                    let glyphs = glyphs.iter().chain(&selected_glyphs);
                                    let glyphs =
                                        glyphs.map(|glyph| (glyph.glyph_id, glyph.position));
                                    self.tree.fonts.ink_within(font, glyphs, band)
                                },
                            )
                        });
                        if !preedit.is_empty() {
                            let mut spans = decoration_spans.into_vec();
                            for &(segment, _) in preedit.iter().filter(|part| part.1 == line_index)
                            {
                                let x = [
                                    text_box.origin.x.max(origin.x + segment.origin.x),
                                    text_box.max_x().min(origin.x + segment.max_x()),
                                ];
                                if x[0] < x[1] {
                                    spans.push(DecorationSpan {
                                        x,
                                        y: baseline + 1.0,
                                        thickness: 1.0,
                                        style: DecorationStyle::Solid,
                                        color: paint.art.color,
                                        kind: DecorationKind::Underline,
                                        gaps: Box::default(),
                                    });
                                }
                            }
                            decoration_spans = spans.into_boxed_slice();
                        }
                        let stroked = paint.art.text_stroke.is_some();
                        let (outlines, filled) = self.outlines(font, &glyphs, stroked);
                        let positioned = PositionedRun {
                            font,
                            scale: 1.0,
                            baseline,
                            bidi_level: u8::from(run.is_rtl()),
                            outlines,
                            filled,
                            glyphs,
                            source_ranges: ranges,
                            decoration_spans,
                        };
                        let selection_run =
                            highlight
                                .filter(|_| !selected_glyphs.is_empty())
                                .map(|colors| {
                                    let mut selection_paint = (*paint).clone();
                                    selection_paint.art.color = colors.ink;
                                    selection_paint.art.inactive_selection_color =
                                        colors.inactive_ink;
                                    let (outlines, filled) =
                                        self.outlines(font, &selected_glyphs, stroked);
                                    let run = PositionedRun {
                                        outlines,
                                        filled,
                                        glyphs: selected_glyphs,
                                        source_ranges: positioned.source_ranges.clone(),
                                        decoration_spans: Box::default(),
                                        ..positioned
                                    };
                                    (Arc::new(selection_paint), run)
                                });
                        let place = first_byte.unwrap_or_default();
                        let text_id = self.out.ids.next(text_owner, FragmentKind::Text);
                        let mut text = simple_fragment(
                            text_id,
                            text_owner,
                            FragmentKind::Text,
                            around,
                            text_box,
                            baseline,
                            paint,
                        );
                        text.content = FragmentContent::Text(Box::new([positioned]));
                        let id = self.put(shifted(text, offset), &mut placed, top);
                        parts.push(relative, place, id);
                        if let Some((paint, run)) = selection_run {
                            let text_id = self.out.ids.next(text_owner, FragmentKind::Text);
                            let mut text = simple_fragment(
                                text_id,
                                text_owner,
                                FragmentKind::Text,
                                around,
                                text_box,
                                baseline,
                                paint,
                            );
                            text.content = FragmentContent::Text(Box::new([run]));
                            let id = self.put(shifted(text, offset), &mut placed, top);
                            parts.push(relative, place, id);
                        }
                    }
                }
            }
            for (inside, space, baseline) in hanging {
                if !slices.has(inside) {
                    slices.text(self.document, inside, owner, space, baseline);
                }
            }
            // The inline box right around the `<br>` that ends the line.
            let broken_in = || {
                let end = line.text_range().end.saturating_sub(1);
                let (_, source) = inline.sources.at_byte(end)?;
                let node = source.range.node;
                let is_break = self.document.html_element(node) == Some("br");
                is_break.then(|| self.document.flat_parent(node)).flatten()
            };
            if line.break_reason() == parley::BreakReason::Explicit
                && let Some(inside) = broken_in()
                && inside != owner
                && !slices.has(inside)
            {
                let end = kept[usize::from(!layout.is_rtl())];
                slices.inside(self.document, inside, owner, end, 0.0);
            }
            if let (Some((_, marker)), Some(x)) = (last_shown, marker_x) {
                // A `<br>` counts as the last text.
                let inside = broken_in().or(last_text);
                if let Some(inside) = inside {
                    let place = [x, marker.layout.width()];
                    slices.mark(self.document, inside, owner, place);
                }
            }
            if line_index + 1 == line_count {
                // A box positioned after a final line break is alone on the
                // line past the last one painted. It still needs a fragment.
                let after = layout.lines().skip(line_count);
                let after = after.flat_map(|line| {
                    let top = line.metrics().block_min_coord;
                    line.items().map(move |item| (item, top))
                });
                for (item, top) in after {
                    if let PositionedLayoutItem::InlineBox(item) = item
                        && item.kind != InlineBoxKind::InFlow
                    {
                        let child = Id::from(item.id as usize);
                        if let Content::InlineMark(mark) = &self.tree[child].content {
                            if mark.empty {
                                let inside = self.tree[child].owner;
                                let place = [origin.x + item.x, origin.y + top];
                                slices.below(self.document, inside, owner, place);
                            }
                            continue;
                        }
                        self.visit_in_relative(child, inline, &mut parts, on_line);
                    }
                }
            }
            if let (Some(marker), Some(x)) = (marker, marker_x) {
                let baseline = origin.y + metrics.baseline;
                for part in marker.layout.lines().flat_map(|line| line.items()) {
                    let PositionedLayoutItem::GlyphRun(part) = part else {
                        continue;
                    };
                    let run = part.run();
                    let css = self.tree[node].css.clone();
                    let font = self.fonts.of(run, css.as_ref(), self.tree.fonts);
                    let paint = match self.tree[node].css.clone() {
                        Some(css) => self.paints.text(&css),
                        None => self.empty_paint.clone(),
                    };
                    let glyphs: Box<[_]> = part
                        .positioned_glyphs()
                        .map(|glyph| PositionedGlyph {
                            glyph_id: glyph.id,
                            position: Point {
                                x: x + glyph.x,
                                y: baseline + glyph.y - part.baseline(),
                            },
                            cluster: 0,
                        })
                        .collect();
                    let stroked = paint.art.text_stroke.is_some();
                    let (outlines, filled) = self.outlines(font, &glyphs, stroked);
                    let painted = PositionedRun {
                        outlines,
                        filled,
                        font,
                        scale: 1.0,
                        baseline,
                        bidi_level: u8::from(run.is_rtl()),
                        glyphs,
                        source_ranges: [TextRange {
                            node: owner,
                            start_utf16: 0,
                            end_utf16: 0,
                        }]
                        .as_slice()
                        .into(),
                        decoration_spans: Box::default(),
                    };
                    let id = self.out.ids.next(owner, FragmentKind::Text);
                    let rect = Rect::new(
                        x + part.offset(),
                        baseline - part.span_metrics().ascent,
                        part.advance(),
                        part.span_metrics().ascent + part.span_metrics().descent,
                    );
                    let mut fragment = simple_fragment(
                        id,
                        owner,
                        FragmentKind::Text,
                        line_id,
                        rect,
                        baseline,
                        paint,
                    );
                    fragment.content = FragmentContent::Text(Box::new([painted]));
                    let id = self.put(fragment, &mut placed, top);
                    parts.push(None, usize::MAX, id);
                }
            }
            // What comes after a final line break is on a line of its own that
            // is not painted, and goes with the last one.
            let last = line_index + 1 == line_count;
            while let Some(&(line, index, place)) = pieces.get(next_piece)
                && (line == line_index || last)
            {
                next_piece += 1;
                if line > line_index && !parts.relatives.contains_key(&index) {
                    continue;
                }
                // The first of them stands for the others.
                while last && pieces.get(next_piece).is_some_and(|piece| piece.1 == index) {
                    next_piece += 1;
                }
                self.relative_box(&mut parts, inline, Some(index));
                let relative = &inline.relatives[index];
                let piece = relative.pieces[place];
                let piece = Piece {
                    x: piece.x.map(|x| origin.x + x),
                    y: piece.y.map(|y| origin.y + y),
                    ..piece
                };
                slices.place(relative.mover.owner, &relative.mover.css, &piece);
            }
            inline.placed_by_width |= slices.read_width();
            let mut boxes = FxHashMap::default();
            let baseline = origin.y + metrics.baseline;
            let blank = inline.text.is_empty();
            slices.set_baselines(&strut_baselines);
            if !inline.groups.is_empty() {
                let baselines = line.group_baselines().filter_map(|(id, baseline)| {
                    let index = inline.groups.binary_search_by_key(&id, |group| group.id);
                    Some((inline.groups[index.ok()?].owner, origin.y + baseline))
                });
                slices.find_baselines(&baselines.collect::<Vec<_>>());
            }
            slices.set_heights(|css, own| {
                if blank {
                    let raised = own.map_or(0.0, |own| baseline - own);
                    return [origin.y + metrics.block_min_coord - raised; 2];
                }
                let [ascent, descent] = self.tree.strut(css).extent;
                let baseline = own.unwrap_or(baseline);
                [baseline - ascent, baseline + descent]
            });
            for slice in slices.finish(blank, containing_width, |css, ends, sizes| {
                (self.paints).slice(css, ends, sizes, self.resources, self.images)
            }) {
                if paint::spans_lines(&slice.css, &slice.style) {
                    let rtl = slice.css.get_inherited_box().direction == Direction::Rtl;
                    strips.push((slice.owner, rtl, slice.rect.size.width));
                }
                let own = inline.relative_owned_by(slice.owner);
                if let Some(relative) = own {
                    boxes.insert(relative, slice);
                    continue;
                }
                let relative = self.relative_of_slice(inline, slice.owner, owner);
                let around = self.relative_box(&mut parts, inline, relative);
                let id = self.out.ids.next(slice.owner, FragmentKind::Box);
                let offset =
                    relative.map_or(Point::default(), |index| inline.relatives[index].offset);
                let fragment = self.slice_fragment(slice, id, around, baseline);
                let id = self.put(shifted(fragment, offset), &mut placed, top);
                parts.of(relative).slices.push(id);
            }
            for (bytes, relative) in inline.moved(line.text_range()) {
                moved.push(Displaced {
                    line: line_index,
                    bytes,
                    by: inline.relatives[relative].offset,
                    fragment: parts.id(Some(relative)).unwrap_or(line_id),
                });
            }
            // Inner boxes first, since those around them list them.
            while let Some((index, part)) = parts.relatives.pop_last() {
                let Some(slice) = boxes.remove(&index) else {
                    continue;
                };
                let relative = &inline.relatives[index];
                let around = parts.id(relative.around).unwrap_or(line_id);
                let mut fragment = self.slice_fragment(slice, part.id, around, baseline);
                fragment.containing_block = Some(parent);
                let (place, children) = part.children(true);
                fragment.children = children;
                let id = self.put(shifted(fragment, relative.offset), &mut placed, top);
                parts.push(relative.around, place, id);
            }
            let mut paint = self.empty_paint.clone();
            if cut && line_width > containing_width {
                let height = line_box.size.height;
                Arc::make_mut(&mut paint).properties.clip_rect = Some(Rect::new(
                    origin.x - line_box.origin.x,
                    -height,
                    containing_width,
                    height * 3.0,
                ));
            }
            let mut fragment = simple_fragment(
                line_id,
                owner,
                FragmentKind::Line,
                parent,
                line_box,
                origin.y + metrics.baseline,
                paint,
            );
            fragment.children = parts.line.children(!inline.relatives.is_empty()).1;
            fragments.push(self.put(fragment, &mut placed, top));
            line_ids.push(line_id);
        }
        self.join_pieces(&strips, &placed);
        placed.shrink_to_fit();
        inline.placed = placed;
        inline.tops = fragments.into_boxed_slice();
        let origin = Point {
            x: origin.x,
            y: top,
        };
        let generated = matches!(
            self.fragments.nodes[&parent].kind,
            FragmentKind::Before | FragmentKind::After | FragmentKind::Marker
        );
        if text_positions.is_none()
            && !generated
            && let Some((text, sources)) = inline.shared_sources()
        {
            let collapsible = edit_style
                .as_ref()
                .map(|css| inline.collapsible(css))
                .unwrap_or_default();
            // Keep the paragraph for text range and caret queries.
            inline.flow = Some(self.out.flows.insert(
                inline.flow,
                Flow {
                    inline: node,
                    fragment: parent,
                    origin,
                    lines: line_ids.into_boxed_slice(),
                    moved: moved.into(),
                    layout,
                    text,
                    sources,
                    collapsible,
                },
            ));
            return;
        }
        if let Some(positions) = text_positions {
            let field = editing::Field {
                fragment: parent,
                origin,
                positions,
                layout,
                font: edit_style
                    .as_ref()
                    .and_then(|css| self.tree.fonts.empty_line_caret(css)),
                room: self.tree[node].layout.size.width,
                single_line: self.document.html_element(owner) != Some("textarea"),
            };
            self.out.forget_field(owner);
            if focused
                && selection.is_empty()
                && let Some(css) = &edit_style
            {
                let caret = field.active_caret();
                let id = self.edit_rectangle(owner, parent, caret, caret::color(css), None, css);
                // The whole field is made again when it moves.
                inline.placed.push(Placed::fixed(id));
                let mut tops = std::mem::take(&mut inline.tops).into_vec();
                tops.push(id);
                inline.tops = tops.into_boxed_slice();
                self.out.field_caret = Some(vellium_types::fragment::InsertionCaret {
                    fragment: id,
                    host: owner,
                    focus: (owner, field.positions.focus()),
                    upstream: field.positions.upstream(),
                    edit_revision: 0,
                });
            }
            self.out.editing.insert(owner, field);
        }
    }

    /// The element around a box on a line. A marker belongs to the list item
    /// around the line, and generated content to its own element.
    fn around_on_line(&self, child: Id) -> Option<NodeId> {
        let data = &self.tree[child];
        match data.kind {
            FragmentKind::Marker => None,
            FragmentKind::Before | FragmentKind::After | FragmentKind::FirstLetter => {
                Some(data.owner)
            }
            // One around loose parts of a table belongs to the element that they are in.
            _ if data.anonymous => Some(data.owner),
            _ => self.document.flat_parent(data.owner),
        }
    }

    /// Visits a box on a line and adds it to the relative inline box it is in.
    fn visit_in_relative(
        &mut self,
        child: Id,
        inline: &Inline,
        parts: &mut Parts,
        on_line: impl Fn(FragmentId) -> Around,
    ) {
        let relative = inline.relative_around(child);
        let around = self.relative_box(parts, inline, relative);
        let id = self.visit(child, on_line(around));
        parts.push(relative, inline.place_of(child), id);
    }

    /// The fragment that holds what a line has of a relative inline box, or
    /// the line's own.
    fn relative_box(
        &mut self,
        parts: &mut Parts,
        inline: &Inline,
        relative: Option<usize>,
    ) -> FragmentId {
        let Some(index) = relative else {
            return parts.line.id;
        };
        if let Some(id) = parts.id(relative) {
            return id;
        }
        let relative = &inline.relatives[index];
        self.relative_box(parts, inline, relative.around);
        let id = self.out.ids.next(relative.mover.owner, FragmentKind::Box);
        parts.relatives.insert(index, Part::new(id));
        for &child in &relative.placed {
            // The first of its fragments stands for all of them.
            self.tree[child].containing_inline.get_or_insert(id);
        }
        id
    }

    /// The outlines of glyphs that are stroked or too large for bitmaps, and
    /// whether to fill them.
    fn outlines(
        &self,
        font: FontInstanceId,
        glyphs: &[PositionedGlyph],
        stroked: bool,
    ) -> (Option<vellium_text::Outlines>, bool) {
        let ids = || glyphs.iter().map(|glyph| glyph.glyph_id);
        let fonts = &self.tree.fonts;
        if let Some(outlines) = fonts.filled(font, ids()) {
            return (Some(outlines), true);
        }
        let outlines = || ids().map(|id| fonts.outline(font, id)).collect();
        (stroked.then(outlines), false)
    }

    /// The innermost relative inline box around an inline element.
    fn relative_of_slice(
        &self,
        inline: &Inline,
        owner: NodeId,
        container: NodeId,
    ) -> Option<usize> {
        if inline.relatives.is_empty() {
            return None;
        }
        std::iter::successors(Some(owner), |&node| self.document.flat_parent(node))
            .take_while(|&node| node != container)
            .find_map(|node| inline.relative_owned_by(node))
    }

    fn slice_fragment(
        &mut self,
        slice: PaintedSlice,
        id: FragmentId,
        parent: FragmentId,
        baseline: f32,
    ) -> Fragment {
        let mut fragment = simple_fragment(
            id,
            slice.owner,
            FragmentKind::Box,
            parent,
            slice.rect,
            baseline,
            slice.style,
        );
        fragment.padding = slice.padding;
        fragment.border = slice.border;
        fragment
    }

    /// Tells the pieces of an inline box on several lines where they are in all
    /// of it. `strips` has the owner of each piece, whether that goes from
    /// the right to the left, and the width of the piece.
    fn join_pieces(&mut self, strips: &[(NodeId, bool, f32)], placed: &[Placed]) {
        #[derive(Default)]
        struct Pieces {
            rtl: bool,
            widths: Vec<f32>,
            ids: Vec<FragmentId>,
        }
        let mut owners = FxHashMap::<NodeId, Pieces>::default();
        for &(owner, rtl, width) in strips {
            let pieces = owners.entry(owner).or_default();
            pieces.rtl = rtl;
            pieces.widths.push(width);
        }
        owners.retain(|_, pieces| pieces.widths.len() > 1);
        if owners.is_empty() {
            return;
        }
        for placed in placed {
            let fragment = &self.fragments.nodes[&placed.id];
            if fragment.kind == FragmentKind::Box
                && let Some(pieces) = owners.get_mut(&fragment.owner)
            {
                pieces.ids.push(placed.id);
            }
        }
        for Pieces { rtl, widths, ids } in owners.into_values() {
            let total: f32 = widths.iter().sum();
            let mut before = 0.0;
            for (id, width) in ids.into_iter().zip(widths) {
                let start = if rtl { total - before - width } else { before };
                before += width;
                let strip = Some([start, total]);
                if self.fragments.nodes[&id].style.box_paint.strip != strip {
                    let fragment = self.fragments.nodes.get_mut(&id).expect("a placed piece");
                    Arc::make_mut(&mut fragment.style).box_paint.strip = strip;
                }
            }
        }
    }

    /// Adds a fragment laid out from the paragraph's top to the tree.
    fn put(&mut self, mut fragment: Fragment, placed: &mut Vec<Placed>, top: f32) -> FragmentId {
        let place = Placed::of(&fragment);
        place.apply(&mut fragment, top);
        placed.push(place);
        let id = fragment.id;
        // The empty inline boxes in a long paragraph mostly stay as they are
        // when it is made again.
        let same = fragment.kind == FragmentKind::Box
            && fragment.border_box.size.width == 0.0
            && fragment.children.is_empty()
            && self
                .fragments
                .nodes
                .get(&id)
                .is_some_and(|old| is_same_slice(old, &fragment));
        if !same {
            self.insert(fragment);
        }
        id
    }
}

/// Whether all in a paragraph is where it was when its fragments were made, on
/// lines of another width.
pub(super) fn only_widened(inline: &Inline, out: &Output) -> bool {
    // What the selection added to the fragments goes when they are made again.
    let flow = inline.flow.filter(|&id| !out.marks.painted.holds(id));
    let old = flow.and_then(|id| out.flows.get(id));
    let Some((old, layout)) = old.zip(inline.layout.as_ref()) else {
        return false;
    };
    inline.edit.is_none()
        && !inline.has_marker()
        && !inline.placed_by_width
        // Their offsets can be parts of the size of the block.
        && inline.relatives.is_empty()
        && !matches!(layout.alignment(), None | Some(Alignment::Justify))
        && layout.alignment() == old.layout.alignment()
        && layout.len() == old.layout.len()
        && old.lines.len() == inline.line_count(layout)
        && (old.layout.lines().zip(layout.lines())).all(|(old, new)| {
            let metrics = LineMetrics {
                inline_max_coord: old.metrics().inline_max_coord,
                ..*new.metrics()
            };
            old.text_range() == new.text_range()
                && old.break_reason() == new.break_reason()
                && *old.metrics() == metrics
                // `text-align-last` can justify the last line alone.
                && old.justified_advance() == new.justified_advance()
        })
}

/// The fragments of a line and of the relative inline boxes on it.
struct Parts {
    line: Part,
    relatives: BTreeMap<usize, Part>,
}

/// A fragment that is being made, with its children.
struct Part {
    id: FragmentId,
    /// The inline boxes painted below the rest.
    slices: SmallVec<[FragmentId; 8]>,
    /// The rest, each with its place in the text.
    rest: SmallVec<[(usize, FragmentId); 8]>,
}

impl Parts {
    fn new(line: FragmentId) -> Self {
        Self {
            line: Part::new(line),
            relatives: BTreeMap::new(),
        }
    }

    fn id(&self, relative: Option<usize>) -> Option<FragmentId> {
        Some(self.relatives.get(&relative?)?.id)
    }

    /// A relative inline box that has its fragment, or the line.
    fn of(&mut self, relative: Option<usize>) -> &mut Part {
        relative
            .and_then(|index| self.relatives.get_mut(&index))
            .unwrap_or(&mut self.line)
    }

    fn push(&mut self, relative: Option<usize>, place: usize, id: FragmentId) {
        self.of(relative).rest.push((place, id));
    }
}

impl Part {
    fn new(id: FragmentId) -> Self {
        Self {
            id,
            slices: SmallVec::new(),
            rest: SmallVec::new(),
        }
    }

    /// The children in paint order, with the first one's place. Positioned
    /// boxes are painted in document order, which can differ from the order
    /// on the line.
    fn children(mut self, positioned: bool) -> (usize, Box<[FragmentId]>) {
        if positioned {
            self.rest.sort_by_key(|&(place, _)| place);
        }
        let place = self.rest.first().map_or(0, |&(place, _)| place);
        let mut ids = Vec::with_capacity(self.slices.len() + self.rest.len());
        ids.extend(self.slices);
        ids.extend(self.rest.into_iter().map(|(_, id)| id));
        (place, ids.into_boxed_slice())
    }
}

/// Whether a new fragment of an inline box without children is the old one
/// again.
fn is_same_slice(old: &Fragment, new: &Fragment) -> bool {
    old.kind == new.kind
        && old.owner == new.owner
        && old.parent == new.parent
        && old.containing_block == new.containing_block
        && old.border_box == new.border_box
        && old.first_baseline == new.first_baseline
        && old.padding == new.padding
        && old.border == new.border
        && old.children.is_empty()
        && old.style == new.style
}

fn shifted(fragment: Fragment, by: Point) -> Fragment {
    if by == Point::default() {
        fragment
    } else {
        fragment.moved(by)
    }
}

/// Where a paragraph's fragment sits below the paragraph's top. Moving the
/// paragraph vertically needs no more than this, and gives the positions
/// that making the fragment there would.
#[derive(Debug)]
pub(crate) struct Placed {
    pub id: FragmentId,
    top: f32,
    baseline: Option<f32>,
    /// Where the glyphs sit, on one line in nearly all runs.
    level: f32,
    uneven: Option<Box<Uneven>>,
}

/// What of a text does not follow its line.
#[derive(Debug)]
struct Uneven {
    /// Where each glyph sits, if not all sit on one line.
    glyphs: Box<[f32]>,
    decorations: Box<[f32]>,
}

impl Placed {
    /// Reads the offsets of a fragment made with its paragraph's top at zero.
    fn of(fragment: &Fragment) -> Self {
        let runs = match &fragment.content {
            FragmentContent::Text(runs) => runs.as_ref(),
            _ => &[],
        };
        let rows = || {
            let glyphs = runs.iter().flat_map(|run| &run.glyphs);
            glyphs.map(|glyph| glyph.position.y)
        };
        let level = rows().next().unwrap_or_default();
        let scattered = rows().any(|y| y != level);
        let decorated = runs.iter().any(|run| !run.decoration_spans.is_empty());
        Self {
            id: fragment.id,
            top: fragment.border_box.origin.y,
            baseline: fragment.first_baseline,
            level,
            uneven: (scattered || decorated).then(|| {
                let spans = runs.iter().flat_map(|run| &run.decoration_spans);
                Box::new(Uneven {
                    glyphs: rows().filter(|_| scattered).collect(),
                    decorations: spans.map(|span| span.y).collect(),
                })
            }),
        }
    }

    fn fixed(id: FragmentId) -> Self {
        Self {
            id,
            top: 0.0,
            baseline: None,
            level: 0.0,
            uneven: None,
        }
    }

    fn apply(&self, fragment: &mut Fragment, top: f32) {
        fragment.border_box.origin.y = top + self.top;
        fragment.scrollable_overflow = fragment.border_box;
        if let Some(baseline) = self.baseline {
            fragment.first_baseline = Some(top + baseline);
            fragment.last_baseline = Some(top + baseline);
        }
        let FragmentContent::Text(runs) = &mut fragment.content else {
            return;
        };
        let (rows, decorations) = match &self.uneven {
            Some(uneven) => (&*uneven.glyphs, &*uneven.decorations),
            None => (&[][..], &[][..]),
        };
        let mut glyph = 0;
        let mut decoration = 0;
        let level = top + self.level;
        for run in runs {
            run.baseline = top + self.baseline.unwrap_or_default();
            for positioned in &mut run.glyphs {
                positioned.position.y = if rows.is_empty() {
                    level
                } else {
                    top + rows[glyph]
                };
                glyph += 1;
            }
            for span in &mut run.decoration_spans {
                span.y = top + decorations[decoration];
                decoration += 1;
            }
        }
    }
}
