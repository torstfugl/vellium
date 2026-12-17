// SPDX-License-Identifier: MIT
//! Which display items can draw into the viewport.

use vellium_paint::{
    CommittedFrame, EffectId, Matrix, Primitive, project_bounds, world_transforms,
};
use vellium_types::{Rect, render::Viewport};

use super::paths::{Source, to_css};

/// Whether each item can reach the viewport.
pub(super) fn visible_items(frame: &CommittedFrame, matrices: &[Matrix]) -> Vec<bool> {
    frame
        .frame
        .display_list
        .iter()
        .map(|item| {
            let bounds = match &item.primitive {
                // The bounds of text are its box, and ink can leave the box.
                Primitive::GlyphRun(_) => {
                    let reach = 4.0 * item.bounds.size.height.max(16.0);
                    inflate(item.bounds, [f32::from(u16::MAX), reach])
                }
                // The bounds of a path are the box of its svg element.
                Primitive::Path(path) => {
                    let bounds = Source::Item(path).bounds();
                    if !bounds.is_finite() {
                        return true;
                    }
                    to_css(bounds)
                }
                _ => item.bounds,
            };
            let world = matrices[item.properties.transform.0 as usize];
            reaches_viewport(bounds, world, frame.viewport)
        })
        .collect()
}

/// Whether anything in view is drawn through an effect. Effect nodes of
/// transparent elements and of elements scrolled away draw nothing.
pub(super) fn shows_effects(frame: &CommittedFrame) -> bool {
    let trees = &frame.frame.property_trees;
    if trees.effects.len() == 1 {
        return false;
    }
    let effects = |item: &vellium_paint::DisplayItem| item.properties.effect != EffectId(0);
    if !frame.frame.display_list.iter().any(effects) {
        return false;
    }
    visible_items(frame, &world_transforms(trees))
        .into_iter()
        .zip(frame.frame.display_list.iter())
        .any(|(visible, item)| visible && effects(item))
}

/// Whether any of a rectangle can reach the viewport. One that crosses the
/// plane of the eye has no bounds there and counts as visible.
pub(super) fn reaches_viewport(bounds: Rect, world: Matrix, viewport: Viewport) -> bool {
    // Two device pixels cover antialiasing and the snap to whole pixels.
    let margin = 2.0 / viewport.scale as f32;
    let [width, height] = viewport
        .device
        .map(|side| side as f32 / viewport.scale as f32);
    project_bounds(bounds, world).is_none_or(|seen| {
        seen.max_x() >= -margin
            && seen.max_y() >= -margin
            && seen.origin.x <= width + margin
            && seen.origin.y <= height + margin
    })
}

fn inflate(rect: Rect, [x, y]: [f32; 2]) -> Rect {
    Rect::new(
        rect.origin.x - x,
        rect.origin.y - y,
        rect.size.width + 2.0 * x,
        rect.size.height + 2.0 * y,
    )
}
