// SPDX-License-Identifier: MIT
use std::{collections::HashMap, rc::Rc, sync::Arc};

use parley::{InlineBoxKind, PositionedLayoutItem};
use vellium_types::{
    Point, Rect,
    fragment::{
        DecorationKind, DecorationSpan, DecorationStyle, Fragment, FragmentContent, FragmentId,
        FragmentKind, PaintValues, PositionedGlyph, PositionedRun, TextRange,
    },
};

use super::{Around, Emitter, caret, glyph_x, glyph_y, highlight, simple_fragment};
use crate::{
    Id, decorations, editing,
    inline::Inline,
    inline_paint::Slices,
    paint,
    text_flow::Flow,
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
        };
        let Content::Inline(inline) = &data.content else {
            unreachable!("a paragraph")
        };
        let old = &data.emission;
        let moved = origin != old.origin;
        let stale = old.stale
            || old.context.is_none_or(|old| old.parent != context.parent)
            || origin.x != old.origin.x
            || moved && inline.edit.is_some();
        let deep = around.deep || old.touched;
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
        if stale {
            for placed in std::mem::take(&mut inline.placed) {
                if let Some(fragment) = self.fragments.nodes.get(&placed.id) {
                    self.out.ids.retire(fragment);
                }
            }
            inline.tops = Box::default();
            self.emit_lines(node, &mut inline, origin, around);
        } else {
            if moved {
                for placed in &inline.placed {
                    if let Some(fragment) = self.fragments.nodes.get_mut(&placed.id) {
                        placed.apply(fragment, self.raster_scale, origin.y);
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
    }

    fn emit_lines(&mut self, node: Id, inline: &mut Inline, place: Point, around: Around) {
        let parent = around.fragment.expect("a box around the paragraph");
        let containing_rect = around.content;
        let owner = self.tree[node].owner;
        let Some(layout) = inline.layout.as_ref().map(Rc::clone) else {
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
        let mut placed = Vec::new();
        let mut fragments = Vec::new();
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
        let highlight = (!selection.is_empty()).then(|| highlight::colors(self.document, owner));
        if let (Some(css), Some(colors)) = (&edit_style, highlight) {
            for &(rect, _) in &selection {
                let rect = editing::place(origin, rect);
                let rectangle = self.edit_fragment(
                    owner,
                    parent,
                    rect,
                    colors.background,
                    colors.inactive_background,
                    css,
                );
                fragments.push(self.put(rectangle, &mut placed, top));
            }
        }
        let mut last_paint: Option<(&crate::Css, Arc<PaintValues>)> = None;
        let mut line_ids = Vec::new();
        let line_count = inline.line_count(&layout);
        for (line_index, line) in layout.lines().take(line_count).enumerate() {
            let metrics = line.metrics();
            let line_box = Rect::new(
                origin.x + metrics.inline_min_coord,
                origin.y + metrics.block_min_coord,
                metrics.inline_max_coord - metrics.inline_min_coord,
                metrics.line_height,
            );
            let line_id = self.out.ids.next(owner, FragmentKind::Line);
            let mut children = Vec::new();
            let mut glyph_cursor = HashMap::new();
            let mut slices = Slices::default();
            let parent_kind = self.fragments.nodes[&parent].kind;
            let marker = inline
                .overflow_marker
                .as_ref()
                .filter(|marker| metrics.advance - metrics.hanging_advance > marker.width);
            let aligned_start = origin.x + metrics.inline_min_coord + metrics.offset;
            let mut decoration_extent = [aligned_start, aligned_start + metrics.advance];
            if layout.is_rtl() {
                decoration_extent[0] += metrics.hanging_advance;
                if let Some(marker) = marker {
                    decoration_extent[0] =
                        decoration_extent[0].max(origin.x + marker.layout.width());
                }
            } else {
                decoration_extent[1] -= metrics.hanging_advance;
                if let Some(marker) = marker {
                    decoration_extent[1] =
                        decoration_extent[1].min(origin.x + marker.width - marker.layout.width());
                }
            }
            for item in line.items() {
                match item {
                    PositionedLayoutItem::InlineBox(item) => {
                        let child = Id::from(item.id as usize);
                        let data = &self.tree[child];
                        if let Content::InlineEdge(left) = data.content {
                            let margin = data.layout.margin;
                            let x = origin.x + item.x;
                            let x = if left { x + margin.left } else { x };
                            let width = item.width - if left { margin.left } else { margin.right };
                            slices.edge(self.document, data.owner, owner, x, width, left);
                        } else {
                            let child_rect = Rect::new(
                                origin.x + item.x,
                                origin.y + item.y,
                                item.width,
                                item.height,
                            );
                            // A marker belongs to the list item around the line.
                            if data.kind != FragmentKind::Marker
                                && let Some(ancestor) = self.document.flat_parent(data.owner)
                            {
                                slices.text(self.document, ancestor, owner, child_rect);
                            }
                            children.push(self.visit(child, on_line(line_id)));
                        }
                    }
                    PositionedLayoutItem::GlyphRun(item) => {
                        let run = item.run();
                        let index = run.index();
                        let cursor = glyph_cursor.entry(index).or_insert(0);
                        let glyph_sources: Vec<_> = run
                            .visual_clusters()
                            .flat_map(|cluster| {
                                std::iter::repeat_n(cluster.text_range(), cluster.glyphs().count())
                            })
                            .collect();
                        let mut ranges = Vec::<TextRange>::new();
                        let mut glyphs = Vec::new();
                        let mut selected_glyphs = Vec::new();
                        let first_byte = glyph_sources.get(*cursor).map(|range| range.start);
                        let mut previous = None;
                        let mut cluster = 0;
                        let mut shaped_count = 0;
                        for (offset, glyph) in item.positioned_glyphs().enumerate() {
                            shaped_count += 1;
                            if let Some(bytes) = glyph_sources.get(*cursor + offset)
                                && previous.as_ref() != Some(bytes)
                            {
                                previous = Some(bytes.clone());
                                cluster = ranges.len() as u32;
                                ranges.extend(inline.ranges(bytes.clone()));
                            }
                            if marker.is_some_and(|marker| {
                                let extent = marker.layout.width();
                                if layout.is_rtl() {
                                    glyph.x < extent
                                } else {
                                    glyph.x + glyph.advance > marker.width - extent
                                }
                            }) {
                                continue;
                            }
                            if (cluster as usize) >= ranges.len() {
                                continue;
                            }
                            let selected = highlight.is_some()
                                && glyph_sources.get(*cursor + offset).is_some_and(|bytes| {
                                    text_positions
                                        .as_ref()
                                        .is_some_and(|p| p.selected_at_byte(bytes.start))
                                });
                            let target = if selected {
                                &mut selected_glyphs
                            } else {
                                &mut glyphs
                            };
                            target.push(PositionedGlyph {
                                glyph_id: glyph.id,
                                position: Point {
                                    x: glyph_x(self.raster_scale, origin.x + glyph.x),
                                    y: origin.y + glyph.y,
                                },
                                cluster,
                            });
                        }
                        *cursor += shaped_count;
                        if ranges.is_empty() {
                            continue;
                        }
                        let style_owner = inline.style_owner(item.style().brush.0, owner);
                        let text_owner = ranges.first().map_or(style_owner, |range| range.node);
                        let css = first_byte.and_then(|byte| inline.style_at(byte));
                        let synthesis = css.map_or_else(Default::default, |css| {
                            self.tree
                                .fonts
                                .synthesis(run.font(), run.synthesis(), css.get_font())
                        });
                        let font = self.tree.fonts.intern(
                            run.font(),
                            run.font_size(),
                            &run.normalized_coords()
                                .iter()
                                .map(|coord| coord.to_bits())
                                .collect::<Vec<_>>(),
                            synthesis,
                        );
                        let baseline = origin.y + item.baseline();
                        let text_box = Rect::new(
                            origin.x + item.offset(),
                            baseline - item.span_metrics().ascent,
                            item.advance(),
                            item.span_metrics().ascent + item.span_metrics().descent,
                        );
                        slices.text(self.document, style_owner, owner, text_box);
                        let paint = match css {
                            Some(css) => {
                                if let Some((cached, paint)) = &last_paint
                                    && style::servo_arc::Arc::ptr_eq(cached, css)
                                {
                                    paint.clone()
                                } else {
                                    let paint = Arc::new(paint::text(css));
                                    last_paint = Some((css, paint.clone()));
                                    paint
                                }
                            }
                            None => self.empty_paint.clone(),
                        };
                        let mut decoration_spans = css.map_or_else(Box::default, |css| {
                            decorations::spans(
                                self.document,
                                match parent_kind {
                                    FragmentKind::Before | FragmentKind::After => Some(style_owner),
                                    FragmentKind::Marker => None,
                                    _ => self.document.flat_parent(style_owner),
                                },
                                css,
                                &item,
                                [
                                    text_box.origin.x.max(decoration_extent[0]),
                                    text_box.max_x().min(decoration_extent[1]),
                                ],
                                baseline,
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
                                    });
                                }
                            }
                            decoration_spans = spans.into_boxed_slice();
                        }
                        let positioned = PositionedRun {
                            font,
                            baseline,
                            bidi_level: u8::from(run.is_rtl()),
                            glyphs: glyphs.into_boxed_slice(),
                            source_ranges: ranges.into_boxed_slice(),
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
                                    let run = PositionedRun {
                                        glyphs: selected_glyphs.into_boxed_slice(),
                                        source_ranges: positioned.source_ranges.clone(),
                                        decoration_spans: Box::default(),
                                        ..positioned
                                    };
                                    (Arc::new(selection_paint), run)
                                });
                        let text_id = self.out.ids.next(text_owner, FragmentKind::Text);
                        let mut text = simple_fragment(
                            text_id,
                            text_owner,
                            FragmentKind::Text,
                            line_id,
                            text_box,
                            baseline,
                            paint,
                        );
                        text.content = FragmentContent::Text(Box::new([positioned]));
                        children.push(self.put(text, &mut placed, top));
                        if let Some((paint, run)) = selection_run {
                            let text_id = self.out.ids.next(text_owner, FragmentKind::Text);
                            let mut text = simple_fragment(
                                text_id,
                                text_owner,
                                FragmentKind::Text,
                                line_id,
                                text_box,
                                baseline,
                                paint,
                            );
                            text.content = FragmentContent::Text(Box::new([run]));
                            children.push(self.put(text, &mut placed, top));
                        }
                    }
                }
            }
            if line_index + 1 == line_count {
                // A box positioned after a final line break is alone on the
                // line past the last one painted. It still needs a fragment.
                for item in layout
                    .lines()
                    .skip(line_count)
                    .flat_map(|line| line.items())
                {
                    if let PositionedLayoutItem::InlineBox(item) = item
                        && item.kind == InlineBoxKind::OutOfFlow
                    {
                        children.push(self.visit(Id::from(item.id as usize), on_line(line_id)));
                    }
                }
            }
            if let Some(marker) = marker {
                let baseline = origin.y + metrics.baseline;
                let x = if layout.is_rtl() {
                    origin.x
                } else {
                    origin.x + (marker.width - marker.layout.width()).max(0.0)
                };
                for part in marker.layout.lines().flat_map(|line| line.items()) {
                    let PositionedLayoutItem::GlyphRun(part) = part else {
                        continue;
                    };
                    let run = part.run();
                    let synthesis =
                        self.tree[node]
                            .css
                            .as_ref()
                            .map_or_else(Default::default, |css| {
                                self.tree.fonts.synthesis(
                                    run.font(),
                                    run.synthesis(),
                                    css.get_font(),
                                )
                            });
                    let font = self.tree.fonts.intern(
                        run.font(),
                        run.font_size(),
                        &run.normalized_coords()
                            .iter()
                            .map(|coord| coord.to_bits())
                            .collect::<Vec<_>>(),
                        synthesis,
                    );
                    let glyphs = part
                        .positioned_glyphs()
                        .map(|glyph| PositionedGlyph {
                            glyph_id: glyph.id,
                            position: Point {
                                x: glyph_x(self.raster_scale, x + glyph.x),
                                y: baseline + glyph.y - part.baseline(),
                            },
                            cluster: 0,
                        })
                        .collect();
                    let painted = PositionedRun {
                        font,
                        baseline,
                        bidi_level: u8::from(run.is_rtl()),
                        glyphs,
                        source_ranges: Box::new([TextRange {
                            node: owner,
                            start_utf16: 0,
                            end_utf16: 0,
                        }]),
                        decoration_spans: Box::default(),
                    };
                    let paint = self.tree[node].css.as_ref().map_or_else(
                        || self.empty_paint.clone(),
                        |css| Arc::new(paint::text(css)),
                    );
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
                    children.push(self.put(fragment, &mut placed, top));
                }
            }
            let mut decorated = Vec::new();
            for slice in slices.finish(containing_rect.size.width, self.resources, self.images) {
                let id = self.out.ids.next(slice.owner, FragmentKind::Box);
                let mut fragment = simple_fragment(
                    id,
                    slice.owner,
                    FragmentKind::Box,
                    line_id,
                    slice.rect,
                    origin.y + metrics.baseline,
                    Arc::new(slice.style),
                );
                fragment.padding = slice.padding;
                fragment.border = slice.border;
                decorated.push(self.put(fragment, &mut placed, top));
            }
            decorated.append(&mut children);
            let mut fragment = simple_fragment(
                line_id,
                owner,
                FragmentKind::Line,
                parent,
                line_box,
                origin.y + metrics.baseline,
                self.empty_paint.clone(),
            );
            fragment.children = decorated.into_boxed_slice();
            fragments.push(self.put(fragment, &mut placed, top));
            line_ids.push(line_id);
        }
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
            use style::computed_values::white_space_collapse::T as Collapse;
            let collapsible = edit_style.as_ref().is_some_and(|css| {
                matches!(
                    css.get_inherited_text().white_space_collapse,
                    Collapse::Collapse | Collapse::PreserveBreaks
                )
            });
            // Keep the paragraph for text range and caret queries.
            inline.flow = Some(self.out.flows.insert(
                inline.flow,
                Flow {
                    inline: node,
                    fragment: parent,
                    origin,
                    lines: line_ids.into_boxed_slice(),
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
                    upstream: false,
                    edit_revision: 0,
                });
            }
            self.out.editing.insert(owner, field);
        }
    }

    /// Adds a fragment laid out from the paragraph's top to the tree.
    fn put(&mut self, mut fragment: Fragment, placed: &mut Vec<Placed>, top: f32) -> FragmentId {
        let place = Placed::of(&fragment);
        place.apply(&mut fragment, self.raster_scale, top);
        placed.push(place);
        let id = fragment.id;
        self.insert(fragment);
        id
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
    ink: Ink,
    decorations: Box<[f32]>,
}

#[derive(Debug)]
enum Ink {
    /// Every glyph sits on one line, as nearly all runs do.
    Level(f32),
    Scattered(Box<[f32]>),
}

impl Placed {
    /// Reads the offsets of a fragment made with its paragraph's top at zero.
    fn of(fragment: &Fragment) -> Self {
        let runs = match &fragment.content {
            FragmentContent::Text(runs) => runs.as_ref(),
            _ => &[],
        };
        let mut rows = runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .map(|glyph| glyph.position.y);
        let first = rows.next().unwrap_or_default();
        Self {
            id: fragment.id,
            top: fragment.border_box.origin.y,
            baseline: (!matches!(fragment.content, FragmentContent::EditingRect(_)))
                .then_some(fragment.first_baseline)
                .flatten(),
            ink: if rows.all(|y| y == first) {
                Ink::Level(first)
            } else {
                let glyphs = runs.iter().flat_map(|run| &run.glyphs);
                Ink::Scattered(glyphs.map(|glyph| glyph.position.y).collect())
            },
            decorations: runs
                .iter()
                .flat_map(|run| &run.decoration_spans)
                .map(|span| span.y)
                .collect(),
        }
    }

    fn fixed(id: FragmentId) -> Self {
        Self {
            id,
            top: 0.0,
            baseline: None,
            ink: Ink::Level(0.0),
            decorations: Box::default(),
        }
    }

    fn apply(&self, fragment: &mut Fragment, scale: f64, top: f32) {
        fragment.border_box.origin.y = top + self.top;
        fragment.scrollable_overflow = fragment.border_box;
        if let Some(baseline) = self.baseline {
            fragment.first_baseline = Some(top + baseline);
            fragment.last_baseline = Some(top + baseline);
        }
        let FragmentContent::Text(runs) = &mut fragment.content else {
            return;
        };
        let mut glyph = 0;
        let mut decoration = 0;
        let level = match self.ink {
            Ink::Level(y) => glyph_y(scale, top + y),
            Ink::Scattered(_) => 0.0,
        };
        for run in runs {
            run.baseline = top + self.baseline.unwrap_or_default();
            for positioned in &mut run.glyphs {
                positioned.position.y = match &self.ink {
                    Ink::Level(_) => level,
                    Ink::Scattered(rows) => glyph_y(scale, top + rows[glyph]),
                };
                glyph += 1;
            }
            for span in &mut run.decoration_spans {
                span.y = top + self.decorations[decoration];
                decoration += 1;
            }
        }
    }
}
