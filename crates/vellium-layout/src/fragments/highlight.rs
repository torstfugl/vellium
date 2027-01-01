// SPDX-License-Identifier: MIT
//! Project the committed document range into the existing line paint order.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::Range,
    sync::Arc,
};

use style::{
    properties::{ComputedValues, LonghandId, PropertyDeclarationId},
    servo_arc::Arc as ServoArc,
    stylesheets::Origin,
};
use vellium_mirror::Document;
use vellium_style::Cascade;
use vellium_types::{
    NodeId, Rect,
    engine::{Direction, MeasureText},
    fragment::{
        Clip, ClipShape, DecorationKind, DecorationStyle, Edges, Fragment, FragmentContent,
        FragmentId, FragmentKind, GeometryBox, LengthPercentage, PaintColor,
    },
};

use super::{Emitter, text_line::Line};
use crate::{
    paint,
    text_flow::{
        FlowId, LineStops, PieceHeight,
        selection::{SelectionRange, SelectionSpan},
    },
};

#[derive(Clone, Copy)]
pub(super) struct Colors {
    pub ink: PaintColor,
    pub background: PaintColor,
    pub inactive_ink: Option<PaintColor>,
    pub inactive_background: Option<PaintColor>,
}

/// What the author's rules for a highlight pseudo-element set.
#[derive(Clone, Copy, Default)]
struct Authored {
    ink: Option<PaintColor>,
    background: Option<PaintColor>,
    line: Option<Line>,
}

/// Highlight inheritance is per property. An author-set foreground on a
/// nested mark can inherit the parent's highlight background (and vice versa).
fn authored(
    document: &Document,
    owner: NodeId,
    style: impl Fn(NodeId) -> Option<ServoArc<ComputedValues>>,
) -> Authored {
    let mut found = Authored::default();
    let guard = document.style_lock().read();
    for node in std::iter::successors(Some(owner), |&node| document.flat_parent(node)) {
        let Some(css) = style(node) else {
            continue;
        };
        for rule in css.rules().self_and_ancestors() {
            if rule.cascade_level().origin().origin() != Origin::Author {
                continue;
            }
            let Some(source) = rule.style_source() else {
                continue;
            };
            for decl in source.read(&guard).declarations() {
                let PropertyDeclarationId::Longhand(id) = decl.id() else {
                    continue;
                };
                match id {
                    LonghandId::Color => {
                        found
                            .ink
                            .get_or_insert_with(|| paint::color(css.get_color()));
                    }
                    LonghandId::BackgroundColor => {
                        found.background.get_or_insert_with(|| {
                            paint::color(
                                &css.get_background()
                                    .background_color
                                    .resolve_to_absolute(css.get_color()),
                            )
                        });
                    }
                    LonghandId::TextDecorationLine if found.line.is_none() => {
                        found.line = Line::of(&css);
                    }
                    _ => {}
                }
            }
        }
        if found.ink.is_some() && found.background.is_some() && found.line.is_some() {
            break;
        }
    }
    found
}

pub(super) fn colors(document: &Document, cascade: &Cascade<'_>, owner: NodeId) -> Colors {
    let authored = authored(document, owner, |node| {
        cascade.selection_style(document, node)
    });
    let normal = document
        .computed_style(owner)
        .map_or(PaintColor::BLACK, |css| paint::text_fill(&css));
    if authored.ink.is_some() || authored.background.is_some() {
        Colors {
            inactive_ink: None,
            inactive_background: None,
            ink: authored.ink.unwrap_or(normal),
            background: authored.background.unwrap_or(PaintColor::TRANSPARENT),
        }
    } else {
        system_colors(crate::EditingPlatform::default(), normal)
    }
}

fn system_colors(platform: crate::EditingPlatform, normal: PaintColor) -> Colors {
    if platform == crate::EditingPlatform::Mac {
        Colors {
            inactive_ink: None,
            inactive_background: Some(PaintColor::srgb(220. / 255., 220. / 255., 220. / 255., 1.)),
            ink: normal,
            background: PaintColor::srgb(179. / 255., 215. / 255., 254. / 255., 1.),
        }
    } else {
        Colors {
            inactive_ink: Some(PaintColor::srgb(50. / 255., 50. / 255., 50. / 255., 1.)),
            inactive_background: Some(PaintColor::srgb(200. / 255., 200. / 255., 200. / 255., 1.)),
            ink: PaintColor::srgb(1., 1., 1., 1.),
            background: PaintColor::srgb(51. / 255., 103. / 255., 209. / 255., 1.),
        }
    }
}

/// What one highlight paints. A later layer replaces what it sets itself.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Layer {
    ink: Option<(PaintColor, Option<PaintColor>)>,
    background: Option<(PaintColor, Option<PaintColor>)>,
    line: Option<Line>,
}

/// The order of the selection, which is over all other highlights.
const SELECTION: usize = usize::MAX;

struct Piece {
    node: NodeId,
    rect: Rect,
    order: usize,
    layer: Layer,
}

impl Piece {
    /// Whether a mark at the end of a line is right beside this and looks the same.
    fn goes_on_in(&self, mark: &Self) -> bool {
        let (text, mark_rect) = (self.rect, mark.rect);
        let near = |a: f32, b: f32| (a - b).abs() < 0.01;
        self.order == mark.order
            && self.layer == mark.layer
            && near(text.origin.y, mark_rect.origin.y)
            && near(text.size.height, mark_rect.size.height)
            && (near(text.max_x(), mark_rect.origin.x) || near(mark_rect.max_x(), text.origin.x))
    }
}

#[derive(Clone, Copy)]
struct Band {
    start: f32,
    end: f32,
    layer: Layer,
}

/// Highlighted text of one node in a paragraph.
#[derive(Debug, PartialEq)]
pub(super) struct Span {
    order: usize,
    bytes: Range<usize>,
    node: NodeId,
    object: bool,
    /// It is of the selection, which goes on after the paragraph.
    goes_on: bool,
    layer: Layer,
}

impl Span {
    fn piece(&self, rect: Rect) -> Piece {
        Piece {
            node: self.node,
            rect,
            order: self.order,
            layer: self.layer,
        }
    }
}

/// The highlights of each paragraph, sorted so that equal ones compare equal.
pub(super) type Wanted = BTreeMap<FlowId, Vec<Span>>;

/// What highlights added to the fragments of one paragraph.
#[derive(Debug)]
pub(super) struct Mark {
    spans: Vec<Span>,
    extras: Vec<FragmentId>,
}

/// The highlighted paragraphs, and the document selection they were painted
/// for unless custom highlights are among them.
#[derive(Debug, Default)]
pub(super) struct Painted {
    paragraphs: HashMap<FlowId, Mark>,
    selection: Option<SelectionRange>,
    /// The paragraph that the selection ends in, which is not marked at its end.
    last: Option<FlowId>,
}

fn collect(
    document: &Document,
    spans: Vec<SelectionSpan<'_>>,
    order: usize,
    mut layer: impl FnMut(NodeId) -> Layer,
    wanted: &mut Wanted,
) {
    for span in spans {
        let owner = if document.is_text(span.node) {
            document.flat_parent(span.node).unwrap_or(span.node)
        } else {
            span.node
        };
        wanted.entry(span.paragraph).or_default().push(Span {
            order,
            node: span.node,
            object: span.is_object(),
            goes_on: false,
            layer: layer(owner),
            bytes: span.bytes,
        });
    }
}

/// Notes in the spans of a selection which paragraphs it goes on after.
fn note_breaks(wanted: &mut Wanted, last: Option<FlowId>) {
    for (id, spans) in wanted {
        for span in spans.iter_mut().filter(|span| span.order == SELECTION) {
            span.goes_on = last != Some(*id);
        }
    }
}

fn sorted(mut wanted: Wanted) -> Wanted {
    for spans in wanted.values_mut() {
        spans.sort_by_key(|span| (span.order, span.bytes.start));
    }
    wanted
}

/// The layer of the document selection for the text of an element.
fn selection_layer<'a>(
    document: &'a Document,
    cascade: &'a Cascade<'_>,
) -> impl FnMut(NodeId) -> Layer + 'a {
    let mut styles = HashMap::new();
    move |owner| {
        *styles.entry(owner).or_insert_with(|| {
            let colors = colors(document, cascade, owner);
            Layer {
                ink: Some((colors.ink, colors.inactive_ink)),
                background: Some((colors.background, colors.inactive_background)),
                line: None,
            }
        })
    }
}

impl Painted {
    pub fn is_empty(&self) -> bool {
        self.paragraphs.is_empty() && self.selection.is_none() && self.last.is_none()
    }

    pub fn holds(&self, paragraph: FlowId) -> bool {
        self.paragraphs.contains_key(&paragraph)
    }
}

impl Emitter<'_, '_> {
    /// The text an IME is composing in the document.
    fn composed_spans(&self) -> Vec<SelectionSpan<'_>> {
        let Some(sel) = self.document.document_selection() else {
            return Vec::new();
        };
        let Some([start, end]) = sel.composition else {
            return Vec::new();
        };
        let node = sel.focus.0;
        self.out
            .flows
            .selection_spans(self.document, (node, start), (node, end))
    }

    /// Underline the text an IME is composing, as fields underline theirs.
    pub(super) fn underline_composition(&mut self) {
        let mut pieces = Vec::new();
        let mut composed = Vec::new();
        for span in self.composed_spans() {
            composed.push(span.inline());
            span.pieces(&mut |line, rect| pieces.push((line, rect)));
        }
        self.out.marks.composed.extend(composed);
        for (line, rect) in pieces {
            for id in self.fragments.nodes[&line].children.clone() {
                let text = self.fragments.nodes.get_mut(&id).unwrap();
                let underline = Line {
                    kind: DecorationKind::Underline,
                    style: DecorationStyle::Solid,
                    color: text.style.art.color,
                    thickness: 1.0,
                    y: 1.0,
                };
                let x = [
                    text.border_box.origin.x.max(rect.origin.x),
                    text.border_box.max_x().min(rect.max_x()),
                ];
                underline.draw(text, x);
            }
        }
    }

    /// The document selection, when the text it covers is highlighted.
    fn highlighted_selection(&self) -> Option<SelectionRange> {
        let sel = self.document.document_selection()?;
        let in_field = self
            .document
            .focused()
            .is_some_and(|node| self.out.editing.contains_key(&node));
        (sel.anchor != sel.focus && !in_field)
            .then(|| SelectionRange::new(self.document, sel.anchor, sel.focus))
    }

    fn all_highlights(
        &mut self,
        selection: Option<SelectionRange>,
        last: Option<FlowId>,
    ) -> Wanted {
        let mut wanted = Wanted::new();
        let document = self.document;
        let mut styles = HashMap::new();
        for (order, range) in document.highlights.iter().enumerate() {
            let spans = self
                .out
                .flows
                .range_spans(document, range.start, range.end, |node| {
                    document.is_text(node)
                });
            let layer = |owner| {
                *styles.entry((range.name, owner)).or_insert_with(|| {
                    let found = authored(document, owner, |node| {
                        self.cascade.highlight_style(document, node, range.name)
                    });
                    Layer {
                        ink: found.ink.map(|ink| (ink, None)),
                        background: found.background.map(|background| (background, None)),
                        line: found.line,
                    }
                })
            };
            collect(document, spans, order, layer, &mut wanted);
        }
        if let Some(sel) = selection {
            let spans = self
                .out
                .flows
                .selection_spans(document, sel.anchor, sel.focus);
            collect(
                document,
                spans,
                SELECTION,
                selection_layer(document, self.cascade),
                &mut wanted,
            );
            note_breaks(&mut wanted, last);
        }
        sorted(wanted)
    }

    /// Finds the paragraphs whose highlights are out of date and has those
    /// with old ones emitted again. `stable` says that the document is the
    /// one the last update saw, apart from its selection and highlights. Only the text
    /// between the old and new ends of the selection can differ then.
    /// Returns what to paint, and whether a paragraph needs another visit.
    pub(super) fn plan_highlights(&mut self, stable: bool) -> (Wanted, bool) {
        let document = self.document;
        let flows = self.out.flows.take_changes();
        for id in &flows.removed {
            if let Some(mark) = self.out.marks.painted.paragraphs.remove(id) {
                self.retire_extras(&mark);
            }
        }
        // The underline takes the color the text has without highlights.
        let composed: BTreeSet<_> = self
            .composed_spans()
            .iter()
            .map(|span| span.paragraph)
            .collect();
        let selection = self.highlighted_selection();
        let new = selection.filter(|_| document.highlights.is_empty());
        let old = std::mem::replace(&mut self.out.marks.painted.selection, new);
        let last = selection.and_then(|sel| self.out.flows.last_paragraph(document, sel));
        let old_last = std::mem::replace(&mut self.out.marks.painted.last, last);
        let between = match (old, new) {
            (Some(old), Some(new)) if stable => {
                self.out.flows.paragraphs_between(document, old, new)
            }
            _ => None,
        };
        let (mut wanted, affected) = if let (Some(mut between), Some(sel)) = (between, new) {
            between.extend(flows.emitted.iter().chain(&flows.moved).chain(&composed));
            between.extend([old_last, last].into_iter().flatten());
            let spans = self.out.flows.selection_spans_in(document, sel, &between);
            let mut wanted = Wanted::new();
            collect(
                document,
                spans,
                SELECTION,
                selection_layer(document, self.cascade),
                &mut wanted,
            );
            note_breaks(&mut wanted, last);
            (sorted(wanted), between)
        } else {
            let wanted = self.all_highlights(selection, last);
            let painted = &self.out.marks.painted.paragraphs;
            let affected: BTreeSet<_> = painted.keys().chain(wanted.keys()).copied().collect();
            (wanted, affected)
        };
        let mut revisit = false;
        for id in affected {
            let emitted = flows.emitted.contains(&id);
            let painted = &mut self.out.marks.painted.paragraphs;
            let Some(old) = painted.get(&id) else {
                continue;
            };
            let kept = !emitted && !flows.moved.contains(&id) && !composed.contains(&id);
            if kept && wanted.get(&id) == Some(&old.spans) {
                wanted.remove(&id);
                continue;
            }
            let old = painted.remove(&id).expect("a painted paragraph");
            self.retire_extras(&old);
            if !emitted && let Some(inline) = self.out.flows.inline(id) {
                self.tree.boxes.mark_stale(inline);
                revisit = true;
            }
        }
        (wanted, revisit)
    }

    fn retire_extras(&mut self, mark: &Mark) {
        for id in &mark.extras {
            if let Some(fragment) = self.fragments.nodes.get(id) {
                self.out.ids.retire(fragment);
            }
        }
    }

    /// Paints the custom highlights, and the document selection over them.
    pub(super) fn paint_highlights(&mut self, wanted: Wanted) {
        let mut spaces = HashMap::new();
        for (id, spans) in wanted {
            let mut lines = BTreeMap::<FragmentId, Vec<Piece>>::new();
            let mut stops = LineStops::default();
            for span in &spans {
                let height = if span.order == SELECTION {
                    PieceHeight::Line
                } else {
                    PieceHeight::Font
                };
                let bytes = span.bytes.clone();
                let mut push = |line, rect: Rect| {
                    if rect.size.width > 0. {
                        lines.entry(line).or_default().push(span.piece(rect));
                    }
                };
                let flows = &self.out.flows;
                flows.pieces(id, bytes, span.object, height, &mut stops, &mut push);
            }
            for (line, piece) in self.selected_breaks(id, &spans, &mut stops, &mut spaces) {
                let pieces = lines.entry(line).or_default();
                // It usually widens the box of the text before it.
                let beside = pieces.iter_mut().find(|text| text.goes_on_in(&piece));
                match beside {
                    Some(text) => {
                        text.rect.origin.x = text.rect.origin.x.min(piece.rect.origin.x);
                        text.rect.size.width += piece.rect.size.width;
                    }
                    // As in Chromium, there is none in a paragraph without a width.
                    None if self.fragments.nodes[&line].border_box.size.width > 0.0 => {
                        pieces.push(piece);
                    }
                    None => {}
                }
            }
            let mut extras = Vec::new();
            for (line, pieces) in lines {
                self.paint_line(line, pieces, &mut extras);
            }
            let mark = Mark { spans, extras };
            self.out.marks.painted.paragraphs.insert(id, mark);
        }
    }

    /// The marks of the line breaks in a selection, which browsers draw as wide
    /// as a space.
    ///
    /// `spaces` keeps the widths by the fonts and text styles of the page, which
    /// hold still while it is painted.
    fn selected_breaks(
        &mut self,
        id: FlowId,
        spans: &[Span],
        stops: &mut LineStops,
        spaces: &mut HashMap<[usize; 2], f32>,
    ) -> Vec<(FragmentId, Piece)> {
        let mut selected = spans.iter().filter(|span| span.order == SELECTION);
        let Some(first) = selected.next() else {
            return Vec::new();
        };
        let last = selected.next_back().unwrap_or(first);
        let bytes = first.bytes.start..last.bytes.end;
        let mut ends = Vec::new();
        let mut push = |line, rect, rtl| ends.push((line, rect, rtl));
        let flows = &self.out.flows;
        flows.selected_breaks(id, bytes, last.goes_on, stops, &mut push);
        if ends.is_empty() {
            return Vec::new();
        }
        let document = self.document;
        let owner = document.flat_parent(last.node).unwrap_or(last.node);
        let Some(css) = document.computed_style(owner) else {
            return Vec::new();
        };
        let style = [
            std::ptr::from_ref(css.get_font()).addr(),
            std::ptr::from_ref(css.get_inherited_text()).addr(),
        ];
        let width = *spaces.entry(style).or_insert_with(|| {
            let space = MeasureText {
                font_css: "",
                text: &[u16::from(b' ')],
                direction: Direction::Ltr,
                letter_spacing: "",
                word_spacing: 0.0,
                font_environment: Some(owner),
            };
            self.tree.fonts.measure(space, &css).width as f32
        });
        let marks = ends.into_iter().map(|(line, mut rect, rtl)| {
            rect.size.width = width;
            if rtl {
                rect.origin.x -= width;
            }
            (line, last.piece(rect))
        });
        marks.collect()
    }

    fn paint_line(
        &mut self,
        line: FragmentId,
        mut pieces: Vec<Piece>,
        extras: &mut Vec<FragmentId>,
    ) {
        let document = self.document;
        pieces.sort_by(|a, b| {
            (a.order.cmp(&b.order)).then(a.rect.origin.x.total_cmp(&b.rect.origin.x))
        });
        let old = std::mem::take(&mut self.fragments.nodes.get_mut(&line).unwrap().children);
        let mut children = Vec::new();
        let mut backgrounds = Vec::new();
        for part in &pieces {
            let Some((color, inactive)) = part.layer.background else {
                continue;
            };
            if color.alpha == 0. {
                continue;
            }
            let owner = document.flat_parent(part.node).unwrap_or(part.node);
            if let Some(css) = document.computed_style(owner) {
                let id = self.edit_rectangle(part.node, line, part.rect, color, inactive, &css);
                extras.push(id);
                backgrounds.push(id);
            }
        }
        for &id in &old {
            // Inline background/border slices precede the line's text.
            if self.fragments.nodes[&id].kind != FragmentKind::Box {
                children.append(&mut backgrounds);
            }
            children.push(id);
            if self.fragments.nodes[&id].kind == FragmentKind::Text {
                self.paint_highlighted_text(id, &pieces, &mut children, extras);
            }
        }
        children.append(&mut backgrounds);
        self.fragments.nodes.get_mut(&line).unwrap().children = children.into_boxed_slice();
    }

    fn paint_highlighted_text(
        &mut self,
        id: FragmentId,
        pieces: &[Piece],
        children: &mut Vec<FragmentId>,
        extras: &mut Vec<FragmentId>,
    ) {
        let text = &self.fragments.nodes[&id];
        let FragmentContent::Text(runs) = &text.content else {
            return;
        };
        let pieces: Vec<_> = pieces
            .iter()
            .filter(|piece| {
                runs.iter()
                    .any(|run| run.source_ranges.nodes().any(|node| node == piece.node))
            })
            .collect();
        let bands = bands(&pieces, text.border_box);
        if bands.is_empty() {
            return;
        }

        // Clip the ink of a shared glyph (e.g. a ligature) at the highlighted
        // advance. Partition both colors so translucent ink is drawn once.
        if let [band] = bands[..] {
            paint_band(self.fragments.nodes.get_mut(&id).unwrap(), &band);
            return;
        }
        let template = text.clone();
        for (index, band) in bands.into_iter().enumerate() {
            let mut part = template.clone();
            if index != 0 {
                part.id = self.out.ids.next(part.owner, FragmentKind::Text);
                extras.push(part.id);
                children.push(part.id);
            }
            paint_band(&mut part, &band);
            clip_ink(&mut part, band.start, band.end);
            self.insert(part);
        }
    }
}

/// Divides a text box where its highlights start and end. It is empty when no
/// highlight reaches into the box.
fn bands(pieces: &[&Piece], text: Rect) -> Vec<Band> {
    let (left, right) = (text.origin.x, text.max_x());
    let mut edges = vec![left, right];
    for piece in pieces {
        for x in [piece.rect.origin.x, piece.rect.max_x()] {
            if x > left && x < right {
                edges.push(x);
            }
        }
    }
    edges.sort_by(f32::total_cmp);
    edges.dedup();
    let mut covered = false;
    let bands = edges
        .windows(2)
        .map(|edge| {
            let mut layer = Layer::default();
            for piece in pieces {
                if piece.rect.origin.x <= edge[0] && piece.rect.max_x() >= edge[1] {
                    covered = true;
                    layer.ink = piece.layer.ink.or(layer.ink);
                    layer.line = piece.layer.line.or(layer.line);
                }
            }
            Band {
                start: edge[0],
                end: edge[1],
                layer,
            }
        })
        .collect();
    if covered { bands } else { Vec::new() }
}

fn paint_band(part: &mut Fragment, band: &Band) {
    if let Some((ink, inactive)) = band.layer.ink {
        let art = &mut Arc::make_mut(&mut part.style).art;
        art.color = ink;
        art.inactive_selection_color = inactive;
    }
    if let Some(line) = band.layer.line {
        line.draw(part, [band.start, band.end]);
    }
}

fn clip_ink(part: &mut Fragment, start: f32, end: f32) {
    let style = Arc::make_mut(&mut part.style);
    // Text hit testing remains backed by the line's original source map.
    let mut edges = Edges::<LengthPercentage>::default();
    edges.left.px = start - part.border_box.origin.x;
    edges.right.px = part.border_box.max_x() - end;
    style.properties.clip = Some(Clip {
        reference_box: GeometryBox::Border,
        shape: ClipShape::Inset {
            edges,
            radii: Default::default(),
        },
    });
}

#[cfg(test)]
mod tests {
    use super::{PaintColor, system_colors};
    use crate::EditingPlatform;

    #[test]
    fn default_highlight_uses_the_mac_text_color_and_the_unix_selection_ink() {
        let normal = PaintColor::srgb(8. / 255., 23. / 255., 36. / 255., 1.);
        let mac = system_colors(EditingPlatform::Mac, normal);
        assert_eq!(mac.ink, normal);
        assert_eq!(mac.inactive_ink, None);
        assert_eq!(
            mac.inactive_background.unwrap().components,
            [220. / 255.; 3]
        );
        assert_eq!(
            mac.background,
            PaintColor::srgb(179. / 255., 215. / 255., 254. / 255., 1.)
        );
        let unix = system_colors(EditingPlatform::Unix, normal);
        assert_eq!(unix.inactive_ink.unwrap().components, [50. / 255.; 3]);
        assert_eq!(
            unix.inactive_background.unwrap().components,
            [200. / 255.; 3]
        );
        assert_eq!(unix.ink, PaintColor::srgb(1., 1., 1., 1.));
        assert_eq!(
            unix.background,
            PaintColor::srgb(51. / 255., 103. / 255., 209. / 255., 1.)
        );
    }
}
