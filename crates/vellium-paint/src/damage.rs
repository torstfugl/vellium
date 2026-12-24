// SPDX-License-Identifier: MIT

use rustc_hash::FxHashMap;
use vellium_types::{
    Rect,
    render::{ResourceSeq, Viewport},
};

use crate::{
    CommittedFrame, Damage, DisplayItem, Frame, Matrix, Primitive, hit::world_transforms,
    visible::shows_spreading_effects,
};

/// `changed` is the last resource update that changes frames already drawn.
pub fn frame_damage(
    previous: &CommittedFrame,
    viewport: Viewport,
    next: &Frame,
    changed: ResourceSeq,
) -> Damage {
    let old = &previous.frame;
    if old.focus != next.focus
        || previous.viewport != viewport
        || old.property_trees != next.property_trees
        || changed > old.resource_updates
    {
        return Damage::Full;
    }
    if old.display_list == next.display_list {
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
    let mut last = None;
    let mut rects = Vec::new();
    let world = world_transforms(&next.property_trees);
    let mut add = |item: &DisplayItem| {
        let matrix = world[item.properties.transform.0 as usize];
        let Some(bounds) = item.ink().and_then(|ink| project_bounds(ink, matrix)) else {
            return false;
        };
        // A path's sprite can snap to the pixel beside it.
        let fringe = if matches!(item.primitive, Primitive::Path(_)) {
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
            if old != next && !(add(old) && add(next)) {
                return Damage::Full;
            }
        } else if !add(next) {
            return Damage::Full;
        }
    }
    // Visit removals in their original paint order for deterministic damage.
    for old in &olds[start..olds.len() - end] {
        if before.contains_key(&(old.document, old.id)) && !add(old) {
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
