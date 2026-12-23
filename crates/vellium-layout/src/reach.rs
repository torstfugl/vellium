// SPDX-License-Identifier: MIT
//! What transformed boxes add to the scroll size of the boxes around them.
//! Taffy lays boxes out without their transforms. Where there are some, this
//! adds up again how far the boxes around them reach, from the boxes that an
//! update touched and only as far up as something changes.
use std::collections::HashSet;

use taffy::{Point, Rect};
use vellium_types::fragment::FragmentKind;

use crate::{
    Id,
    paint::effects,
    stacks::{Segment, collapses_through, contribution, overflow_contribution},
    tree::{BoxNode, BoxTree, Content},
};

/// The boxes with a transform.
#[derive(Debug, Default)]
pub(crate) struct Transformed {
    boxes: HashSet<Id>,
    /// Whether some box still can have a reach from the last update.
    followed: bool,
}

impl Transformed {
    pub fn note(&mut self, id: Id, node: &BoxNode) {
        if is_transformed(node) {
            self.boxes.insert(id);
        } else {
            self.forget(id);
        }
    }

    pub fn forget(&mut self, id: Id) {
        if !self.boxes.is_empty() {
            self.boxes.remove(&id);
        }
    }
}

/// Transforms do not apply to lines, segments and inline boxes.
fn is_transformed(node: &BoxNode) -> bool {
    !matches!(
        node.content,
        Content::Inline(_) | Content::InlineEdge(_) | Content::Segment(_)
    ) && !node.anonymous
        && !node.is_generated_inline()
        && node
            .css
            .as_ref()
            .is_some_and(|css| effects::has_transform(css))
}

/// Adds up areas in the space of a box's padding edge.
struct Sum {
    rect: Rect<f32>,
    /// What has nothing inside these is where the box cannot scroll to.
    limits: Rect<f32>,
    /// The padding that a scroll container has past the boxes in it.
    padding: Option<Rect<f32>>,
    /// The axes in which the box scrolls back from its end.
    reversed: Point<bool>,
    rtl: bool,
}

impl Sum {
    fn reaches(&self, rect: Rect<f32>) -> bool {
        let limits = self.limits;
        rect.right > limits.left
            && rect.left < limits.right
            && rect.bottom > limits.top
            && rect.top < limits.bottom
    }

    fn add(&mut self, rect: Rect<f32>) {
        if rect.right > rect.left && rect.bottom > rect.top && self.reaches(rect) {
            self.rect = self.rect.union(rect);
        }
    }

    /// Adds the boxes of a segment without transforms, if all are in reach.
    fn add_segment(&mut self, segment: &Segment, at: Point<f32>) -> bool {
        let Some(padding) = self.padding else {
            return false;
        };
        if !self.reaches(moved(segment.near, at)) {
            return false;
        }
        let (far, padded) = (moved(segment.far, at), moved(segment.padded, at));
        if self.reversed.x {
            let left = far.left.min(padded.left - padding.left);
            self.rect.left = self.rect.left.min(left);
        } else {
            let right = far.right.max(padded.right + padding.right);
            self.rect.right = self.rect.right.max(right);
        }
        let bottom = far.bottom.max(padded.bottom + padding.bottom);
        self.rect.bottom = self.rect.bottom.max(bottom);
        true
    }

    /// Pads past the margin box of a box, `at` where it is in the flow.
    fn pad(&mut self, node: &BoxNode, at: Point<f32>, in_block: bool) {
        let Some(padding) = self.padding else {
            return;
        };
        let size = node.layout.size;
        let mut margin = node.layout.margin;
        // Without transforms, Taffy leaves out the margins that make a block
        // larger. Those that collapse through one are not at its edges.
        if in_block && (node.shown.is_none() || collapses_through(node)) {
            margin = margin.map(|value| value.min(0.0));
        }
        if self.reversed.x {
            let left = at.x - padding.left - margin.left;
            self.rect.left = self.rect.left.min(left);
        } else {
            let right = at.x + size.width + padding.right + margin.right;
            self.rect.right = self.rect.right.max(right);
        }
        if self.reversed.y {
            let top = at.y - padding.top - margin.top;
            self.rect.top = self.rect.top.min(top);
        } else {
            let bottom = at.y + size.height + padding.bottom + margin.bottom;
            self.rect.bottom = self.rect.bottom.max(bottom);
        }
    }
}

fn moved(rect: Rect<f32>, by: Point<f32>) -> Rect<f32> {
    Rect {
        left: rect.left + by.x,
        right: rect.right + by.x,
        top: rect.top + by.y,
        bottom: rect.bottom + by.y,
    }
}

impl BoxTree<'_> {
    /// Brings the reach of the boxes that this update touched up to date.
    pub fn follow_transforms(&mut self, root: Id) {
        let any = !self.transformed.boxes.is_empty();
        if any || self.transformed.followed {
            self.follow(root, &mut HashSet::new());
            self.transformed.followed = any;
        }
    }

    /// Goes into the touched boxes in `id` first. `changed` has those with a
    /// box in them that now reaches elsewhere.
    fn follow(&mut self, id: Id, changed: &mut HashSet<Id>) {
        let stale = self[id].emission.stale;
        let count = |tree: &Self| match stale {
            true => tree.layout_children(id).len(),
            false => tree[id].emission.below.len(),
        };
        for index in 0..count(self) {
            let child = match stale {
                true => self.layout_children(id)[index],
                false => self[id].emission.below[index],
            };
            if self
                .boxes
                .get(child)
                .is_some_and(|child| child.emission.stale || child.emission.touched)
            {
                self.follow(child, changed);
            }
        }
        if !changed.remove(&id) && !stale {
            return;
        }
        let reach = self.reach_with_transforms(id);
        let node = &mut self[id];
        if node.reach != reach {
            node.reach = reach;
            node.emission.reached = true;
        }
        let shown = self.shown(id);
        let node = &mut self[id];
        if node.shown != shown {
            node.shown = shown;
            changed.extend(node.containing.or_else(|| self.boxes.layout_parent(id)));
        }
    }

    /// The area a box adds to the one around it, from its border box origin,
    /// where that is not what Taffy has.
    fn shown(&self, id: Id) -> Option<Rect<f32>> {
        let node = &self[id];
        if matches!(node.content, Content::Segment(_)) {
            return node.reach;
        }
        let transformed = is_transformed(node);
        if !transformed && node.reach.is_none() {
            return None;
        }
        let reach = node
            .reach
            .unwrap_or_else(|| node.layout.scrollable_overflow_rect.rect());
        let area = contribution(node, reach);
        let size = node.layout.size;
        let css = node.css.as_ref().filter(|_| transformed);
        Some(css.map_or(area, |css| {
            let border = vellium_types::Size {
                width: size.width,
                height: size.height,
            };
            effects::transformed(css, border, area)
        }))
    }

    /// The boxes `id` placed that are not on its level of the tree.
    fn placed_in(&self, id: Id) -> impl Iterator<Item = Id> {
        let viewport = self[id].kind == FragmentKind::Viewport;
        self[id].hoisted.iter().copied().filter(move |&child| {
            self.boxes.get(child).is_some_and(|node| {
                node.containing == Some(id)
                    && !(viewport && node.style.position == taffy::Position::Fixed)
            })
        })
    }

    /// The scrollable overflow of a box with transforms in it, in the space
    /// Taffy has it in. `None` where it is the same as Taffy's.
    fn reach_with_transforms(&self, id: Id) -> Option<Rect<f32>> {
        let node = &self[id];
        let in_flow = |child: Id| {
            let style = &self[child].style;
            !style.position.is_out_of_flow() && style.display != taffy::Display::None
        };
        let on_level = self.layout_children(id).iter().copied();
        if !on_level
            .clone()
            .filter(|&child| in_flow(child))
            .chain(self.placed_in(id))
            .any(|child| self[child].shown.is_some())
        {
            return None;
        }
        let layout = &node.layout;
        let overflow = node.style.overflow;
        let scrolls = overflow.x.is_scroll_container() || overflow.y.is_scroll_container();
        let rtl = node.style.direction.is_rtl();
        let reversed = layout.scrollable_overflow_rect.is_reversed();
        let port = layout.size - layout.border.sum_axes();
        let (width, height) = (port.width.max(0.0), port.height.max(0.0));
        let everywhere = Rect {
            left: f32::NEG_INFINITY,
            right: f32::INFINITY,
            top: f32::NEG_INFINITY,
            bottom: f32::INFINITY,
        };
        let mut sum = Sum {
            rect: Rect::ZERO,
            limits: everywhere,
            padding: None,
            reversed,
            rtl,
        };
        let mut origin = Point {
            x: -layout.border.left,
            y: -layout.border.top,
        };
        match &node.content {
            Content::Inline(inline) => {
                sum.rect = inline.plain_reach;
                let [left, right] = self.reach(id, inline.basis).limits;
                sum.limits.left = left;
                sum.limits.right = right;
            }
            Content::Segment(_) => {
                sum.rect = Rect {
                    left: f32::INFINITY,
                    right: f32::NEG_INFINITY,
                    top: f32::INFINITY,
                    bottom: f32::NEG_INFINITY,
                };
                origin = Point::ZERO;
            }
            Content::Container | Content::Table(_) => {
                if scrolls {
                    if reversed.x {
                        sum.limits.right = width;
                    } else {
                        sum.limits.left = 0.0;
                    }
                    if reversed.y {
                        sum.limits.bottom = height;
                    } else {
                        sum.limits.top = 0.0;
                    }
                }
                if matches!(node.content, Content::Container) {
                    let padding = layout.padding;
                    if rtl {
                        sum.rect.right = width;
                    }
                    if scrolls {
                        sum.padding = Some(padding);
                        sum.rect.bottom = padding.bottom;
                        if rtl {
                            sum.rect.left = (width - padding.left).min(0.0);
                        } else {
                            sum.rect.right = padding.right;
                        }
                    }
                }
            }
            Content::Replaced(..) | Content::Control(_) | Content::InlineEdge(_) => return None,
        }
        let in_block = matches!(
            node.style.display,
            taffy::Display::Block | taffy::Display::FlowRoot
        );
        for child in on_level.filter(|&child| in_flow(child)) {
            self.add_reach(child, origin, in_block, &mut sum);
        }
        sum.padding = None;
        for child in self.placed_in(id) {
            self.add_reach(child, origin, in_block, &mut sum);
        }
        let mut rect = sum.rect;
        if scrolls {
            if reversed.y {
                rect.bottom = rect.bottom.min(height);
            } else {
                rect.top = 0.0;
            }
            if reversed.x {
                rect.right = rect.right.min(width);
            } else {
                rect.left = 0.0;
            }
        }
        Some(rect)
    }

    /// Adds the area of a box that is `origin` away from its border box.
    fn add_reach(&self, id: Id, origin: Point<f32>, in_block: bool, sum: &mut Sum) {
        let node = &self[id];
        let at = Point {
            x: origin.x + node.layout.location.x,
            y: origin.y + node.layout.location.y,
        };
        if matches!(node.content, Content::InlineEdge(_)) || node.marker_outside {
            return;
        }
        if let Content::Segment(segment) = &node.content
            && sum.padding.is_some()
        {
            // What a scroll container cannot reach is up to each box.
            if node.shown.is_some() || !sum.add_segment(segment, at) {
                for &child in &node.children {
                    self.add_reach(child, at, in_block, sum);
                }
            }
            return;
        }
        let plain = overflow_contribution(node);
        let mut flow = at;
        if node.shown.is_some() && node.style.position == taffy::Position::Relative {
            let basis = node
                .asked
                .map_or(taffy::Size::NONE, |asked| asked.input.parent_size);
            let by = crate::relative_offset(&node.style, basis, sum.rtl, &self.calcs);
            flow.x -= by.x;
            flow.y -= by.y;
        }
        if node.shown.is_some() || plain.is_some_and(|plain| sum.reaches(moved(plain, at))) {
            sum.pad(node, flow, in_block);
        }
        let Some(area) = node.shown.or(plain) else {
            return;
        };
        sum.add(moved(area, at));
        if !node.movers.is_empty() {
            let by = self.moved_by(id);
            sum.add(moved(
                area,
                Point {
                    x: at.x + by.x,
                    y: at.y + by.y,
                },
            ));
        }
    }
}
