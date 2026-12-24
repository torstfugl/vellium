// SPDX-License-Identifier: MIT

use std::sync::Arc;

use rustc_hash::FxHashMap;
use vellium_types::{
    Rect,
    render::{ResourceSeq, Viewport},
};

use crate::{
    CommittedFrame, Damage, DisplayItem, Frame, Matrix, Primitive, PropertyRefs, PropertyTrees,
    hit::world_transforms, properties::has_depth, visible::shows_spreading_effects,
};

/// What draws somewhere else or in another way though its item is the same.
struct Moved {
    before: Vec<Matrix>,
    transforms: Vec<bool>,
    clips: Vec<bool>,
    effects: Vec<bool>,
}

impl Moved {
    /// `None` if the trees differ in more than the values of their nodes, or
    /// boxes in a 3D space moved, which can change what is in front.
    fn between(old: &PropertyTrees, next: &PropertyTrees, after: &[Matrix]) -> Option<Self> {
        if old.transforms.len() != next.transforms.len()
            || old.clips.len() != next.clips.len()
            || old.effects.len() != next.effects.len()
            || old.scrolls != next.scrolls
        {
            return None;
        }
        let before = world_transforms(old);
        let transforms: Vec<_> = before.iter().zip(after).map(|(a, b)| a != b).collect();
        let deep = |trees: &PropertyTrees| {
            let mut nodes = trees.transforms.iter();
            nodes.any(|node| node.preserve_3d || has_depth(&node.local))
        };
        if transforms.contains(&true) && (deep(old) || deep(next)) {
            return None;
        }
        // Parents come before their children, and the first node has none.
        let mut clips: Vec<bool> = Vec::with_capacity(next.clips.len());
        for (a, b) in old.clips.iter().zip(&*next.clips) {
            let above = clips.get(b.parent.0 as usize) == Some(&true);
            clips.push(above || a != b || transforms[b.space.0 as usize]);
        }
        let mut effects: Vec<bool> = Vec::with_capacity(next.effects.len());
        for (a, b) in old.effects.iter().zip(&*next.effects) {
            let above = effects.get(b.parent.0 as usize) == Some(&true);
            effects.push(
                above || a != b || transforms[b.space.0 as usize] || clips[b.clip.0 as usize],
            );
        }
        Some(Self {
            before,
            transforms,
            clips,
            effects,
        })
    }

    fn has(&self, refs: PropertyRefs) -> bool {
        self.transforms[refs.transform.0 as usize]
            || self.clips[refs.clip.0 as usize]
            || self.effects[refs.effect.0 as usize]
    }
}

/// `changed` is the last resource update that changes frames already drawn.
pub fn frame_damage(
    previous: &CommittedFrame,
    viewport: Viewport,
    next: &Frame,
    changed: ResourceSeq,
) -> Damage {
    if previous.frame.property_trees != next.property_trees {
        return Damage::Full;
    }
    drawn_damage(previous, viewport, next, changed)
}

/// Like [`frame_damage`], and also follows boxes that fade or move, whose
/// property trees differ. The areas only say which pixels to draw again. Empty
/// ones do not mean that the frames are the same in other ways.
pub fn drawn_damage(
    previous: &CommittedFrame,
    viewport: Viewport,
    next: &Frame,
    changed: ResourceSeq,
) -> Damage {
    let old = &previous.frame;
    if old.focus != next.focus || previous.viewport != viewport || changed > old.resource_updates {
        return Damage::Full;
    }
    let world = world_transforms(&next.property_trees);
    let moved = if old.property_trees == next.property_trees {
        None
    } else {
        let moved = Moved::between(&old.property_trees, &next.property_trees, &world);
        if moved.is_none() {
            return Damage::Full;
        }
        moved
    };
    if moved.is_none() && old.display_list == next.display_list {
        return Damage::Rects {
            base: previous.id,
            rects: Box::new([]),
        };
    }
    // A changed item can affect other pixels through blur, blending or a
    // backdrop filter. Invalidate the whole frame until those effects have
    // layer bounds and dependency tracking.
    if shows_spreading_effects(old, viewport) || shows_spreading_effects(next, viewport) {
        return Damage::Full;
    }
    // Most items keep their place from either end of the list, and only
    // those between have to be looked up.
    let (olds, nexts) = (&old.display_list, &next.display_list);
    let same = |(a, b): &(&DisplayItem, &DisplayItem)| (a.document, a.id) == (b.document, b.id);
    let start = olds.iter().zip(nexts.iter()).take_while(same).count();
    let end = olds[start..]
        .iter()
        .rev()
        .zip(nexts[start..].iter().rev())
        .take_while(same)
        .count();
    let mut before: FxHashMap<_, _> = olds[start..olds.len() - end]
        .iter()
        .enumerate()
        .map(|(index, item)| ((item.document, item.id), (index, item)))
        .collect();
    let before_world = moved.as_ref().map_or(&world, |moved| &moved.before);
    let same_list = Arc::ptr_eq(olds, nexts);
    let mut last = None;
    let mut rects = Vec::new();
    let mut add = |item: &DisplayItem, world: &[Matrix]| {
        let matrix = world[item.properties.transform.0 as usize];
        let Some(bounds) = item.ink().and_then(|ink| project_bounds(ink, matrix)) else {
            return false;
        };
        // A path's sprite can snap to the pixel beside it, and the corner of a
        // turned box has its soft edge further out.
        let turned = matrix[0][1] != 0.0 || matrix[1][0] != 0.0;
        let fringe = if turned || matches!(item.primitive, Primitive::Path(_)) {
            2.0
        } else {
            1.0
        } / viewport.scale as f32;
        let bounds = Rect::new(
            bounds.origin.x - fringe,
            bounds.origin.y - fringe,
            bounds.size.width + 2.0 * fringe,
            bounds.size.height + 2.0 * fringe,
        );
        if let Some(visible) = bounds.intersection(&Rect::new(
            0.0,
            0.0,
            viewport.css.width,
            viewport.css.height,
        )) {
            rects.push(visible);
        }
        true
    };
    for (index, next) in nexts.iter().enumerate() {
        let kept = if index < start {
            Some(&olds[index])
        } else if index >= nexts.len() - end {
            Some(&olds[index + olds.len() - nexts.len()])
        } else if let Some((index, old)) = before.remove(&(next.document, next.id)) {
            if last.is_some_and(|last| index < last) {
                return Damage::Full;
            }
            last = Some(index);
            Some(old)
        } else {
            None
        };
        if let Some(old) = kept {
            let moves = moved.as_ref().is_some_and(|m| m.has(next.properties));
            if (moves || (!same_list && old != next))
                && !(add(old, before_world) && add(next, &world))
            {
                return Damage::Full;
            }
        } else if !add(next, &world) {
            return Damage::Full;
        }
    }
    // Visit removals in their original paint order for deterministic damage.
    for old in &olds[start..olds.len() - end] {
        if before.contains_key(&(old.document, old.id)) && !add(old, before_world) {
            return Damage::Full;
        }
    }
    Damage::Rects {
        base: previous.id,
        rects: rects.into_boxed_slice(),
    }
}

pub fn project_bounds(rect: Rect, matrix: Matrix) -> Option<Rect> {
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for x in [rect.origin.x, rect.max_x()] {
        for y in [rect.origin.y, rect.max_y()] {
            let w = matrix[0][3] * x + matrix[1][3] * y + matrix[3][3];
            if w <= 0.0 {
                return None;
            }
            for i in 0..2 {
                let coord = (matrix[0][i] * x + matrix[1][i] * y + matrix[3][i]) / w;
                if !coord.is_finite() {
                    return None;
                }
                min[i] = min[i].min(coord);
                max[i] = max[i].max(coord);
            }
        }
    }
    Some(Rect::new(min[0], min[1], max[0] - min[0], max[1] - min[1]))
}
