// SPDX-License-Identifier: MIT
//! Backgrounds that take more than their box to draw: the text they are clipped
//! to, or property nodes of their own.

use std::ops::Range;

use rustc_hash::FxHashSet;
use vellium_types::{NodeId, fragment::Attachment};

use crate::{input::*, stacking::PaintFragment};

/// Whether a background is clipped to the text in the box.
pub(crate) fn clips_to_text(style: &PaintValues) -> bool {
    style.background_clip == BoxArea::Text && style.background.rgba[3] > 0.0
        || (style.background_layers.iter()).any(|layer| layer.area == BoxArea::Text)
}

/// Whether the background or the mask of a box draws the text in it.
pub(crate) fn draws_text(style: &PaintValues) -> bool {
    let layers = style.mask.iter().flatten();
    clips_to_text(style)
        || layers
            .into_iter()
            .any(|layer| layer.area == Some(BoxArea::Text))
}

/// Whether the decoration of a box adds property nodes as it is drawn.
pub(crate) fn adds_nodes(style: &PaintValues) -> bool {
    let layers = &style.background_layers;
    clips_to_text(style)
        || layers.iter().any(|layer| {
            layer.layer.blend != BlendMode::Normal || layer.layer.attachment != Attachment::Scroll
        })
        // It can have a clip, as part of an inline box.
        || style.border_image.is_some()
        || style.mask.is_some()
}

/// The box of the root element, which places the background images of the
/// canvas.
pub(crate) fn canvas_box(fragments: &[PaintFragment]) -> Option<&Fragment> {
    let viewport = fragments.first()?;
    fragments[1..]
        .iter()
        .map(|paint| &*paint.fragment)
        .find(|fragment| fragment.parent == Some(viewport.id) && fragment.kind == FragmentKind::Box)
}

/// Whether the canvas looks different when this box has another size.
pub(crate) fn places_canvas(fragments: &[PaintFragment], index: usize) -> bool {
    let viewport = &fragments[0].fragment;
    !viewport.style.background_layers.is_empty()
        && canvas_box(fragments).is_some_and(|fragment| fragment.id == fragments[index].id)
}

/// An inline box has what is in it next to it in its line, unless it is
/// positioned.
fn is_beside_text(fragment: &Fragment) -> bool {
    fragment.kind == FragmentKind::Box
        && fragment.style.display == Display::Inline
        && fragment.children.is_empty()
}

/// The fragments among which the text of a box is.
pub(crate) fn around_text(fragments: &[PaintFragment], index: usize) -> Range<usize> {
    let fragment = &*fragments[index].fragment;
    let start = if is_beside_text(fragment) {
        (0..index)
            .rfind(|&at| Some(fragments[at].id) == fragment.parent)
            .unwrap_or(index)
    } else {
        index
    };
    let mut inside = FxHashSet::from_iter([fragments[start].id]);
    let below = fragments[start + 1..].iter().take_while(|paint| {
        let below = (paint.fragment.parent).is_some_and(|parent| inside.contains(&parent));
        if below {
            inside.insert(paint.id);
        }
        below
    });
    start..start + 1 + below.count()
}

/// Whether a box has others in it that are positioned or make a stacking
/// context.
pub(crate) fn has_layers(fragments: &[PaintFragment], index: usize) -> bool {
    let mut inside = FxHashSet::from_iter([fragments[index].id]);
    let below = fragments[index + 1..].iter().take_while(|paint| {
        let below = (paint.fragment.parent).is_some_and(|parent| inside.contains(&parent));
        if below {
            inside.insert(paint.id);
        }
        below
    });
    below
        .map(|paint| &paint.fragment.style)
        .any(|style| style.position != Position::Static || style.creates_context())
}

/// The visible text in a box, where it is without any transforms and scrolling.
/// As in Chromium it has that of all boxes in it that are in its flow, but not
/// the bullets of lists.
pub(crate) fn texts_in<'a>(
    fragments: &'a [PaintFragment],
    index: usize,
    mirror: &dyn MirrorRead,
) -> Vec<&'a Fragment> {
    let own = &*fragments[index].fragment;
    let beside = is_beside_text(own);
    let range = around_text(fragments, index);
    let mut inside = FxHashSet::from_iter([fragments[range.start].id]);
    let mut texts: Vec<&Fragment> = Vec::new();
    for paint in &fragments[range.start + 1..range.end] {
        let fragment = &*paint.fragment;
        let style = &fragment.style;
        let placed = matches!(style.position, Position::Absolute | Position::Fixed)
            || style.top_layer.is_some();
        if placed
            || !fragment
                .parent
                .is_some_and(|around| inside.contains(&around))
        {
            continue;
        }
        inside.insert(paint.id);
        if !style.visible
            || !matches!(fragment.content, FragmentContent::Text(_))
            || beside && !is_in(mirror, fragment.owner, own.owner)
        {
            continue;
        }
        // A highlight splits a text into parts that each draw all of it, cut off
        // where they end.
        let again = texts.last().is_some_and(|last| {
            style.clip.is_some()
                && last.style.clip.is_some()
                && (last.owner, last.parent, last.border_box)
                    == (fragment.owner, fragment.parent, fragment.border_box)
        });
        if !again {
            texts.push(fragment);
        }
    }
    texts
}

fn is_in(mirror: &dyn MirrorRead, node: NodeId, ancestor: NodeId) -> bool {
    std::iter::successors(Some(node), |&node| mirror.parent(node)).any(|node| node == ancestor)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use vellium_types::{Point, Rect, fragment as css, render::ResourceSeq};

    use super::*;
    use crate::{ClipShape, Compose, Frame, Primitive, TransformId, build_frame, hit_test_tree};

    struct Elements;

    impl css::MirrorRead for Elements {
        fn document(&self) -> NodeId {
            NodeId::from_raw(1)
        }
        fn node(&self, id: NodeId) -> Option<css::NodeRead<'_>> {
            (!id.is_none()).then(|| css::NodeRead {
                kind: css::NodeKind::Element,
                links: Default::default(),
                name: None,
                attrs: Vec::new(),
                text: None,
                state: Default::default(),
                own: Default::default(),
                descendants: Default::default(),
                listeners: Default::default(),
            })
        }
        fn atom(&self, _: css::AtomId) -> Option<&[u16]> {
            None
        }
    }

    fn fragment(id: u64, parent: Option<u64>, children: &[u64], rect: Rect) -> css::Fragment {
        let parent = parent.map(FragmentId);
        css::Fragment {
            id: FragmentId(id),
            owner: NodeId::from_raw(id as u32 + 1),
            kind: match parent {
                None => FragmentKind::Viewport,
                Some(_) => FragmentKind::Box,
            },
            parent,
            containing_block: parent,
            children: children.iter().copied().map(FragmentId).collect(),
            border_box: rect,
            padding: Default::default(),
            border: Default::default(),
            margin: Default::default(),
            first_baseline: None,
            last_baseline: None,
            scrollable_overflow: rect,
            scroll: None,
            sticky: None,
            content: css::FragmentContent::None,
            style: Arc::default(),
        }
    }

    fn frame(fragments: Vec<css::Fragment>) -> Frame {
        let tree = css::FragmentTree {
            root: FragmentId(1),
            ime_area: None,
            caret: None,
            nodes: fragments.into_iter().map(|f| (f.id, f)).collect(),
            generation: 0,
            scroll_revision: 0,
        };
        build_frame(&tree, &Elements, ResourceSeq(0), 1.0).unwrap()
    }

    fn style(fragment: &mut css::Fragment) -> &mut css::PaintValues {
        let style = Arc::make_mut(&mut fragment.style);
        style.stacking.display = css::DisplayKind::Block;
        style
    }

    fn gradient(clip: css::BackgroundClip, attachment: Attachment) -> css::BackgroundLayer {
        css::BackgroundLayer {
            image: css::BackgroundImage::Gradient(Arc::new(css::Gradient {
                geometry: css::GradientGeometry::Linear { angle_radians: 0.0 },
                space: css::ColorSpace::Srgb,
                hue: css::HueInterpolation::Shorter,
                stops: [css::PaintColor::BLACK, css::PaintColor::TRANSPARENT]
                    .map(|color| css::GradientStop::Color {
                        position: None,
                        color,
                    })
                    .into(),
                repeating: false,
            })),
            origin: css::GeometryBox::Padding,
            clip,
            size: css::ImageSize::Explicit([None; 2]),
            position: Default::default(),
            repeat: [css::Repeat::Repeat; 2],
            attachment,
            blend: Default::default(),
        }
    }

    const PAGE: Rect = Rect {
        origin: Point { x: 0.0, y: 0.0 },
        size: vellium_types::Size {
            width: 200.0,
            height: 200.0,
        },
    };

    #[test]
    fn a_background_shows_in_the_text_in_flow_and_not_in_positioned_boxes() {
        let place = Rect::new(10.0, 10.0, 80.0, 20.0);
        let mut text = [3, 4, 5].map(|id| {
            let parent = if id == 5 { 6 } else { 2 };
            let mut text = fragment(id, Some(parent), &[], place);
            text.kind = FragmentKind::Text;
            text.content = css::FragmentContent::Text(Box::new([css::PositionedRun {
                font: vellium_types::render::FontInstanceId(id),
                scale: 1.0,
                baseline: 25.0,
                bidi_level: 0,
                glyphs: Box::new([css::PositionedGlyph {
                    glyph_id: 1,
                    position: Point { x: 12.0, y: 25.0 },
                    cluster: 0,
                }]),
                source_ranges: Default::default(),
                decoration_spans: Box::default(),
                outlines: None,
                filled: false,
            }]));
            text
        });
        style(&mut text[1]).stacking.visibility = css::Visibility::Hidden;
        let mut positioned = fragment(6, Some(2), &[5], place);
        style(&mut positioned).stacking.position = css::PositionKind::Absolute;
        let mut own = fragment(2, Some(1), &[3, 4, 6], place);
        style(&mut own).box_paint.backgrounds = Box::new(
            [css::BackgroundClip::Border, css::BackgroundClip::Text]
                .map(|clip| gradient(clip, Attachment::Scroll)),
        );
        let root = fragment(1, None, &[2], PAGE);
        let frame = frame([vec![root, own, positioned], text.into()].concat());
        let effects = &frame.property_trees.effects;
        let mask = effects
            .iter()
            .position(|effect| effect.compose == Compose::Masks)
            .unwrap();
        let group = effects[mask].parent;
        let of = |effect: usize| {
            let items = frame.display_list.iter();
            items.filter(move |item| item.properties.effect.0 as usize == effect)
        };
        assert_eq!(of(group.0 as usize).count(), 1);
        let fonts: Vec<_> = of(mask)
            .filter_map(|item| match &item.primitive {
                Primitive::GlyphRun(run) => Some(run.glyphs[0].0.font.0),
                _ => None,
            })
            .collect();
        assert_eq!(fonts, [3]);
        // Without any text in view the mask still has something to clear by.
        assert_eq!(of(mask).count(), 2);
        // The other layer has the same slot whatever text there is.
        let mut slots = of(0).map(|item| item.id);
        assert!(slots.any(|id| id == crate::ItemId(FragmentId(2), 6)));
    }

    #[test]
    fn a_fixed_background_stays_in_the_viewport_unless_a_transform_is_around() {
        for turned in [false, true] {
            let place = Rect::new(10.0, 300.0, 50.0, 50.0);
            let mut own = fragment(3, Some(2), &[], place);
            style(&mut own).box_paint.backgrounds =
                Box::new([gradient(css::BackgroundClip::Border, Attachment::Fixed)]);
            let mut around = fragment(2, Some(1), &[3], place);
            if turned {
                style(&mut around).properties.transform = Box::new([css::Transform::Scale {
                    x: 1.0,
                    y: 1.0,
                    z: 1.0,
                }]);
            }
            let mut root = fragment(1, None, &[2], PAGE);
            root.scroll = Some(Box::new(css::ScrollFrame {
                owner: root.owner,
                offset: Point { x: 0.0, y: 200.0 },
                generation: 1,
                moved: Default::default(),
                scrollport: PAGE,
                content: Rect::new(0.0, 0.0, 200.0, 900.0),
                pixel: [0.0; 2],
                gutter: Default::default(),
                scroll_x: true,
                scroll_y: true,
                clip_x: true,
                clip_y: true,
            }));
            let frame = frame(vec![root, around, own]);
            let [item] = &frame.display_list[..] else {
                panic!("one layer, not {:?}", frame.display_list);
            };
            let Primitive::BackgroundImage { origin, .. } = &item.primitive else {
                panic!("a background, not {item:?}");
            };
            let clip = &frame.property_trees.clips[item.properties.clip.0 as usize];
            if turned {
                assert_eq!(*origin, place);
                assert_ne!(item.properties.transform, TransformId(0));
            } else {
                assert_eq!((*origin, item.properties.transform), (PAGE, TransformId(0)));
                assert_ne!(clip.space, TransformId(0), "the box scrolls over it");
                assert!(matches!(clip.shape, Some(ClipShape::RoundedRect(_))));
            }
        }
    }

    /// A scroller over most of the page with rows, and the layers of its mask.
    fn masked_list(offset: f32, layers: Vec<css::MaskLayer>) -> crate::CommittedFrame {
        let port = Rect::new(20.0, 20.0, 160.0, 160.0);
        let rows: Vec<u64> = (3..23).collect();
        let mut list = fragment(2, Some(1), &rows, port);
        style(&mut list).properties.mask = Some(layers.into());
        list.scroll = Some(Box::new(css::ScrollFrame {
            owner: list.owner,
            offset: Point { x: 0.0, y: offset },
            generation: 1,
            pixel: [0.0; 2],
            moved: Default::default(),
            scrollport: port,
            content: Rect::new(20.0, 20.0, 160.0, 800.0),
            gutter: Default::default(),
            scroll_x: false,
            scroll_y: true,
            clip_x: true,
            clip_y: true,
        }));
        let row = |id: u64| {
            let place = Rect::new(20.0, 20.0 + 40.0 * (id - 3) as f32, 160.0, 30.0);
            let mut row = fragment(id, Some(2), &[], place);
            style(&mut row).art.background_color = css::PaintColor::BLACK;
            row
        };
        let mut all = vec![fragment(1, None, &[2], PAGE), list];
        all.extend(rows.iter().copied().map(row));
        crate::CommittedFrame {
            id: vellium_types::render::FrameId(1),
            viewport: vellium_types::render::Viewport {
                css: PAGE.size,
                device: [200, 200],
                scale: 1.0,
                epoch: 1,
            },
            frame: frame(all),
            publication: None,
            drag_overlay: None,
            debug: None,
        }
    }

    fn fade(angle_radians: f32, compose: css::MaskCompose) -> css::MaskLayer {
        let mut layer = gradient(css::BackgroundClip::Border, Attachment::Scroll);
        let css::BackgroundImage::Gradient(gradient) = &mut layer.image else {
            unreachable!()
        };
        let stop = |alpha, px, fraction| css::GradientStop::Color {
            position: Some(css::StopPosition::Length(css::LengthPercentage {
                px,
                fraction,
            })),
            color: css::PaintColor {
                alpha,
                ..css::PaintColor::BLACK
            },
        };
        let shape = Arc::make_mut(gradient);
        shape.geometry = css::GradientGeometry::Linear { angle_radians };
        shape.stops = Box::new([
            stop(0.0, 0.0, 0.0),
            stop(1.0, 20.0, 0.0),
            stop(1.0, -20.0, 1.0),
            stop(0.0, 0.0, 1.0),
        ]);
        css::MaskLayer {
            clip: Some(css::BackgroundClip::Border),
            bounded: true,
            compose,
            image: Some(layer),
        }
    }

    #[test]
    fn a_list_that_fades_out_draws_only_its_ends_when_it_scrolls() {
        let down = std::f32::consts::PI;
        let redrawn = |layers: Vec<css::MaskLayer>| {
            let frames = [0.0, 10.0].map(|offset| masked_list(offset, layers.clone()));
            let [old, next] = &frames;
            let viewport = old.viewport;
            let scrolled = crate::scrolled(old, viewport, &next.frame, ResourceSeq(0)).unwrap();
            assert_eq!(scrolled.by, [0, -10]);
            scrolled.redraw
        };
        // Both ends as they are now, and where the pixels of the last frame went.
        let ends = redrawn(vec![fade(down, css::MaskCompose::Over)]);
        assert!(ends.iter().all(|area| area.size.width == 160.0));
        let middle = Rect::new(20.0, 43.0, 160.0, 104.0);
        assert!(
            ends.iter().all(|area| area.intersection(&middle).is_none()),
            "{ends:?}"
        );
        let covers = |areas: &[Rect], y: f32| {
            let holds = |area: &Rect| area.origin.y <= y && y < area.max_y();
            areas.iter().any(holds)
        };
        for y in [20.0, 39.0, 161.0, 179.0] {
            assert!(covers(&ends, y), "{y}: {ends:?}");
        }
        // The sides fade too.
        let all = redrawn(vec![
            fade(down, css::MaskCompose::Over),
            fade(down / 2.0, css::MaskCompose::In),
        ]);
        assert!(covers(&all, 100.0));
        let middle = Rect::new(43.0, 43.0, 114.0, 104.0);
        assert!(
            all.iter().all(|area| area.intersection(&middle).is_none()),
            "{all:?}"
        );
        // Nothing is known about what is left of a hole.
        let hole = redrawn(vec![
            fade(down, css::MaskCompose::Over),
            fade(down, css::MaskCompose::Out),
        ]);
        assert!(
            hole.iter().any(|area| area.size.height == 160.0),
            "{hole:?}"
        );
    }

    #[test]
    fn a_masked_box_takes_hits_where_it_is_and_not_around_it() {
        for (clip, out) in [(Some(css::BackgroundClip::Content), None), (None, Some(4))] {
            let mut layer = fade(0.0, css::MaskCompose::Over);
            layer.clip = clip;
            let mut own = fragment(2, Some(1), &[3], Rect::new(20.0, 20.0, 60.0, 60.0));
            style(&mut own).properties.mask = Some([layer].into());
            let inner = fragment(3, Some(2), &[], Rect::new(50.0, 30.0, 60.0, 10.0));
            let owners = [own.owner, inner.owner];
            let frame = frame(vec![fragment(1, None, &[2], PAGE), own, inner]);
            let hit = |x, y| hit_test_tree(&frame.hit_test, &frame.property_trees, Point { x, y });
            assert_eq!(hit(21.0, 21.0), Some(owners[0]), "where nothing shows too");
            assert_eq!(hit(60.0, 35.0), Some(owners[1]));
            assert_eq!(hit(100.0, 35.0), out.map(NodeId::from_raw));
        }
    }

    #[test]
    fn hits_follow_the_clip_property_and_a_path() {
        let mut own = fragment(2, Some(1), &[], Rect::new(20.0, 20.0, 60.0, 60.0));
        let properties = &mut style(&mut own).properties;
        properties.clip_rect = Some(Rect::new(10.0, 0.0, 50.0, 60.0));
        properties.clip = Some(css::Clip {
            reference_box: css::GeometryBox::Border,
            shape: css::ClipShape::Path {
                commands: [
                    css::PathCommand::Move(Point { x: 0.0, y: 0.0 }),
                    css::PathCommand::Line(Point { x: 60.0, y: 0.0 }),
                    css::PathCommand::Line(Point { x: 0.0, y: 60.0 }),
                    css::PathCommand::Close,
                ]
                .into(),
                fill_rule: css::FillRule::NonZero,
            },
        });
        let owner = own.owner;
        let frame = frame(vec![fragment(1, None, &[2], PAGE), own]);
        let hit = |x, y| hit_test_tree(&frame.hit_test, &frame.property_trees, Point { x, y });
        assert_eq!(hit(35.0, 30.0), Some(owner));
        assert_eq!(hit(25.0, 30.0), None, "left of the rectangle");
        assert_eq!(hit(70.0, 70.0), None, "past the path");
    }
}
