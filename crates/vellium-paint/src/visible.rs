// SPDX-License-Identifier: MIT
//! Where display items can leave pixels, and which can draw into the viewport.

use vellium_types::{Point, Rect, render::Viewport};

use crate::{DisplayItem, EffectId, Frame, Matrix, Primitive, project_bounds, world_transforms};

impl DisplayItem {
    /// A rectangle around everything the item draws, in the space of its
    /// transform. `None` if a path has no finite bounds.
    pub fn ink(&self) -> Option<Rect> {
        match &self.primitive {
            // The bounds of text are its box, and ink can leave the box. The
            // glyphs' rasters may not exist yet, so allow them a wide margin.
            Primitive::GlyphRun(run) => {
                let reach = 4.0 * self.bounds.size.height.max(16.0);
                let [mut min, mut max] = [
                    self.bounds.origin,
                    Point {
                        x: self.bounds.max_x(),
                        y: self.bounds.max_y(),
                    },
                ];
                for (_, at) in run.glyphs.iter() {
                    min = Point {
                        x: min.x.min(at.x),
                        y: min.y.min(at.y),
                    };
                    max = Point {
                        x: max.x.max(at.x),
                        y: max.y.max(at.y),
                    };
                }
                Some(Rect::new(
                    min.x - reach,
                    min.y - reach,
                    max.x - min.x + 2.0 * reach,
                    max.y - min.y + 2.0 * reach,
                ))
            }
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

/// Whether each item can reach a part of the window, in device pixels.
pub fn visible_items(
    frame: &Frame,
    matrices: &[Matrix],
    viewport: Viewport,
    area: [u32; 4],
) -> Vec<bool> {
    frame
        .display_list
        .iter()
        .map(|item| shows(item, matrices, viewport, area))
        .collect()
}

fn shows(item: &DisplayItem, matrices: &[Matrix], viewport: Viewport, area: [u32; 4]) -> bool {
    let world = matrices[item.properties.transform.0 as usize];
    item.ink()
        .is_none_or(|ink| reaches(ink, world, viewport, area))
}

/// Whether anything in view is drawn through an effect. Effect nodes of
/// transparent elements and of elements scrolled away draw nothing.
pub fn shows_effects(frame: &Frame, viewport: Viewport) -> bool {
    shows_drawn_through(frame, viewport, |effect| effect != EffectId(0))
}

/// Whether anything in view is drawn through a filter, a backdrop filter or a
/// blend mode. A change to it can reach pixels that it does not draw itself.
pub fn shows_spreading_effects(frame: &Frame, viewport: Viewport) -> bool {
    let effects = &frame.property_trees.effects;
    shows_drawn_through(frame, viewport, |mut effect| {
        while effect != EffectId(0) {
            let node = &effects[effect.0 as usize];
            if !node.is_plain() {
                return true;
            }
            effect = node.parent;
        }
        false
    })
}

fn shows_drawn_through(
    frame: &Frame,
    viewport: Viewport,
    matches: impl Fn(EffectId) -> bool,
) -> bool {
    let trees = &frame.property_trees;
    if trees.effects.len() == 1 {
        return false;
    }
    let mut drawn = frame
        .display_list
        .iter()
        .filter(|item| matches(item.properties.effect))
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
    project_bounds(bounds, world).is_none_or(|seen| {
        seen.max_x() >= x - margin
            && seen.max_y() >= y - margin
            && seen.origin.x <= x + width + margin
            && seen.origin.y <= y + height + margin
    })
}
