// SPDX-License-Identifier: MIT
//! The ink overflow of group fragments, which lets paint skip the groups
//! that cannot reach the screen.
use vellium_types::{
    Point, Rect,
    fragment::{
        BorderStyle, Edges, Fragment, FragmentContent, FragmentId, FragmentKind, Fragments,
        PathCommand, PositionKind,
    },
};

use super::inset;
use crate::text_flow::union;

/// What the fragments below group `id` paint, in its space. A group below it
/// gives its own ink. `None` when something there has no bounds.
pub(super) fn group_ink(nodes: &Fragments, id: FragmentId) -> Option<Rect> {
    let mut ink: Option<Rect> = None;
    let mut add = |rect: Rect| ink = Some(ink.map_or(rect, |ink| union(ink, rect)));
    let mut pending = nodes
        .get(&id)
        .map_or_else(Vec::new, |group| group.children.to_vec());
    while let Some(id) = pending.pop() {
        let Some(fragment) = nodes.get(&id) else {
            continue;
        };
        if fragment.kind == FragmentKind::Group {
            let below = fragment.ink_overflow()?;
            add(Rect {
                origin: fragment.border_box.origin.offset(below.origin),
                size: below.size,
            });
            continue;
        }
        paints(fragment, &mut add)?;
        pending.extend(fragment.children.iter().copied());
    }
    Some(ink.unwrap_or_default())
}

/// Gives the groups above `changed` their ink again, after their paint
/// changed without a layout of the group.
pub(crate) fn refresh(nodes: &mut Fragments, changed: &[FragmentId]) {
    for &id in changed {
        let mut parent = nodes.get(&id).and_then(|fragment| fragment.parent);
        while let Some(group) = parent.and_then(|id| nodes.get(&id)) {
            let id = group.id;
            parent = group.parent;
            if group.kind == FragmentKind::Group {
                let ink = group_ink(nodes, id);
                if group.ink_overflow() != ink {
                    nodes
                        .get_mut(&id)
                        .expect("a group above a fragment")
                        .set_ink_overflow(ink);
                }
            }
        }
    }
}

/// Adds where a fragment paints itself. `None` when that has no bounds.
fn paints(fragment: &Fragment, add: &mut impl FnMut(Rect)) -> Option<()> {
    let style = &fragment.style;
    let properties = &style.properties;
    // An embedded document keeps its place in the frame even out of view,
    // for its caret, IME area and captured pointer.
    if fragment.kind == FragmentKind::EmbeddedDocument
        || !properties.transform.is_empty()
        || !properties.filters.is_empty()
        || !properties.backdrop_filters.is_empty()
        || !properties.animations.is_empty()
        || style.stacking.position == PositionKind::Fixed
    {
        return None;
    }
    let grow = |rect: Rect, by: f32| {
        inset(
            rect,
            Edges {
                top: -by,
                right: -by,
                bottom: -by,
                left: -by,
            },
        )
    };
    let shift = |rect: Rect, by: Point| Rect {
        origin: rect.origin.offset(by),
        size: rect.size,
    };
    let border = fragment.border_box;
    add(border);
    add(fragment.scrollable_overflow);
    // Paint draws a shadow out to its spread and twice its blur.
    for shadow in style.art.box_shadows.iter().filter(|shadow| !shadow.inset) {
        add(shift(
            grow(border, shadow.spread + 2.0 * shadow.blur),
            shadow.offset,
        ));
    }
    let outline = style.box_paint.outline;
    if outline.side.style != BorderStyle::None {
        add(grow(border, (outline.width + outline.offset).max(0.0)));
    }
    match &fragment.content {
        FragmentContent::Text(runs) => {
            // Glyphs can leave their box; paint allows them the same margin.
            let (mut left, mut top) = (border.origin.x, border.origin.y);
            let (mut right, mut bottom) = (border.max_x(), border.max_y());
            for glyph in runs.iter().flat_map(|run| &run.glyphs) {
                left = left.min(glyph.position.x);
                right = right.max(glyph.position.x);
                top = top.min(glyph.position.y);
                bottom = bottom.max(glyph.position.y);
            }
            let text = Rect::new(left, top, right - left, bottom - top);
            let text = grow(text, 4.0 * border.size.height.max(16.0));
            add(text);
            for shadow in &style.art.text_shadows {
                add(shift(grow(text, 2.0 * shadow.blur), shadow.offset));
            }
        }
        FragmentContent::Svg(svg) => {
            // Paths are drawn from the content box, which paint may round to
            // a whole pixel, through their own transforms.
            let origin = inset(inset(border, fragment.border), fragment.padding).origin;
            for path in &svg.paths {
                let mut bounds: Option<Rect> = None;
                let mut point = |origin: Point| {
                    let point = Rect {
                        origin,
                        size: Default::default(),
                    };
                    bounds = Some(bounds.map_or(point, |bounds| union(bounds, point)));
                };
                for command in path.commands.iter() {
                    match *command {
                        PathCommand::Move(to) | PathCommand::Line(to) => point(to),
                        PathCommand::Quad { control, to } => {
                            point(control);
                            point(to);
                        }
                        PathCommand::Cubic {
                            control1,
                            control2,
                            to,
                        } => {
                            point(control1);
                            point(control2);
                            point(to);
                        }
                        PathCommand::Close => {}
                    }
                }
                let Some(bounds) = bounds else {
                    continue;
                };
                let stroke = path.stroke.as_ref().map_or(0.0, |stroke| {
                    stroke.width * stroke.miter_limit.max(1.0) * 0.5
                });
                let bounds = grow(bounds, stroke);
                let m = path.transform;
                if m[0][3] != 0.0 || m[1][3] != 0.0 || m[3][3] != 1.0 {
                    return None;
                }
                let corners = [
                    bounds.origin,
                    Point {
                        x: bounds.max_x(),
                        y: bounds.origin.y,
                    },
                    Point {
                        x: bounds.origin.x,
                        y: bounds.max_y(),
                    },
                    Point {
                        x: bounds.max_x(),
                        y: bounds.max_y(),
                    },
                ]
                .map(|p| Rect {
                    origin: Point {
                        x: origin.x + m[0][0] * p.x + m[1][0] * p.y + m[3][0],
                        y: origin.y + m[0][1] * p.x + m[1][1] * p.y + m[3][1],
                    },
                    size: Default::default(),
                });
                add(grow(corners.into_iter().reduce(union)?, 1.0));
            }
        }
        _ => {}
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Instant};

    use vellium_types::{
        NodeId,
        fragment::{
            AnimatedValue, AnimationDirection, AnimationFill, AnimationKeyframe,
            CompositorAnimation, Easing, PaintValues,
        },
    };

    use super::*;

    #[test]
    fn a_group_has_no_bounds_while_a_fragment_below_it_animates() {
        let (root, group, block) = (FragmentId(1), FragmentId(2), FragmentId(3));
        let fragment = |id, kind, parent, rect| {
            super::super::simple_fragment(
                id,
                NodeId::NONE,
                kind,
                parent,
                rect,
                0.0,
                Arc::new(PaintValues::default()),
            )
        };
        let mut nodes = Fragments::default();
        let mut outer = fragment(
            group,
            FragmentKind::Group,
            root,
            Rect::new(0.0, 100.0, 50.0, 20.0),
        );
        outer.children = Box::new([block]);
        nodes.insert(group, outer);
        let inner = Rect::new(0.0, 0.0, 50.0, 20.0);
        nodes.insert(block, fragment(block, FragmentKind::Box, group, inner));
        let mut set = |animations: Box<[CompositorAnimation]>| {
            let fragment = nodes.get_mut(&block).unwrap();
            Arc::make_mut(&mut fragment.style).properties.animations = animations;
            refresh(&mut nodes, &[block]);
            nodes[&group].ink_overflow()
        };
        assert_eq!(set(Box::default()), Some(inner));
        let moving = CompositorAnimation {
            id: 1,
            start: Instant::now(),
            delay_seconds: 0.0,
            duration: std::time::Duration::from_secs(1),
            iterations: f64::INFINITY,
            direction: AnimationDirection::Normal,
            fill: AnimationFill::None,
            keyframes: Box::new([AnimationKeyframe {
                offset: 1.0,
                value: AnimatedValue::Opacity(0.5),
                easing: Easing::Linear,
            }]),
        };
        assert_eq!(set(Box::new([moving])), None);
        assert_eq!(set(Box::default()), Some(inner));
    }
}
