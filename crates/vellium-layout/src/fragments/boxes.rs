// SPDX-License-Identifier: MIT
use std::sync::Arc;

use style::values::specified::box_::Overflow;
use vellium_types::{
    Point, Rect, Size,
    fragment::{
        BackgroundClip, DisplayKind, Edges, Fragment, FragmentContent, FragmentId, FragmentKind,
        PaintColor, PaintValues, PointerEvents, PositionKind, ResizeGrip, ScrollFrame,
        StackingValues, StickyConstraints, Visibility,
    },
};

use super::referred::refers;
use super::{Emitter, edges, inset, untransformed};
use crate::{
    Id, editing, paint,
    relative::Mover,
    svg::{Reference, Sources},
    tree::{BoxNode, Content, Context, Replacement},
};

/// What is new about a box since its fragment was made.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum New {
    /// Only its place. The fragment keeps its paint values and content.
    Place,
    /// It was laid out again, and can have come out the same.
    Layout,
    All,
}

fn resize_grip(node: &BoxNode, multiline: bool) -> Option<ResizeGrip> {
    let css = node.css.as_ref()?;
    // Of the replaced boxes only frames have one.
    if let Content::Replaced(replaced) = &node.content
        && !matches!(replaced.1, Replacement::IFrame)
    {
        return None;
    }
    // Chromium turns `overflow: visible` on a textarea into `auto`.
    let scrolls =
        |overflow: Overflow| overflow.is_scrollable() || multiline && overflow == Overflow::Visible;
    let [x, y] = node
        .used_overflow
        .unwrap_or([*css.get_overflow_x(), *css.get_overflow_y()]);
    (css.get_box().resize != style::values::computed::Resize::None && scrolls(x) && scrolls(y))
        .then_some(if node.style.direction.is_rtl() {
            ResizeGrip::Left
        } else {
            ResizeGrip::Right
        })
}

/// Leaves out what does not apply to a table row or row group. As in Chromium,
/// only its cells take hits.
fn row_paint(style: &mut PaintValues) {
    style.box_paint.overflow = Default::default();
    style.interaction.pointer_events = PointerEvents::None;
    if style.stacking.visibility != Visibility::Visible {
        // Chromium leaves out the outline, but not the shadows and what shows of
        // the background in visible cells.
        style.stacking.visibility = Visibility::Visible;
        style.box_paint.outline = Default::default();
    }
}

/// Leaves only the background of a table column, which is all it draws.
fn column_paint(style: &mut PaintValues) {
    let paint = std::mem::take(style);
    style.stacking.display = DisplayKind::Block;
    style.interaction.pointer_events = PointerEvents::None;
    style.art.color = paint.art.color;
    style.art.background_color = paint.art.background_color;
    style.box_paint.backgrounds = paint.box_paint.backgrounds;
    style.box_paint.background_clip = paint.box_paint.background_clip;
}

/// Leaves out what the inner box of a table with captions draws.
fn captioned_paint(style: &mut PaintValues) {
    style.box_paint.overflow = Default::default();
    style.box_paint.backgrounds = Default::default();
    style.box_paint.border = Default::default();
    style.art.background_color = PaintColor::TRANSPARENT;
    style.art.box_shadows = Default::default();
}

/// Leaves only what the inner box of a table with captions draws.
fn inner_table_paint(style: &mut PaintValues) {
    style.properties = Default::default();
    style.stacking = StackingValues {
        display: DisplayKind::Block,
        visibility: style.stacking.visibility,
        ..Default::default()
    };
    style.box_paint.outline = Default::default();
}

impl Emitter<'_, '_> {
    /// What an inline SVG draws in its box.
    fn drawing(
        &mut self,
        node: Id,
        references: &mut Vec<Reference>,
    ) -> Option<Arc<vellium_types::fragment::SvgGeometry>> {
        let data = &self.tree[node];
        let Content::Replaced(replaced) = &data.content else {
            return None;
        };
        if !matches!(replaced.1, Replacement::Svg) {
            return None;
        }
        let (owner, layout) = (data.owner, data.layout);
        let rect = Rect::new(0.0, 0.0, layout.size.width, layout.size.height);
        let content = inset(inset(rect, edges(layout.border)), edges(layout.padding));
        let clipped = data
            .css
            .as_ref()
            .is_none_or(|css| *css.get_overflow_x() != Overflow::Visible);
        let sources = Sources {
            document: self.document,
            cascade: self.cascade,
            fonts: self.tree.fonts,
            images: self.images,
        };
        let (xml, named) = crate::svg::markup(sources, owner, content.size);
        references.extend(named);
        let images = &mut *self.images;
        let drawing = self.drawings.entry(xml).or_insert_with_key(|xml| {
            Arc::new(vellium_assets::svg_geometry(xml, clipped, images).unwrap_or_default())
        });
        Some(Arc::clone(drawing))
    }

    /// Whether the fragment of a plain box has this geometry already. Its paint
    /// values go by that and by the style, which is the same.
    fn has_fragment(&self, new: &Fragment) -> bool {
        self.fragments.nodes.get(&new.id).is_some_and(|old| {
            old.parent == new.parent
                && old.containing_block == new.containing_block
                && old.border_box == new.border_box
                && old.border == new.border
                && old.padding == new.padding
                && old.margin == new.margin
                && old.first_baseline == new.first_baseline
                && old.last_baseline == new.last_baseline
                && old.scrollable_overflow == new.scrollable_overflow
                && old.scroll == new.scroll
                && old.sticky == new.sticky
        })
    }

    /// Makes a box's own fragment.
    pub(super) fn emit_box(
        &mut self,
        node: Id,
        id: FragmentId,
        origin: Point,
        context: Context,
        new: New,
    ) {
        let repaint = new != New::Place;
        let canvas = (self.tree[node].kind == FragmentKind::Viewport).then(|| self.canvas(node));
        let paints = repaint || !self.fragments.nodes.contains_key(&id);
        let mut references = Vec::new();
        let drawing = paints
            .then(|| self.drawing(node, &mut references))
            .flatten();
        let named = self.tree[node].css.clone().filter(|_| paints);
        let mut referred = named.map(|css| {
            let data = &self.tree[node];
            let (owner, size) = (data.owner, data.layout.size);
            let size = Size {
                width: size.width,
                height: size.height,
            };
            self.refer(owner, &css, size, &mut references)
        });
        if paints && self.principals.get(&self.tree[node].owner) == Some(&node) {
            self.out.references.set(self.tree[node].owner, references);
        }
        let data = &self.tree[node];
        let owner = data.owner;
        let kind = data.kind;
        let layout = data.layout;
        let baseline = data.baselines;
        let rect = Rect {
            origin,
            size: Size {
                width: layout.size.width,
                height: layout.size.height,
            },
        };
        let part = match &data.content {
            Content::Part(part) => Some(part.index),
            _ => None,
        };
        let captioned = matches!(data.content, Content::Captioned);
        let table = match part {
            Some(_) => self.tree.boxes.table_of_cell(data),
            None => Some(node),
        };
        if let Some(Content::Table(table)) = table.map(|table| &self.tree[table].content) {
            crate::table::record_parts(table, part, id, rect, &mut self.out.table_parts);
        }
        if data.anonymous {
            self.out.anonymous.insert(id);
        }
        let layout_border = edges(layout.border);
        let gutter = data.gutter;
        let border = Edges {
            left: layout_border.left - gutter.left,
            right: layout_border.right - gutter.right,
            top: layout_border.top - gutter.top,
            bottom: layout_border.bottom - gutter.bottom,
        };
        let padding = edges(layout.padding);
        let margin = edges(layout.margin);
        let scrollport = inset(rect, layout_border);
        let content_box = inset(scrollport, padding);
        let overflow_rect = data.scrolled_overflow();
        let mut overflow = Rect::new(
            scrollport.origin.x + overflow_rect.left,
            scrollport.origin.y + overflow_rect.top,
            overflow_rect.right.max(scrollport.size.width) - overflow_rect.left,
            overflow_rect.bottom.max(scrollport.size.height) - overflow_rect.top,
        );
        let (mut overflow_x, mut overflow_y) =
            data.css
                .as_ref()
                .map_or((Overflow::Visible, Overflow::Visible), |css| {
                    // Paint containment clips to the padding box like
                    // `overflow: clip`.
                    let contained = |overflow| match overflow {
                        Overflow::Visible if crate::css::paint_containment(css) => Overflow::Clip,
                        overflow => overflow,
                    };
                    (
                        contained(*css.get_overflow_x()),
                        contained(*css.get_overflow_y()),
                    )
                });
        if let Some([x, y]) = data.used_overflow {
            (overflow_x, overflow_y) = (x, y);
        }
        if part.is_some() || captioned {
            (overflow_x, overflow_y) = (Overflow::Visible, Overflow::Visible);
        }
        let editable = matches!(
            &data.content,
            Content::Control(control)
                if matches!(control.kind, crate::controls::Kind::Field(_) | crate::controls::Kind::Multiline)
        );
        let multiline = matches!(&data.content, Content::Control(control)
            if control.kind == crate::controls::Kind::Multiline);
        let scrollport = if editable {
            overflow = content_box;
            for &child in &data.children {
                if let Content::Inline(inline) = &self.tree[child].content
                    && let Some(layout) = &inline.layout
                {
                    let location = self.tree[child].layout.location;
                    let origin = Point {
                        x: origin.x + location.x,
                        y: origin.y + location.y,
                    };
                    overflow = if multiline {
                        editing::textarea_overflow(layout, origin, content_box, padding)
                    } else {
                        editing::overflow(layout, origin, content_box, true)
                    };
                }
            }
            if multiline {
                if overflow_x == Overflow::Visible {
                    overflow_x = Overflow::Auto;
                }
                if overflow_y == Overflow::Visible {
                    overflow_y = Overflow::Auto;
                }
                scrollport
            } else {
                (overflow_x, overflow_y) = (Overflow::Hidden, Overflow::Clip);
                content_box
            }
        } else {
            scrollport
        };
        let scrolling = |overflow| {
            matches!(
                overflow,
                Overflow::Auto | Overflow::Scroll | Overflow::Hidden
            )
        };
        let pixel = 1.0 / self.tree.fonts.outline_scale;
        let old = self.fragments.nodes.get(&id);
        let is_viewport = kind == FragmentKind::Viewport;
        let scroll_x = is_viewport || scrolling(overflow_x);
        let scroll_y = is_viewport || scrolling(overflow_y);
        // A box that only clips keeps no offset, so a switch from scrolling
        // to clipping does not leave a stale one behind.
        let position = old
            .and_then(|old| old.scroll.as_deref())
            .filter(|_| scroll_x || scroll_y);
        let scroll =
            (is_viewport || overflow_x != Overflow::Visible || overflow_y != Overflow::Visible)
                .then(|| {
                    Box::new(ScrollFrame {
                        owner,
                        // The document reconciles offsets after fragment construction.
                        offset: position.map_or(Point::default(), |scroll| scroll.offset),
                        generation: position.map_or(0, |scroll| scroll.generation),
                        moved: position.map_or(Point::default(), |scroll| scroll.moved),
                        scrollport,
                        content: overflow,
                        // The caret at the end of a field takes the last part of a pixel.
                        pixel: [if editable { 0.0 } else { pixel }, pixel],
                        gutter,
                        scroll_x,
                        scroll_y,
                        clip_x: is_viewport || overflow_x != Overflow::Visible,
                        clip_y: is_viewport || overflow_y != Overflow::Visible,
                    })
                });
        let sticky = (data.style.position == taffy::Position::Sticky).then(|| {
            // As in Chromium it sticks inside of the padding of its scroller.
            let (target, padding) = std::iter::successors(data.parent, |&id| self.tree[id].parent)
                .filter_map(|id| self.fragments.nodes.get(&self.tree[id].emission.fragment?))
                .filter_map(|fragment| Some((fragment.scroll.as_deref()?, fragment.padding)))
                .find(|(scroll, _)| scroll.owner == context.scroll_owner)
                .map_or_else(Default::default, |(scroll, padding)| {
                    (inset(scroll.scrollport, padding).size, padding)
                });
            let resolve = |value: taffy::LengthPercentageAuto, basis| {
                value.resolve_to_option(basis, |handle, basis| {
                    self.tree.calcs.resolve(handle, basis)
                })
            };
            // Right in its scroller it goes as far as the content does.
            let scrolled = context
                .parent
                .and_then(|parent| self.fragments.nodes.get(&parent))
                .and_then(|parent| Some((parent, parent.scroll.as_deref()?)))
                .filter(|(_, scroll)| scroll.owner == context.scroll_owner)
                .map(|(parent, scroll)| inset(scroll.content, parent.padding));
            // Its margins stay in there too, but not the room that `auto` takes.
            let set = data.style.margin;
            let held = |style: taffy::LengthPercentageAuto, used: f32| {
                if style.is_auto() { 0.0 } else { used }
            };
            let margins = Edges {
                top: held(set.top, margin.top),
                right: held(set.right, margin.right),
                bottom: held(set.bottom, margin.bottom),
                left: held(set.left, margin.left),
            };
            Box::new(StickyConstraints {
                scroll_owner: context.scroll_owner,
                containing_rect: inset(scrolled.unwrap_or(context.content), margins),
                insets: Edges {
                    top: resolve(data.style.inset.top, target.height).map(|top| top + padding.top),
                    bottom: resolve(data.style.inset.bottom, target.height)
                        .map(|bottom| bottom + padding.bottom),
                    left: resolve(data.style.inset.left, target.width)
                        .map(|left| left + padding.left),
                    right: resolve(data.style.inset.right, target.width)
                        .map(|right| right + padding.right),
                },
            })
        });

        let mut fragment = Fragment {
            id,
            owner,
            kind,
            parent: context.parent,
            containing_block: context.containing,
            children: Box::default(),
            border_box: rect,
            padding,
            border,
            margin,
            first_baseline: baseline.first.map(|baseline| origin.y + baseline),
            last_baseline: baseline.last.map(|baseline| origin.y + baseline),
            scrollable_overflow: overflow,
            scroll,
            sticky,
            content: FragmentContent::None,
            style: Arc::clone(&self.empty_paint),
        };
        // What a style names elsewhere on the page can have changed, and got a new picture above.
        let is_plain = matches!(data.content, Content::Container)
            && data.legend.is_none()
            && !data.css.as_deref().is_some_and(refers);
        let is_same = new == New::Layout && is_plain && self.has_fragment(&fragment);
        if is_same && !cfg!(debug_assertions) {
            return;
        }
        let old = self.fragments.nodes.get(&id);
        let (style, content) = match old {
            Some(old) if !repaint => (Arc::clone(&old.style), old.content.clone()),
            _ => {
                let mut style = canvas.unwrap_or_else(|| {
                    data.css.as_ref().map_or_else(PaintValues::default, |css| {
                        paint::project(
                            css,
                            self.resources,
                            self.images,
                            paint::BoxSizes {
                                margin: inset(
                                    rect,
                                    Edges {
                                        top: -margin.top,
                                        right: -margin.right,
                                        bottom: -margin.bottom,
                                        left: -margin.left,
                                    },
                                )
                                .size,
                                border: rect.size,
                                padding: scrollport.size,
                                content: content_box.size,
                            },
                            referred.take().unwrap_or_default(),
                        )
                    })
                });
                style.properties.in_inline = data.in_inline;
                // As in Chromium the pointer finds only the text of a marker on a line.
                if kind == FragmentKind::Marker
                    && matches!(data.content, Content::Container)
                    && data
                        .parent
                        .is_some_and(|around| !self.tree[around].has_marker)
                {
                    style.interaction.pointer_events = PointerEvents::None;
                }
                if data
                    .anchored
                    .as_ref()
                    .is_some_and(|anchored| anchored.hidden)
                {
                    style.properties.clip_rect = Some(Rect::default());
                }
                if data.is_generated_inline() {
                    untransformed(&mut style.properties);
                }
                if part.is_some() {
                    row_paint(&mut style);
                }
                if matches!(data.content, Content::Column(_)) {
                    column_paint(&mut style);
                }
                if captioned {
                    captioned_paint(&mut style);
                }
                if self.tree.boxes.shares_borders(data) {
                    // The table draws them, and the backgrounds of the cells stay
                    // inside.
                    let paint = &mut style.box_paint;
                    paint.border = Default::default();
                    if matches!(data.content, Content::Container) {
                        let clips = paint.backgrounds.iter_mut().map(|layer| &mut layer.clip);
                        for clip in clips.chain([&mut paint.background_clip]) {
                            if *clip == BackgroundClip::Border {
                                *clip = BackgroundClip::Padding;
                            }
                        }
                    }
                }
                style.box_paint.scrollbars = data.scrollbars.clone();
                if let Some(overflow) = data.used_overflow {
                    style.box_paint.overflow = overflow.map(paint::overflow);
                }
                if !data.movers.is_empty() {
                    if style.stacking.position == PositionKind::Static {
                        style.stacking.position = PositionKind::Relative;
                        style.stacking.z_index = None;
                    }
                    let levels = data.movers.iter().filter_map(Mover::level);
                    style.stacking.inside = levels.collect();
                }
                style.box_paint.resize_grip =
                    resize_grip(data, self.document.html_element(owner) == Some("textarea"));
                style.stacking.flex_or_grid_item = context.flex_or_grid_item;
                style.stacking.floating &= !context.flex_or_grid_item;
                style.stacking.atomic = context.atomic;
                style.box_paint.background_propagated = self.out.propagation == Some(node);
                style.stacking.top_layer_order = self.document.top_layer_order(owner);
                if drawing.is_some()
                    && style.interaction.pointer_events == PointerEvents::None
                    && crate::svg_map::takes_pointer(self.document, owner)
                {
                    // The DOM asks which shape is hit, and goes on to what is
                    // below if there is none.
                    style.interaction.pointer_events = PointerEvents::Auto;
                }
                if data.anonymous && self.tree.has_captions(node) {
                    inner_table_paint(&mut style);
                }
                let state = self.document.control_state(owner);
                if let Some(css) = &data.css
                    && let Some(kind) = crate::controls::framed(self.document, owner, css)
                {
                    crate::controls::box_chrome(&mut style, border, kind, state);
                }
                let content = match &data.content {
                    Content::Control(control) => {
                        if control.native {
                            crate::controls::box_chrome(&mut style, border, control.kind, state);
                        }
                        crate::controls::control_art(
                            control,
                            state,
                            style.art.color,
                            rect,
                            content_box,
                            data.style.direction.is_rtl(),
                        )
                    }
                    Content::Replaced(replaced) => match &replaced.1 {
                        Replacement::Image(image) => {
                            let natural = crate::replaced_size(image.intrinsic, taffy::Size::NONE);
                            FragmentContent::Image {
                                key: image.key,
                                intrinsic_size: Size {
                                    width: natural.width,
                                    height: natural.height,
                                },
                            }
                        }
                        Replacement::Canvas(bitmap_size) => FragmentContent::Canvas {
                            id: owner,
                            bitmap_size: *bitmap_size,
                        },
                        Replacement::BrokenImage => crate::controls::broken_image(
                            content_box.size,
                            data.style.direction.is_rtl(),
                        ),
                        Replacement::Svg => {
                            FragmentContent::Svg(drawing.expect("the drawing of an SVG"))
                        }
                        Replacement::Marker(marker, _) => FragmentContent::Marker(*marker),
                        Replacement::IFrame | Replacement::EmptyImage => FragmentContent::None,
                    },
                    Content::Part(part)
                        if data
                            .css
                            .as_ref()
                            .is_some_and(|css| paint::has_background(css)) =>
                    {
                        FragmentContent::Cells(part.areas.as_slice().into())
                    }
                    Content::Column(column) => {
                        FragmentContent::Cells(column.areas.as_slice().into())
                    }
                    Content::Table(table) => table
                        .borders(self.tree)
                        .map_or(FragmentContent::None, FragmentContent::Collapsed),
                    _ => data
                        .legend
                        .as_ref()
                        .map_or(FragmentContent::None, |legend| {
                            FragmentContent::Legend(legend.gap)
                        }),
                };
                let style = match &data.css {
                    Some(css) => self.paints.boxed(css, style),
                    None => Arc::new(style),
                };
                (style, content)
            }
        };
        if is_same {
            let old = old.expect("the same fragment");
            debug_assert_eq!(old.style, style);
            return;
        }
        fragment.children = old.map_or_else(Box::default, |old| old.children.clone());
        fragment.style = style;
        fragment.content = content;
        if repaint {
            self.insert(fragment);
        } else {
            self.note_place(&fragment);
            self.fragments.nodes.insert(id, fragment);
        }
    }
}
