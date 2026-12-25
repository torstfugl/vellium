// SPDX-License-Identifier: MIT

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};
use vellium_types::{
    DocumentId, NodeId, Rect,
    render::{ResourceSeq, Viewport},
};

use crate::{
    BorderSide, BorderStyle, CommittedFrame, Damage, DisplayItem, EffectId, Frame, ImageSource,
    Matrix, Primitive, PropertyTrees, RoundedRect, ScrollNode,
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
                .map(|(a, b)| !same_bars(a, b))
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

/// Whether the scrollbars of a node look the same. How far around the view its
/// frame has been painted and where the document knows it to be don't show.
fn same_bars(a: &ScrollNode, b: &ScrollNode) -> bool {
    a == b
        || *a
            == ScrollNode {
                generation: a.generation,
                moved: a.moved,
                covers: a.covers,
                ..b.clone()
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
    drawn_damage(previous, viewport, next, changed, &FxHashSet::default())
}

/// Like [`frame_damage`], and also follows boxes that fade or move, whose
/// property trees differ, and `canvases` that have other pixels though
/// `changed` leaves them out. The areas only say which pixels to draw again. Empty
/// ones do not mean that the frames are the same in other ways.
pub fn drawn_damage(
    previous: &CommittedFrame,
    viewport: Viewport,
    next: &Frame,
    changed: ResourceSeq,
    canvases: &FxHashSet<(DocumentId, NodeId)>,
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
    if moved.is_none() && canvases.is_empty() && old.display_list == next.display_list {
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
        canvases,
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
    /// The items of the old list that left, or have another place among the
    /// others. Those count as new in the next list.
    pub gone: Vec<usize>,
    /// The place in the next list of each item of the old one, as [`Change`]
    /// has it.
    pub places: Vec<usize>,
}

impl Matched {
    pub fn find(olds: &[DisplayItem], nexts: &[DisplayItem]) -> Self {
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
        let middle = &nexts[start..nexts.len() - end];
        let mut found: Vec<_> = middle
            .iter()
            .map(|next| before.remove(&(next.document, next.id)))
            .collect();
        keep_order(&mut found);
        let last = (olds.len() - end..olds.len()).map(Some);
        let kept: Vec<_> = (0..start).map(Some).chain(found).chain(last).collect();
        let mut places = vec![0; olds.len()];
        for (index, old) in kept.iter().enumerate() {
            if let Some(old) = *old {
                places[old] = index + 1;
            }
        }
        let gone = (start..olds.len() - end)
            .filter(|&index| places[index] == 0)
            .collect();
        for index in 1..places.len() {
            places[index] = places[index].max(places[index - 1]);
        }
        Self { kept, gone, places }
    }
}

/// Drops as few of the places as it takes for the others to go up.
fn keep_order(places: &mut [Option<usize>]) {
    if places.iter().flatten().is_sorted() {
        return;
    }
    // The longest run that goes up. For each length, the index that ends such a
    // run at the lowest place, and for each index the one before it.
    let mut ends: Vec<usize> = Vec::new();
    let mut previous = vec![None; places.len()];
    for (index, place) in places.iter().enumerate() {
        if place.is_some() {
            let length = ends.partition_point(|&end| places[end] < *place);
            previous[index] = length.checked_sub(1).map(|shorter| ends[shorter]);
            match ends.get_mut(length) {
                Some(end) => *end = index,
                None => ends.push(index),
            }
        }
    }
    let mut stays = vec![false; places.len()];
    let mut at = ends.last().copied();
    while let Some(index) = at {
        stays[index] = true;
        at = previous[index];
    }
    for (place, stays) in places.iter_mut().zip(stays) {
        *place = place.filter(|_| stays);
    }
}

/// The items that draw differently. `None` if where they draw is unknown.
fn differences(
    (old, before_world): Drawn<'_>,
    (next, world): Drawn<'_>,
    moved: Option<&Moved>,
    canvases: &FxHashSet<(DocumentId, NodeId)>,
    viewport: Viewport,
) -> Option<Vec<Change>> {
    let (olds, nexts) = (&old.display_list, &next.display_list);
    let Matched { kept, gone, places } = Matched::find(olds, nexts);
    let same_list = Arc::ptr_eq(olds, nexts);
    // There the change of one can show in others.
    let spatial = !planes(&next.property_trees.transforms).is_empty();
    // The items that draw differently, from the old list and the new one, each
    // with its place in the new one as `Change` has it.
    let mut changed_old = Vec::new();
    let mut changed_next = Vec::new();
    let mut changes = Vec::new();
    let mut add = |item: &DisplayItem, world: &[Matrix], at: usize, area: Rect| {
        let effect = item.properties.effect;
        let area = drawn_part(item, area, world, viewport)?;
        changes.extend(in_window(area, viewport).map(|area| Change { at, effect, area }));
        Some(())
    };
    for (index, (next, kept)) in nexts.iter().zip(kept).enumerate() {
        let Some(old) = kept else {
            changed_next.push(index);
            continue;
        };
        let moves = moved.is_some_and(|m| m.has(next));
        if !moves && (same_list || same_pixels(&olds[old], next)) {
            if canvas(next).is_some_and(|id| canvases.contains(&(next.document, id))) {
                changed_next.push(index);
            }
            continue;
        }
        if !moves
            && !spatial
            && let Some(sides) = changed_sides(&olds[old], next)
        {
            for side in sides {
                add(next, world, index + 1, side)?;
            }
            continue;
        }
        changed_old.push(old);
        changed_next.push(index);
    }
    changed_old.extend(gone);
    add_contexts(old, &mut changed_old, next, &mut changed_next);
    for index in changed_old {
        let item = &olds[index];
        add(item, before_world, places[index], item.ink()?)?;
    }
    for index in changed_next {
        add(&nexts[index], world, index + 1, nexts[index].ink()?)?;
    }
    Some(changes)
}

/// The canvas that an item shows.
fn canvas(item: &DisplayItem) -> Option<NodeId> {
    match &item.primitive {
        Primitive::Image(image) => match image.source {
            ImageSource::Canvas { id, .. } => Some(id),
            ImageSource::Decoded(_) => None,
        },
        _ => None,
    }
}

/// Whether two items draw the same. What a canvas holds is not in its item, and
/// the version there goes up with every resource.
fn same_pixels(a: &DisplayItem, b: &DisplayItem) -> bool {
    let (Primitive::Image(x), Primitive::Image(y)) = (&a.primitive, &b.primitive) else {
        return a == b;
    };
    canvas(a).is_some()
        && canvas(a) == canvas(b)
        && (a.document, a.id, a.bounds, a.properties) == (b.document, b.id, b.bounds, b.properties)
        && (x.src, x.dst, x.sampling) == (y.src, y.dst, y.sampling)
        || a == b
}

/// How far from the edges of a box its round corners show, with room for the
/// snap to whole pixels. Zero without any.
fn corners(shape: &RoundedRect) -> f32 {
    let radii = shape.radii.iter();
    let largest = radii.fold(0.0, |most: f32, radius| {
        most.max(radius.width).max(radius.height)
    });
    if largest > 0.0 { largest + 2.0 } else { 0.0 }
}

/// Where the shadow of a box shows. It leaves out the box itself.
fn around(shape: &RoundedRect, bounds: Rect) -> [Rect; 4] {
    let corner = corners(shape);
    let [left, top] = [bounds.origin.x, bounds.origin.y];
    let [from_x, from_y] = [shape.rect.origin.x + corner, shape.rect.origin.y + corner];
    let [to_x, to_y] = [shape.rect.max_x() - corner, shape.rect.max_y() - corner];
    let [right, bottom] = [bounds.max_x(), bounds.max_y()];
    [
        Rect::new(left, top, right - left, from_y - top),
        Rect::new(left, to_y, right - left, bottom - to_y),
        Rect::new(left, top, from_x - left, bottom - top),
        Rect::new(to_x, top, right - to_x, bottom - top),
    ]
}

/// Whether no corner is an ellipse. Where the arc of one starts, its soft edge
/// has a small step, and the size of the box decides which side of that a pixel
/// is on.
fn round(shape: &RoundedRect) -> bool {
    let mut radii = shape.radii.iter();
    radii.all(|radius| radius.width == radius.height)
}

/// The inner edge of a border. Sides of other widths make its corners ellipses.
fn inner(shape: &RoundedRect, sides: &[BorderSide; 4]) -> RoundedRect {
    shape.inset(sides.map(|side| side.width.max(0.0)))
}

/// Where two sides of other colors meet, the size of the box decides which of
/// them takes a pixel.
fn one_solid_color(sides: &[BorderSide; 4]) -> bool {
    let mut shown = sides.iter().filter(|side| side.width > 0.0).peekable();
    let color = shown.peek().map(|side| side.color);
    shown.all(|side| side.style == BorderStyle::Solid && Some(side.color) == color)
}

/// Where a box looks different whose edges are elsewhere, in its own space.
/// `None` if more than that can differ, or if it is less to draw the box where it
/// was and where it is. A page that grows below the window leaves what is in the
/// window as it is.
fn changed_sides(old: &DisplayItem, next: &DisplayItem) -> Option<Vec<Rect>> {
    if old.properties != next.properties {
        return None;
    }
    // How far from its edges a box can look different than further in.
    let (a, b, depth) = match (&old.primitive, &next.primitive) {
        (
            Primitive::RoundedRect { shape: a, color: x },
            Primitive::RoundedRect { shape: b, color: y },
        ) if x == y => (a, b, 0.0),
        (Primitive::Border { shape: a, sides: x }, Primitive::Border { shape: b, sides: y })
            if x == y && one_solid_color(x) && round(&inner(a, x)) =>
        {
            (
                a,
                b,
                x.iter().fold(0.0, |most: f32, side| most.max(side.width)),
            )
        }
        (
            Primitive::Shadow {
                shape: a,
                shadow: x,
            },
            Primitive::Shadow {
                shape: b,
                shadow: y,
            },
        ) if x == y && !x.inset => {
            return Some([around(a, old.bounds), around(b, next.bounds)].concat());
        }
        _ => return None,
    };
    let corner = corners(a);
    // In a box that its corners fill, all of them get smaller once it is
    // snapped to whole pixels.
    let fits = |shape: &RoundedRect| {
        let least = shape.rect.size.width.min(shape.rect.size.height);
        least > 0.0 && least >= 2.0 * corner
    };
    if !round(a) || a.radii != b.radii || !fits(a) || !fits(b) {
        return None;
    }
    let depth = depth.max(corner);
    let (from, to) = (old.bounds, next.bounds);
    let [left, top] = [
        from.origin.x.min(to.origin.x),
        from.origin.y.min(to.origin.y),
    ];
    let [right, bottom] = [from.max_x().max(to.max_x()), from.max_y().max(to.max_y())];
    let mut sides = Vec::new();
    if a.rect.origin.y != b.rect.origin.y {
        let end = a.rect.origin.y.max(b.rect.origin.y) + depth;
        sides.push(Rect::new(left, top, right - left, end - top));
    }
    if a.rect.max_y() != b.rect.max_y() {
        let start = a.rect.max_y().min(b.rect.max_y()) - depth;
        sides.push(Rect::new(left, start, right - left, bottom - start));
    }
    if a.rect.origin.x != b.rect.origin.x {
        let end = a.rect.origin.x.max(b.rect.origin.x) + depth;
        sides.push(Rect::new(left, top, end - left, bottom - top));
    }
    if a.rect.max_x() != b.rect.max_x() {
        let start = a.rect.max_x().min(b.rect.max_x()) - depth;
        sides.push(Rect::new(start, top, right - start, bottom - top));
    }
    let size = |rect: Rect| rect.size.width * rect.size.height;
    let drawn: f32 = sides.iter().copied().map(size).sum();
    (drawn < size(from) + size(to)).then_some(sides)
}

/// Where an item leaves pixels, with the edge that antialiasing gives it.
/// `None` if that has no bounds.
pub(crate) fn drawn_area(item: &DisplayItem, world: &[Matrix], viewport: Viewport) -> Option<Rect> {
    drawn_part(item, item.ink()?, world, viewport)
}

/// The same for a part of what an item draws, in its own space.
fn drawn_part(
    item: &DisplayItem,
    part: Rect,
    world: &[Matrix],
    viewport: Viewport,
) -> Option<Rect> {
    let matrix = world[item.properties.transform.0 as usize];
    let bounds = project_bounds(part, matrix)?;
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
