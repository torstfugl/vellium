// SPDX-License-Identifier: MIT
//! Where display items can leave pixels, and which can draw into the viewport.

use vellium_types::{Rect, render::Viewport};

use crate::{DisplayItem, EffectId, Frame, Matrix, Primitive, project_bounds, world_transforms};

impl DisplayItem {
    /// A rectangle around everything the item draws, in the space of its
    /// transform. `None` if a path has no finite bounds.
    pub fn ink(&self) -> Option<Rect> {
        match &self.primitive {
            // The bounds of text are its box, and ink can leave the box.
            Primitive::GlyphRun(run) => Some(run.ink),
            // The bounds of a path are the box of its svg element.
            Primitive::Path(path) => {
                let bounds = path.bounds();
                bounds.is_finite().then(|| {
                    Rect::new(
                        bounds.x0 as f32,
                        bounds.y0 as f32,
                        bounds.width() as f32,
                        bounds.height() as f32,
                    )
                })
            }
            _ => Some(self.bounds),
        }
    }
}

/// Whether each item can reach the part of the window that its effect group
/// draws, in device pixels.
pub fn visible_items(
    frame: &Frame,
    matrices: &[Matrix],
    viewport: Viewport,
    areas: &[Option<[u32; 4]>],
) -> Vec<bool> {
    let shown = |item: &DisplayItem| {
        areas[item.properties.effect.0 as usize]
            .is_some_and(|area| shows(item, matrices, viewport, area))
    };
    frame.display_list.iter().map(shown).collect()
}

fn shows(item: &DisplayItem, matrices: &[Matrix], viewport: Viewport, area: [u32; 4]) -> bool {
    let world = matrices[item.properties.transform.0 as usize];
    item.ink()
        .is_none_or(|ink| reaches(ink, world, viewport, area))
}

/// Whether anything in view is drawn through an effect. Effect nodes of
/// transparent elements and of elements scrolled away draw nothing.
pub fn shows_effects(frame: &Frame, viewport: Viewport) -> bool {
    let trees = &frame.property_trees;
    if trees.effects.len() == 1 {
        return false;
    }
    let mut drawn = frame
        .display_list
        .iter()
        .filter(|item| item.properties.effect != EffectId(0))
        .peekable();
    if drawn.peek().is_none() {
        return false;
    }
    let [width, height] = viewport.device;
    let matrices = world_transforms(trees);
    drawn.any(|item| shows(item, &matrices, viewport, [0, 0, width, height]))
}

/// Whether any of a rectangle can reach a part of the window, in device
/// pixels. One that crosses the plane of the eye has no bounds there and
/// counts as visible.
pub fn reaches(bounds: Rect, world: Matrix, viewport: Viewport, area: [u32; 4]) -> bool {
    // Two device pixels cover antialiasing and the snap to whole pixels.
    let margin = 2.0 / viewport.scale as f32;
    let [x, y, width, height] = area.map(|side| side as f32 / viewport.scale as f32);
    let bounds = within_numbers(bounds);
    let Some(seen) = project_bounds(bounds, world) else {
        return !is_beyond(bounds, world);
    };
    seen.max_x() >= x - margin
        && seen.max_y() >= y - margin
        && seen.origin.x <= x + width + margin
        && seen.origin.y <= y + height + margin
}

/// The rectangle with edges that are only very far away instead of endless ones,
/// such as those of text with an endless letter spacing.
fn within_numbers(rect: Rect) -> Rect {
    const FAR: f32 = 1e30;
    let near = |edge: f32| (-FAR..=FAR).contains(&edge);
    let [right, bottom] = [rect.max_x(), rect.max_y()];
    if [rect.origin.x, rect.origin.y, right, bottom]
        .into_iter()
        .all(near)
    {
        return rect;
    }
    // One that is no number could be anywhere.
    let or = |edge: f32, far: f32| {
        if edge.is_nan() {
            far
        } else {
            edge.clamp(-FAR, FAR)
        }
    };
    let [x, y] = [rect.origin.x, rect.origin.y].map(|edge| or(edge, -FAR));
    Rect::new(x, y, or(right, FAR) - x, or(bottom, FAR) - y)
}

/// Whether no corner has a place that an `f32` can hold. As in Chromium, such a
/// rectangle draws nothing.
fn is_beyond(rect: Rect, world: Matrix) -> bool {
    let across = [rect.origin.x, rect.max_x()];
    let down = [rect.origin.y, rect.max_y()];
    across.iter().all(|x| {
        down.iter().all(|y| {
            let at = |i: usize| world[0][i] * x + world[1][i] * y + world[3][i];
            !at(0).is_finite() || !at(1).is_finite()
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_scaled_beyond_all_numbers_reaches_nothing() {
        let viewport = Viewport {
            css: vellium_types::Size {
                width: 400.0,
                height: 300.0,
            },
            device: [400, 300],
            scale: 1.0,
            epoch: 0,
        };
        let seen = |scale: f32, x: f32| {
            let mut world = crate::properties::IDENTITY;
            (world[0][0], world[1][1]) = (scale, scale);
            let rect = Rect::new(x, x, 20.0, 20.0);
            reaches(rect, world, viewport, [0, 0, 400, 300])
        };
        assert!(seen(1e36, -10.0));
        assert!(!seen(1e36, 10.0));
        assert!(!seen(1e38, -10.0) && !seen(f32::INFINITY, -10.0));
        // One corner stays where it is.
        assert!(seen(1e38, 0.0));
        let line = |x: f32, y: f32| {
            let rect = Rect::new(x, y, f32::INFINITY, 20.0);
            reaches(
                rect,
                crate::properties::IDENTITY,
                viewport,
                [0, 0, 400, 300],
            )
        };
        assert!(line(0.0, 0.0) && line(f32::NEG_INFINITY, 0.0));
        assert!(!line(0.0, 400.0) && !line(500.0, 0.0));
    }
}
