// SPDX-License-Identifier: MIT
//! Project the committed document range into the existing line paint order.
use std::{
    collections::{BTreeMap, HashMap},
    sync::Arc,
};

use style::{
    properties::{ComputedValues, LonghandId, PropertyDeclarationId},
    selector_parser::PseudoElement,
    servo_arc::Arc as ServoArc,
    stylesheets::Origin,
};
use vellium_mirror::Document;
use vellium_types::{
    NodeId, Rect,
    fragment::{
        Clip, ClipShape, DecorationKind, DecorationStyle, Edges, Fragment, FragmentContent,
        FragmentId, FragmentKind, GeometryBox, LengthPercentage, PaintColor,
    },
};

use super::{Emitter, text_line::Line};
use crate::{Id, paint, text_flow::selection::SelectionSpan};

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

pub(super) fn colors(document: &Document, owner: NodeId) -> Colors {
    let authored = authored(document, owner, |node| {
        document.pseudo_style(node, PseudoElement::Selection)
    });
    let normal = document
        .computed_style(owner)
        .map_or(PaintColor::BLACK, |s| paint::color(s.get_color()));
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
#[derive(Clone, Copy, Default)]
struct Layer {
    ink: Option<(PaintColor, Option<PaintColor>)>,
    background: Option<(PaintColor, Option<PaintColor>)>,
    line: Option<Line>,
}

struct Piece {
    node: NodeId,
    rect: Rect,
    order: usize,
    layer: Layer,
}

#[derive(Clone, Copy)]
struct Band {
    start: f32,
    end: f32,
    layer: Layer,
}

/// The highlighted pieces of each line, and the paragraphs they are in.
#[derive(Default)]
struct Highlighted {
    lines: BTreeMap<FragmentId, Vec<Piece>>,
    paragraphs: Vec<Id>,
}

fn collect(
    document: &Document,
    spans: Vec<SelectionSpan<'_>>,
    order: usize,
    mut layer: impl FnMut(NodeId) -> Layer,
    highlighted: &mut Highlighted,
) {
    for span in spans {
        let owner = if document.is_text(span.node) {
            document.flat_parent(span.node).unwrap_or(span.node)
        } else {
            span.node
        };
        let layer = layer(owner);
        if highlighted.paragraphs.last() != Some(&span.inline()) {
            highlighted.paragraphs.push(span.inline());
        }
        span.pieces(&mut |line, rect| {
            if rect.size.width > 0. {
                highlighted.lines.entry(line).or_default().push(Piece {
                    node: span.node,
                    rect,
                    order,
                    layer,
                });
            }
        });
    }
}

impl Emitter<'_, '_> {
    /// Underline the text an IME is composing, as fields underline theirs.
    pub(super) fn underline_composition(&mut self) {
        let Some(sel) = self.document.document_selection() else {
            return;
        };
        let Some([start, end]) = sel.composition else {
            return;
        };
        let node = sel.focus.0;
        let mut pieces = Vec::new();
        for span in self
            .out
            .flows
            .selection_spans(self.document, (node, start), (node, end))
        {
            self.out.marks.paragraphs.push(span.inline());
            span.pieces(&mut |line, rect| pieces.push((line, rect)));
        }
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

    /// Paints the custom highlights, and the document selection over them.
    pub(super) fn paint_highlights(&mut self) {
        let mut highlighted = Highlighted::default();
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
            collect(document, spans, order, layer, &mut highlighted);
        }
        if let Some(sel) = document.document_selection()
            && sel.anchor != sel.focus
            && document
                .focused()
                .is_none_or(|node| !self.out.editing.contains_key(&node))
        {
            let mut styles = HashMap::new();
            let spans = self
                .out
                .flows
                .selection_spans(document, sel.anchor, sel.focus);
            let layer = |owner| {
                *styles.entry(owner).or_insert_with(|| {
                    let colors = colors(document, owner);
                    Layer {
                        ink: Some((colors.ink, colors.inactive_ink)),
                        background: Some((colors.background, colors.inactive_background)),
                        line: None,
                    }
                })
            };
            collect(document, spans, usize::MAX, layer, &mut highlighted);
        }

        self.out.marks.paragraphs.extend(highlighted.paragraphs);
        for (line, mut pieces) in highlighted.lines {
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
                    self.out.marks.extras.push(id);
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
                    self.paint_highlighted_text(id, &pieces, &mut children);
                }
            }
            children.append(&mut backgrounds);
            self.fragments.nodes.get_mut(&line).unwrap().children = children.into_boxed_slice();
        }
    }

    fn paint_highlighted_text(
        &mut self,
        id: FragmentId,
        pieces: &[Piece],
        children: &mut Vec<FragmentId>,
    ) {
        let text = &self.fragments.nodes[&id];
        let FragmentContent::Text(runs) = &text.content else {
            return;
        };
        let pieces: Vec<_> = pieces
            .iter()
            .filter(|piece| {
                runs.iter()
                    .any(|r| r.source_ranges.iter().any(|s| s.node == piece.node))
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
                self.out.marks.extras.push(part.id);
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
