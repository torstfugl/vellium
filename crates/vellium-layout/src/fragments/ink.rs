// SPDX-License-Identifier: MIT
//! The ink overflow of group fragments, which lets paint skip the groups
//! that cannot reach the screen.
use rustc_hash::FxHashMap;
use vellium_types::{
    Point, Rect,
    fragment::{
        BorderStyle, Edges, Fragment, FragmentContent, FragmentId, FragmentKind, Fragments,
        FragmentsSeen, PathCommand, PositionKind,
    },
};

use super::inset;
use crate::text_flow::union;

/// The ink of each block right in a group, so that an edit in one block does
/// not go through the glyphs of all the others in its group.
#[derive(Debug, Default)]
pub(super) struct BlockInk {
    seen: FragmentsSeen,
    blocks: FxHashMap<FragmentId, Option<Rect>>,
}

impl BlockInk {
    /// [`group_ink`], which looks only at the blocks that changed.
    pub fn group(&mut self, nodes: &Fragments, id: FragmentId) -> Option<Rect> {
        self.follow(nodes);
        let children = nodes.get(&id).map_or(&[][..], |group| &group.children);
        let ink = joined(children.iter().map(|&child| {
            *self
                .blocks
                .entry(child)
                .or_insert_with(|| ink_below(nodes, vec![child]))
        }));
        debug_assert_eq!(ink, group_ink(nodes, id));
        ink
    }

    /// Forgets the blocks in which something changed.
    fn follow(&mut self, nodes: &Fragments) {
        let changes = nodes.changes_since(self.seen);
        if changes.is_none_or(|changes| changes.len() > self.blocks.len().max(256)) {
            self.blocks.clear();
        } else {
            for &id in changes.unwrap_or_default() {
                // One that is gone changed the children of its parent.
                let mut next = Some(id);
                while let Some(id) = next {
                    self.blocks.remove(&id);
                    next = nodes
                        .get(&id)
                        .and_then(|fragment| fragment.parent)
                        .filter(|parent| {
                            let parent = nodes.get(parent);
                            parent.is_some_and(|parent| parent.kind != FragmentKind::Group)
                        });
                }
            }
        }
        self.seen = nodes.seen();
    }
}

/// What the fragments below group `id` paint, in its space. A group below it
/// gives its own ink. `None` when something there has no bounds.
fn group_ink(nodes: &Fragments, id: FragmentId) -> Option<Rect> {
    let children = nodes.get(&id).map(|group| &group.children);
    joined(
        children
            .into_iter()
            .flatten()
            .map(|&child| ink_below(nodes, vec![child])),
    )
}

/// `None` when one of them has no bounds.
fn joined(inks: impl Iterator<Item = Option<Rect>>) -> Option<Rect> {
    let mut all: Option<Rect> = None;
    for ink in inks {
        let ink = ink?;
        all = Some(all.map_or(ink, |all| union(all, ink)));
    }
    Some(all.unwrap_or_default())
}

/// What some fragments and those below them paint.
fn ink_below(nodes: &Fragments, mut pending: Vec<FragmentId>) -> Option<Rect> {
    let mut ink: Option<Rect> = None;
    let mut add = |rect: Rect| ink = Some(ink.map_or(rect, |ink| union(ink, rect)));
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
        // A focus ring has a light line around it.
        let light = if outline.ring { 1.0 } else { 0.0 };
        let reach = outline.width + outline.offset + light;
        add(grow(border, reach.max(0.0)));
    }
    match &fragment.content {
        FragmentContent::Text(runs) => {
            // Glyphs can leave their box; paint allows them the same margin.
            let (mut left, mut top) = (border.origin.x, border.origin.y);
            let (mut right, mut bottom) = (border.max_x(), border.max_y());
            // This is all glyphs of a new page, and `f32::min` looks for NaN.
            let least = |a: f32, b: f32| if b < a { b } else { a };
            let most = |a: f32, b: f32| if b > a { b } else { a };
            for run in runs {
                for glyph in &run.glyphs {
                    left = least(left, glyph.position.x);
                    right = most(right, glyph.position.x);
                    top = least(top, glyph.position.y);
                    bottom = most(bottom, glyph.position.y);
                }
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
            for picture in &svg.pictures {
                add(grow(shift(picture.rect, origin), 1.0));
            }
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

    #[test]
    fn a_change_in_one_block_reads_only_that_block_again() {
        let fragment = |id, kind, parent, rect| {
            super::super::simple_fragment(
                FragmentId(id),
                NodeId::NONE,
                kind,
                FragmentId(parent),
                rect,
                0.0,
                Arc::new(PaintValues::default()),
            )
        };
        let at = |y: f32| Rect::new(0.0, y, 50.0, 20.0);
        let mut nodes = Fragments::default();
        let mut group = fragment(2, FragmentKind::Group, 1, at(0.0));
        group.children = (3..6).map(FragmentId).collect();
        nodes.insert(FragmentId(2), group);
        for block in 3..6 {
            let mut outer = fragment(block, FragmentKind::Box, 2, at(20.0 * block as f32));
            outer.children = Box::new([FragmentId(block + 10)]);
            nodes.insert(FragmentId(block), outer);
            let line = fragment(
                block + 10,
                FragmentKind::Line,
                block,
                at(20.0 * block as f32),
            );
            nodes.insert(FragmentId(block + 10), line);
        }
        let mut inks = BlockInk::default();
        let group = FragmentId(2);
        assert_eq!(inks.group(&nodes, group), group_ink(&nodes, group));
        assert_eq!(inks.blocks.len(), 3);

        // The line of the second block sticks out, and is gone again.
        nodes
            .get_mut(&FragmentId(14))
            .unwrap()
            .border_box
            .size
            .width = 90.0;
        inks.follow(&nodes);
        assert!(!inks.blocks.contains_key(&FragmentId(4)));
        assert_eq!(inks.blocks.len(), 2);
        assert_eq!(inks.group(&nodes, group).unwrap().size.width, 90.0);
        nodes.remove(&FragmentId(14));
        nodes.get_mut(&FragmentId(4)).unwrap().children = Box::default();
        assert_eq!(inks.group(&nodes, group).unwrap().size.width, 50.0);

        // Another tree has a log of its own.
        let other = nodes.clone();
        inks.follow(&other);
        assert!(inks.blocks.is_empty());
    }
}
