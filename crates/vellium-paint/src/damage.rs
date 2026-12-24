// SPDX-License-Identifier: MIT

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};
use vellium_types::{
    Rect,
    render::{ResourceSeq, Viewport},
};

use crate::{
    CommittedFrame, Damage, DisplayItem, EffectId, Frame, Matrix, Primitive, PropertyTrees,
    aligned::aligned,
    hit::world_transforms,
    planes, planes_of,
    spread::{Change, Drawn, effect_order, spread},
};

/// What draws somewhere else or in another way though its item is the same.
struct Moved {
    before: Vec<Matrix>,
    transforms: Vec<bool>,
    clips: Vec<bool>,
    effects: Vec<bool>,
    /// The scroll nodes, for their scrollbars.
    scrolls: Vec<bool>,
}

impl Moved {
    /// `None` if the trees differ in more than the values of their nodes.
    fn between(old: &PropertyTrees, next: &PropertyTrees, after: &[Matrix]) -> Option<Self> {
        if old.transforms.len() != next.transforms.len()
            || old.clips.len() != next.clips.len()
            || old.effects.len() != next.effects.len()
            || old.scrolls.len() != next.scrolls.len()
        {
            return None;
        }
        let before = world_transforms(old);
        let transforms: Vec<_> = before.iter().zip(after).map(|(a, b)| a != b).collect();
        // Which boxes keep their depth decides what is in front, also where none
        // moved.
        let depths = |trees: &PropertyTrees| {
            let nodes = trees.transforms.iter();
            nodes
                .map(|node| (node.parent, node.preserve_3d, node.flattens))
                .collect::<Vec<_>>()
        };
        if !Arc::ptr_eq(&old.transforms, &next.transforms) && depths(old) != depths(next) {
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
                above
                    || !a.draws_like(b)
                    || transforms[b.space.0 as usize]
                    || clips[b.clip.0 as usize],
            );
        }
        Some(Self {
            before,
            transforms,
            clips,
            effects,
            scrolls: (old.scrolls.iter().zip(&*next.scrolls))
                .map(|(a, b)| a != b)
                .collect(),
        })
    }

    fn has(&self, item: &DisplayItem) -> bool {
        let refs = item.properties;
        let bar = matches!(item.primitive, Primitive::Scrollbar { scroll, .. }
            if self.scrolls[scroll.0 as usize]);
        bar || self.transforms[refs.transform.0 as usize]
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
    let both = aligned(old, next);
    let [old, next] = both.as_ref().map_or([old, next], |[old, next]| [old, next]);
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
    let before_world = moved.as_ref().map_or(&world, |moved| &moved.before);
    let Some(changes) = differences(
        (old, before_world),
        (next, &world),
        moved.as_ref(),
        viewport,
    ) else {
        return Damage::Full;
    };
    match spread((old, before_world), (next, &world), viewport, changes) {
        Some(rects) => Damage::Rects {
            base: previous.id,
            rects: rects.into(),
        },
        None => Damage::Full,
    }
}

/// Which items two display lists share.
pub(crate) struct Matched {
    /// The place in the old list of each item in the next one that was there.
    pub kept: Vec<Option<usize>>,
    /// The items of the old list that left.
    pub gone: Vec<usize>,
    /// The place in the next list of each item of the old one, as [`Change`]
    /// has it.
    pub places: Vec<usize>,
}

impl Matched {
    /// `None` if the shared items are in another order.
    pub fn find(olds: &[DisplayItem], nexts: &[DisplayItem]) -> Option<Self> {
        // Most items keep their place from either end of the list, and only
        // those between have to be looked up.
        let same = |(a, b): &(&DisplayItem, &DisplayItem)| (a.document, a.id) == (b.document, b.id);
        let start = olds.iter().zip(nexts).take_while(same).count();
        let end = olds[start..]
            .iter()
            .rev()
            .zip(nexts[start..].iter().rev())
            .take_while(same)
            .count();
        let mut before: FxHashMap<_, _> = olds[start..olds.len() - end]
            .iter()
            .enumerate()
            .map(|(index, item)| ((item.document, item.id), start + index))
            .collect();
        let mut last = None;
        let mut kept = Vec::with_capacity(nexts.len());
        let mut places = vec![0; olds.len()];
        for (index, next) in nexts.iter().enumerate() {
            let old = if index < start {
                Some(index)
            } else if index >= nexts.len() - end {
                Some(index + olds.len() - nexts.len())
            } else if let Some(index) = before.remove(&(next.document, next.id)) {
                if last.is_some_and(|last| index < last) {
                    return None;
                }
                last = Some(index);
                Some(index)
            } else {
                None
            };
            if let Some(old) = old {
                places[old] = index + 1;
            }
            kept.push(old);
        }
        let left = |&index: &usize| {
            let old = &olds[index];
            before.contains_key(&(old.document, old.id))
        };
        let gone = (start..olds.len() - end).filter(left).collect();
        for index in 1..places.len() {
            places[index] = places[index].max(places[index - 1]);
        }
        Some(Self { kept, gone, places })
    }
}

/// The items that draw differently. `None` if where they draw is unknown or the
/// order of the others changed.
fn differences(
    (old, before_world): Drawn<'_>,
    (next, world): Drawn<'_>,
    moved: Option<&Moved>,
    viewport: Viewport,
) -> Option<Vec<Change>> {
    let (olds, nexts) = (&old.display_list, &next.display_list);
    let Matched { kept, gone, places } = Matched::find(olds, nexts)?;
    let same_list = Arc::ptr_eq(olds, nexts);
    // The items that draw differently, from the old list and the new one, each
    // with its place in the new one as `Change` has it.
    let mut changed_old = Vec::new();
    let mut changed_next = Vec::new();
    for (index, (next, kept)) in nexts.iter().zip(kept).enumerate() {
        let Some(old) = kept else {
            changed_next.push(index);
            continue;
        };
        let moves = moved.is_some_and(|m| m.has(next));
        if moves || (!same_list && &olds[old] != next) {
            changed_old.push(old);
            changed_next.push(index);
        }
    }
    changed_old.extend(gone);
    add_contexts(old, &mut changed_old, next, &mut changed_next);
    let mut changes = Vec::new();
    let mut add = |item: &DisplayItem, world: &[Matrix], at: usize| {
        let Some(area) = drawn_area(item, world, viewport) else {
            return false;
        };
        let effect = item.properties.effect;
        changes.extend(in_window(area, viewport).map(|area| Change { at, effect, area }));
        true
    };
    let known = changed_old
        .iter()
        .all(|&index| add(&olds[index], before_world, places[index]))
        && changed_next
            .iter()
            .all(|&index| add(&nexts[index], world, index + 1));
    known.then_some(changes)
}

/// Where an item leaves pixels, with the edge that antialiasing gives it.
/// `None` if that has no bounds.
pub(crate) fn drawn_area(item: &DisplayItem, world: &[Matrix], viewport: Viewport) -> Option<Rect> {
    let matrix = world[item.properties.transform.0 as usize];
    let bounds = project_bounds(item.ink()?, matrix)?;
    // A path's sprite can snap to the pixel beside it, and the corner of a
    // turned box has its soft edge further out.
    let turned = matrix[0][1] != 0.0 || matrix[1][0] != 0.0;
    let fringe = if turned || matches!(item.primitive, Primitive::Path(_)) {
        2.0
    } else {
        1.0
    };
    Some(grown(bounds, fringe / viewport.scale as f32))
}

/// What is in front in a 3D context depends on all of its boxes, so the change
/// of one can show in any other.
fn add_contexts(
    old: &Frame,
    changed_old: &mut Vec<usize>,
    next: &Frame,
    changed_next: &mut Vec<usize>,
) {
    let planes = planes(&next.property_trees.transforms);
    if planes.is_empty() {
        return;
    }
    let context = |frame: &Frame, index: usize| {
        let transform = frame.display_list[index].properties.transform;
        planes_of(&planes, transform)
            .last()
            .map(|plane| plane.context)
    };
    let olds = changed_old.iter().map(|&index| context(old, index));
    let nexts = changed_next.iter().map(|&index| context(next, index));
    let contexts: FxHashSet<_> = olds.chain(nexts).flatten().collect();
    if contexts.is_empty() {
        return;
    }
    for (frame, changed) in [(old, changed_old), (next, changed_next)] {
        let among = |&index: &usize| context(frame, index).is_some_and(|c| contexts.contains(&c));
        changed.extend((0..frame.display_list.len()).filter(among));
        changed.sort_unstable();
        changed.dedup();
    }
}

fn change(
    item: &DisplayItem,
    bounds: Rect,
    fringe: f32,
    at: usize,
    viewport: Viewport,
) -> Option<Change> {
    Some(Change {
        at,
        effect: item.properties.effect,
        area: in_window(grown(bounds, fringe / viewport.scale as f32), viewport)?,
    })
}

fn grown(rect: Rect, by: f32) -> Rect {
    Rect::new(
        rect.origin.x - by,
        rect.origin.y - by,
        rect.size.width + 2.0 * by,
        rect.size.height + 2.0 * by,
    )
}

fn in_window(area: Rect, viewport: Viewport) -> Option<Rect> {
    let window = Rect::new(0.0, 0.0, viewport.css.width, viewport.css.height);
    area.intersection(&window)
}

/// Whether all that is drawn before an effect group is the same in two frames,
/// and its backdrop filter too.
pub fn same_below(old: &Frame, next: &Frame, id: EffectId) -> bool {
    let trees = [&old.property_trees, &next.property_trees];
    let same_trees = trees[0] == trees[1];
    if same_trees && Arc::ptr_eq(&old.display_list, &next.display_list) {
        return true;
    }
    // A box further up can change the order of those below in its context.
    if !planes(&trees[1].transforms).is_empty() {
        return false;
    }
    let order = effect_order(next).unwrap_or_default();
    let Some(&(_, first)) = order.iter().find(|(effect, _)| *effect == id) else {
        return false;
    };
    // The first item of the group tells whether the group itself changed.
    let below = &next.display_list[..=first];
    if old.display_list.get(..=first) != Some(below) {
        return false;
    }
    same_trees
        || Moved::between(trees[0], trees[1], &world_transforms(trees[1]))
            .is_some_and(|moved| !below.iter().any(|item| moved.has(item)))
}

/// The damage of items that draw differently though nothing in the frame's
/// trees moved, such as a scrollbar under the pointer. They are given by their
/// places in the list. `None` if it has no bounds.
pub fn chrome_damage(
    old: &Frame,
    next: &Frame,
    viewport: Viewport,
    items: impl Iterator<Item = usize>,
) -> Option<Vec<Rect>> {
    let world = world_transforms(&next.property_trees);
    let mut changes = Vec::new();
    for index in items {
        let item = &next.display_list[index];
        let matrix = world[item.properties.transform.0 as usize];
        let bounds = project_bounds(item.bounds, matrix)?;
        changes.extend(change(item, bounds, 1.0, index + 1, viewport));
    }
    spread((old, &world), (next, &world), viewport, changes)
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
