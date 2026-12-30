// SPDX-License-Identifier: MIT
//! What is left to draw after the pixels of a scrollport have moved along with
//! what scrolls in it.

use std::{collections::BTreeMap, sync::Arc};

use vellium_types::{
    Point, Rect, Size,
    render::{GlyphKey, ResourceSeq, Viewport},
};

use crate::{
    BorderSide, ClipNode, ClipShape, CommittedFrame, Compose, DisplayItem, EffectId, Frame, Matrix,
    Primitive, PropertyTrees, RoundedRect, ScrollId,
    aligned::aligned,
    backdrop_bounds,
    damage::{Matched, drawn_area, project_bounds},
    effect_order,
    hit::world_transforms,
    outsets, pixel_aligned, planes,
    solid::solid_part,
    spread::{Change, Drawn, spread, union},
};

/// A scroll between two frames.
#[derive(Clone, Debug, PartialEq)]
pub struct Scrolled {
    /// The scrollport, in CSS pixels.
    pub port: Rect,
    /// How many device pixels what is in the port moves by.
    pub by: [i64; 2],
    /// Where the window is still wrong after that, next to the strips that the
    /// move leaves open, in CSS pixels.
    pub redraw: Vec<Rect>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Motion {
    Still,
    /// Moves with what scrolls in the port.
    Rides,
    /// Sticks to something, or moves in a way of its own.
    Other,
}

/// What a clip and those around it do, the same in both frames.
#[derive(Clone, Copy, Debug)]
struct Clips {
    /// They cut nothing off in the port, or what they cut off moves along.
    whole: bool,
    /// One of them ends where the port does.
    ends_at_port: bool,
    /// They stay as they are.
    still: bool,
}

/// What an effect and those around it do, the same in both frames.
#[derive(Clone, Copy, Debug)]
struct Effects {
    /// Each pixel depends only on what is drawn there.
    plain: bool,
    /// They are plain and their opacity stays.
    steady: bool,
    /// See [`Clips`].
    whole: bool,
    still: bool,
}

/// `None` if the frames differ in another way than one scroller at another
/// offset with some items changed, or if nothing moves by whole device pixels.
/// `changed` is the last resource update that changes frames already drawn.
pub fn scrolled(
    previous: &CommittedFrame,
    viewport: Viewport,
    next: &Frame,
    changed: ResourceSeq,
) -> Option<Scrolled> {
    let old = &previous.frame;
    if old.focus != next.focus || previous.viewport != viewport || changed > old.resource_updates {
        return None;
    }
    if old.property_trees.scrolls == next.property_trees.scrolls {
        return None;
    }
    let both = aligned(old, next);
    let [old, next] = both.as_ref().map_or([old, next], |[old, next]| [old, next]);
    let trees = [&old.property_trees, &next.property_trees];
    let id = scroller(trees)?;
    let same_list = Arc::ptr_eq(&old.display_list, &next.display_list);
    // Which of the boxes in a 3D space is in front can change with any of them.
    if !same_list
        && trees
            .iter()
            .any(|trees| !planes(&trees.transforms).is_empty())
    {
        return None;
    }
    let worlds = trees.map(world_transforms);
    let node = &trees[1].scrolls[id.0 as usize];
    let space = worlds[1][node.space.0 as usize];
    if space != worlds[0][node.space.0 as usize] || !translation_only(space) {
        return None;
    }
    let port = project_bounds(node.scrollport, space)?;
    let matched = Matched::find(&old.display_list, &next.display_list);
    let motions = trees.map(|trees| motions(trees, id));

    let mut scroll = Scroll {
        drawn: [(old, &worlds[0]), (next, &worlds[1])],
        motions: &motions,
        port,
        by: [0; 2],
        slack: slack(trees, id, viewport),
        viewport,
        corners: Vec::new(),
        masks: Vec::new(),
    };
    scroll.by = scroll.most_common_move(&matched, id)?;
    let changes = scroll.changes(&matched)?;
    let redraw = spread(scroll.drawn[0], scroll.drawn[1], viewport, changes)?;
    Some(Scrolled {
        port,
        by: scroll.by,
        redraw,
    })
}

/// The one scroller that is at another offset.
fn scroller([a, b]: [&PropertyTrees; 2]) -> Option<ScrollId> {
    let mut moved = a
        .scrolls
        .iter()
        .zip(&*b.scrolls)
        .enumerate()
        .filter(|(_, (a, b))| a.initial_offset != b.initial_offset);
    let (index, (a, b)) = moved.next()?;
    let same = a.owner == b.owner && a.space == b.space && a.scrollport == b.scrollport;
    (index > 0 && same && moved.next().is_none()).then_some(ScrollId(index as u32))
}

/// Far down a page, an f32 offset can't sit exactly on a device pixel.
fn slack(trees: [&PropertyTrees; 2], id: ScrollId, viewport: Viewport) -> f64 {
    let largest = trees
        .map(|trees| trees.scrolls[id.0 as usize].initial_offset)
        .iter()
        .fold(0.0, |most: f32, at| at.x.abs().max(at.y.abs()).max(most));
    (f64::from(largest) * viewport.scale * f64::from(f32::EPSILON)).max(1e-4)
}

fn motions(trees: &PropertyTrees, id: ScrollId) -> Vec<Motion> {
    let mut motions: Vec<Motion> = Vec::with_capacity(trees.transforms.len());
    for node in &*trees.transforms {
        let parent = motions.get(node.parent.0 as usize);
        let mut motion = parent.copied().unwrap_or(Motion::Still);
        if node.sticky.is_some_and(|sticky| sticky.scroll == id) {
            motion = Motion::Other;
        }
        if node.scroll == id {
            motion = if motion == Motion::Still {
                Motion::Rides
            } else {
                Motion::Other
            };
        }
        motions.push(motion);
    }
    motions
}

/// Compares the old frame, once the pixels in the port have moved, with the
/// next one.
struct Scroll<'a> {
    drawn: [Drawn<'a>; 2],
    motions: &'a [Vec<Motion>; 2],
    port: Rect,
    /// In device pixels.
    by: [i64; 2],
    slack: f64,
    viewport: Viewport,
    /// Of the still boxes around the port, and the parts of it that still masks
    /// do not leave whole.
    corners: Vec<Rect>,
    /// The effects that are still masks, with all in them.
    masks: Vec<bool>,
}

impl Scroll<'_> {
    /// A page that puts something in above the view scrolls by its height as
    /// well, so the offsets don't tell how far things go.
    fn most_common_move(&self, matched: &Matched, id: ScrollId) -> Option<[i64; 2]> {
        let scale = self.viewport.scale;
        let [(old, before), (next, after)] = self.drawn;
        let offsets =
            [old, next].map(|frame| frame.property_trees.scrolls[id.0 as usize].initial_offset);
        let plain = [offsets[0].x - offsets[1].x, offsets[0].y - offsets[1].y]
            .map(|by| f64::from(by) * scale);
        let whole = plain.iter().all(|by| (by - by.round()).abs() <= self.slack);
        if Arc::ptr_eq(&old.display_list, &next.display_list) {
            return whole.then(|| plain.map(|by| by.round() as i64));
        }
        let mut moves = BTreeMap::<[i64; 2], usize>::new();
        for (next, kept) in next.display_list.iter().zip(&matched.kept) {
            let Some(old) = kept.map(|index| &old.display_list[index]) else {
                continue;
            };
            let spaces = [old, next].map(|item| item.properties.transform.0 as usize);
            if self.motion(spaces) != Motion::Rides {
                continue;
            }
            let from = project_bounds(old.bounds, before[spaces[0]]);
            let to = project_bounds(next.bounds, after[spaces[1]]);
            let (Some(from), Some(to)) = (from, to) else {
                continue;
            };
            if from.intersection(&self.port).is_none() && to.intersection(&self.port).is_none() {
                continue;
            }
            let by = [to.origin.x - from.origin.x, to.origin.y - from.origin.y]
                .map(|by| (f64::from(by) * scale).round() as i64);
            *moves.entry(by).or_default() += 1;
        }
        let most = moves.into_iter().max_by_key(|&(_, count)| count);
        most.map(|(by, _)| by)
            .or_else(|| whole.then(|| plain.map(|by| by.round() as i64)))
    }

    /// How something moves whose spaces are these in the two frames.
    fn motion(&self, spaces: [usize; 2]) -> Motion {
        let [a, b] = [0, 1].map(|frame| self.motions[frame][spaces[frame]]);
        if a == b { a } else { Motion::Other }
    }

    fn changes(&mut self, matched: &Matched) -> Option<Vec<Change>> {
        let [(old, before), (next, after)] = self.drawn;
        let clips = self.clips();
        let effects = self.effects(&clips);
        self.find_masks();
        let scrolls = [old, next].map(|frame| &frame.property_trees.scrolls);
        let same_list = Arc::ptr_eq(&old.display_list, &next.display_list);
        let mut changes = Vec::new();
        let mut add = |at, effect, area: Option<Rect>| {
            changes.extend(area.map(|area| Change { at, effect, area }));
        };
        for (index, (b, kept)) in next.display_list.iter().zip(&matched.kept).enumerate() {
            let at = index + 1;
            let to = b.properties;
            let Some(a) = kept.map(|index| &old.display_list[index]) else {
                add(at, to.effect, Some(drawn_area(b, after, self.viewport)?));
                continue;
            };
            let from = a.properties;
            let bar = matches!(b.primitive, Primitive::Scrollbar { scroll, .. }
                if scrolls[0][scroll.0 as usize] != scrolls[1][scroll.0 as usize]);
            let spaces = [from, to].map(|refs| refs.transform.0 as usize);
            let motion = if bar {
                Motion::Other
            } else {
                self.motion(spaces)
            };
            let same_groups = from.clip == to.clip && from.effect == to.effect;
            let clip = clips[to.clip.0 as usize];
            let effect = effects[to.effect.0 as usize];
            let steady = same_groups && effect.steady;
            let still = motion == Motion::Still
                && steady
                && clip.still
                && effect.still
                && before[spaces[0]] == after[spaces[1]]
                && (same_list || (&a.primitive, a.bounds) == (&b.primitive, b.bounds));
            let whole = steady && clip.whole && effect.whole;
            let settled = whole
                && match motion {
                    Motion::Rides => {
                        clip.ends_at_port
                            && self.moves_along(a, b, [before[spaces[0]], after[spaces[1]]])
                    }
                    Motion::Still => {
                        still
                            && (self.is_in_mask(to.effect)
                                || self.is_even(&b.primitive, after[spaces[1]]))
                    }
                    Motion::Other => false,
                };
            if settled {
                continue;
            }
            let mut old_area = Some(drawn_area(a, before, self.viewport)?);
            let mut new_area = Some(drawn_area(b, after, self.viewport)?);
            // What stays as it is only comes out wrong in the port. A filter
            // brings pixels into the port from outside.
            if still || (same_groups && clip.ends_at_port && effect.plain) {
                old_area = self.in_port(old_area);
                new_area = self.in_port(new_area);
            }
            add(at, to.effect, new_area);
            let plain = effects[from.effect.0 as usize].plain;
            add(at, from.effect, self.carried(old_area, plain));
            if !still {
                add(at, from.effect, old_area);
            }
        }
        for &index in &matched.gone {
            let item = &old.display_list[index];
            let area = Some(drawn_area(item, before, self.viewport)?);
            let effect = item.properties.effect;
            let at = matched.places[index];
            add(at, effect, area);
            let plain = effects[effect.0 as usize].plain;
            add(at, effect, self.carried(area, plain));
        }
        for corner in std::mem::take(&mut self.corners) {
            let area = self.in_port(Some(corner));
            add(0, EffectId(0), area);
            add(0, EffectId(0), self.carried(area, true));
        }
        self.backdrops(&effects, &mut changes)?;
        Some(changes)
    }

    /// A backdrop filter shows what is around it, so it changes as a whole
    /// where that is in the port.
    fn backdrops(&self, effects: &[Effects], changes: &mut Vec<Change>) -> Option<()> {
        let trees = self.drawn.map(|(frame, _)| &frame.property_trees);
        let none = |trees: &PropertyTrees| trees.effects.iter().all(|e| e.backdrop.is_empty());
        if trees.into_iter().all(none) {
            return Some(());
        }
        let scale = self.viewport.scale as f32;
        for (id, first) in effect_order(self.drawn[1].0)? {
            let nodes = trees.map(|trees| &trees.effects[id.0 as usize]);
            if nodes.iter().all(|node| node.backdrop.is_empty()) {
                continue;
            }
            let mut areas = [Rect::default(); 2];
            for (area, (frame, world)) in areas.iter_mut().zip(self.drawn) {
                *area = backdrop_bounds(&frame.property_trees, world, id, self.viewport)?;
            }
            let near = nodes.iter().zip(areas).any(|(node, area)| {
                let [left, top, right, bottom] =
                    outsets(&node.backdrop, scale).map(|side| side as f32 / scale);
                let around = Rect::new(
                    area.origin.x - left,
                    area.origin.y - top,
                    area.size.width + left + right,
                    area.size.height + top + bottom,
                );
                around.intersection(&self.port).is_some()
            });
            let parent = nodes[1].parent;
            let same = nodes[0] == nodes[1] && areas[0] == areas[1];
            if !near && same && effects[parent.0 as usize].steady {
                continue;
            }
            let carried = self.carried(Some(areas[0]), false);
            let areas = areas.into_iter().chain(carried);
            changes.extend(areas.map(|area| Change {
                at: first + 1,
                effect: parent,
                area,
            }));
        }
        Some(())
    }

    fn in_port(&self, area: Option<Rect>) -> Option<Rect> {
        area?.intersection(&self.port)
    }

    /// Where something is once the pixels have moved, in the port only if no
    /// filter spreads it from there.
    fn carried(&self, area: Option<Rect>, plain: bool) -> Option<Rect> {
        let area = if plain { self.in_port(area)? } else { area? };
        let [x, y] = self.by.map(|by| (by as f64 / self.viewport.scale) as f32);
        let moved = Rect::new(
            area.origin.x + x,
            area.origin.y + y,
            area.size.width,
            area.size.height,
        );
        if plain {
            self.in_port(Some(moved))
        } else {
            Some(moved)
        }
    }

    fn effects(&self, clips: &[Clips]) -> Vec<Effects> {
        let [a, b] = self.drawn.map(|(frame, _)| &frame.property_trees.effects);
        let mut effects: Vec<Effects> = Vec::with_capacity(b.len());
        for (a, b) in a.iter().zip(&**b) {
            let around = effects
                .get(b.parent.0 as usize)
                .copied()
                .unwrap_or(Effects {
                    plain: true,
                    steady: true,
                    whole: true,
                    still: true,
                });
            let plain = a.is_plain() && b.is_plain() && a.parent == b.parent;
            let same = (a.opacity, a.isolated, a.clip, a.compose)
                == (b.opacity, b.isolated, b.clip, b.compose);
            let clip = clips[b.clip.0 as usize];
            effects.push(Effects {
                plain: around.plain && plain,
                steady: around.steady && plain && same,
                whole: around.whole && clip.whole,
                still: around.still && clip.still,
            });
        }
        effects
    }

    fn clips(&mut self) -> Vec<Clips> {
        let [(old, before), (next, after)] = self.drawn;
        let [olds, nexts] = [old, next].map(|frame| &frame.property_trees.clips);
        let mut clips: Vec<Clips> = Vec::with_capacity(nexts.len());
        for (index, (a, b)) in olds.iter().zip(&**nexts).enumerate() {
            let around = clips.get(b.parent.0 as usize).filter(|_| index > 0);
            let Some(&around) = around else {
                clips.push(Clips {
                    whole: true,
                    ends_at_port: false,
                    still: true,
                });
                continue;
            };
            let spaces = [a, b].map(|node| node.space.0 as usize);
            let worlds = [before[spaces[0]], after[spaces[1]]];
            let motion = self.motion(spaces);
            let still = motion == Motion::Still && a == b && worlds[0] == worlds[1];
            let (whole, ends_at_port) = match motion {
                Motion::Rides => (self.clip_moves_along([a, b], worlds), false),
                Motion::Still if still => self.holds_port(b, worlds[1]),
                _ => (false, false),
            };
            let same_parent = a.parent == b.parent;
            clips.push(Clips {
                whole: around.whole && whole && same_parent,
                ends_at_port: around.ends_at_port || ends_at_port,
                still: around.still && still,
            });
        }
        clips
    }

    /// Whether a still clip has all of the port in it, and ends there.
    fn holds_port(&mut self, node: &ClipNode, world: Matrix) -> (bool, bool) {
        let shape = match &node.shape {
            Some(ClipShape::Rect(rect)) => RoundedRect::new(*rect, [Size::default(); 4]),
            Some(ClipShape::RoundedRect(shape)) => *shape,
            _ => return (false, false),
        };
        let holds = self.holds(shape, world);
        let ends = project_bounds(shape.rect, world) == Some(self.port);
        (holds, holds && ends)
    }

    fn clip_moves_along(&self, [a, b]: [&ClipNode; 2], worlds: [Matrix; 2]) -> bool {
        if a.shape == b.shape && self.space_moves_along(worlds) {
            return true;
        }
        match (&a.shape, &b.shape) {
            (Some(ClipShape::Rect(a)), Some(ClipShape::Rect(b))) => {
                self.box_moves_along([*a, *b], worlds)
            }
            (Some(ClipShape::RoundedRect(a)), Some(ClipShape::RoundedRect(b))) => {
                a.radii == b.radii && self.box_moves_along([a.rect, b.rect], worlds)
            }
            (
                Some(ClipShape::AxisAligned { rect: a, axes: x }),
                Some(ClipShape::AxisAligned { rect: b, axes: y }),
            ) => x == y && self.box_moves_along([*a, *b], worlds),
            _ => false,
        }
    }

    /// Whether an item draws the same pixels, only as far from where it was as
    /// the port's pixels move.
    fn moves_along(&self, a: &DisplayItem, b: &DisplayItem, worlds: [Matrix; 2]) -> bool {
        let same = std::ptr::eq(a, b) || (a.bounds == b.bounds && a.primitive == b.primitive);
        if same && self.space_moves_along(worlds) {
            return true;
        }
        match (&a.primitive, &b.primitive) {
            (
                Primitive::RoundedRect { shape: a, color: x },
                Primitive::RoundedRect { shape: b, color: y },
            ) => x == y && a.radii == b.radii && self.box_moves_along([a.rect, b.rect], worlds),
            (
                Primitive::Border { shape: a, sides: x },
                Primitive::Border { shape: b, sides: y },
            ) => {
                let inner = [a, b].map(|shape| inside(*shape, x).rect);
                x == y
                    && a.radii == b.radii
                    && self.box_moves_along([a.rect, b.rect], worlds)
                    && self.box_moves_along(inner, worlds)
            }
            (Primitive::GlyphRun(a), Primitive::GlyphRun(b)) => {
                let units = GlyphKey::units(self.viewport.scale);
                let spaces = worlds.map(|world| self.nearest_pixels(world));
                let ([Some(from), Some(to)], true) = (spaces, a.color == b.color) else {
                    return false;
                };
                let moves =
                    |(&(a, from_at), &(b, to_at)): (&(GlyphKey, Point), &(GlyphKey, Point))| {
                        let [old, new] = [a.device_origin(from_at), b.device_origin(to_at)];
                        a == b
                            && a.scale == units
                            && [0, 1].into_iter().all(|axis| {
                                let moved = f64::from(new[axis]) - f64::from(old[axis]);
                                moved + to[axis] - from[axis] == self.by[axis] as f64
                            })
                    };
                a.glyphs.len() == b.glyphs.len() && a.glyphs.iter().zip(&*b.glyphs).all(moves)
            }
            _ => false,
        }
    }

    fn space_moves_along(&self, [a, b]: [Matrix; 2]) -> bool {
        let same = |axis: usize| a[axis] == b[axis];
        let scale = self.viewport.scale;
        // Text and patterns start on the nearest whole pixel.
        let nearest = match [a, b].map(|world| self.nearest_pixels(world)) {
            [Some(a), Some(b)] => (0..2).all(|axis| b[axis] - a[axis] == self.by[axis] as f64),
            _ => true,
        };
        nearest
            && same(0)
            && same(1)
            && same(2)
            && a[3][2..] == b[3][2..]
            && pixel_aligned(a, scale as f32) == pixel_aligned(b, scale as f32)
            && [0, 1].into_iter().all(|axis| {
                let moved = (f64::from(b[3][axis]) - f64::from(a[3][axis])) * scale;
                (moved - self.by[axis] as f64).abs() <= self.slack
            })
    }

    /// Whether the snapped edges of a box in a space on the pixel grid move
    /// along.
    fn box_moves_along(&self, rects: [Rect; 2], worlds: [Matrix; 2]) -> bool {
        let scale = self.viewport.scale;
        let mut edges = [[0.0; 4]; 2];
        for ((edges, rect), world) in edges.iter_mut().zip(rects).zip(worlds) {
            let Some(at) = self.nearest_pixels(world) else {
                return false;
            };
            if !pixel_aligned(world, scale as f32) {
                return false;
            }
            let snapped = |edge: f32| (f64::from(edge) * scale + 0.5).floor();
            *edges = [
                snapped(rect.origin.x) + at[0],
                snapped(rect.origin.y) + at[1],
                snapped(rect.max_x()) + at[0],
                snapped(rect.max_y()) + at[1],
            ];
        }
        let by = self.by.map(|by| by as f64);
        let mut sides = edges[0]
            .iter()
            .zip(edges[1])
            .zip([by[0], by[1], by[0], by[1]]);
        sides.all(|((from, to), by)| to - from == by)
    }

    /// The device pixels nearest to where a space that is only moved starts.
    fn nearest_pixels(&self, world: Matrix) -> Option<[f64; 2]> {
        let scale = self.viewport.scale as f32;
        translation_only(world)
            .then(|| [0, 1].map(|axis| f64::from((world[3][axis] * scale + 0.5).floor())))
    }

    fn is_in_mask(&self, effect: EffectId) -> bool {
        self.masks.get(effect.0 as usize) == Some(&true)
    }

    /// Finds the masks that stay in place over what scrolls. The pixels in the
    /// port move only where those leave them whole.
    fn find_masks(&mut self) {
        let (next, worlds) = self.drawn[1];
        let nodes = &next.property_trees.effects;
        if nodes.iter().all(|node| node.compose != Compose::Masks) {
            return;
        }
        // Parents come before their children.
        let mut mask_of: Vec<Option<EffectId>> = Vec::with_capacity(nodes.len());
        for (index, node) in nodes.iter().enumerate() {
            let around = mask_of.get(node.parent.0 as usize).copied().flatten();
            let space = node.space.0 as usize;
            let own = (node.compose == Compose::Masks
                && self.motions[1][space] == Motion::Still
                && translation_only(worlds[space]))
            .then_some(EffectId(index as u32));
            mask_of.push(around.or(own));
        }
        let mut items = next.display_list.iter().peekable();
        while let Some(first) = items.peek() {
            let mask_at = |item: &DisplayItem| mask_of[item.properties.effect.0 as usize];
            let Some(mask) = mask_at(first) else {
                items.next();
                continue;
            };
            let mut all = first.bounds;
            let of_mask = std::iter::from_fn(|| items.next_if(|item| mask_at(item) == Some(mask)));
            let of_mask = of_mask.inspect(|item| all = union(all, item.bounds));
            let solid = solid_part(mask, nodes, of_mask);
            let world = worlds[nodes[mask.0 as usize].space.0 as usize];
            let shown = project_bounds(all, world).and_then(|all| all.intersection(&self.port));
            let solid = solid.and_then(|solid| project_bounds(solid, world));
            if let Some(shown) = shown {
                self.corners.extend(around(shown, solid));
            }
        }
        self.masks = mask_of.iter().map(Option::is_some).collect();
    }

    /// Whether a shape that stays in place has all of the port in it. Where its
    /// round corners are goes to `corners`.
    fn holds(&mut self, shape: RoundedRect, world: Matrix) -> bool {
        if !translation_only(world)
            || !project_bounds(shape.rect, world).is_some_and(|rect| contains(rect, self.port))
        {
            return false;
        }
        let rect = shape.rect;
        let fringe = 2.0 / self.viewport.scale as f32;
        for (index, radius) in shape.radii.into_iter().enumerate() {
            if radius == Size::default() {
                continue;
            }
            let [width, height] = [radius.width + fringe, radius.height + fringe];
            let x = if index == 1 || index == 2 {
                rect.max_x() - width
            } else {
                rect.origin.x
            };
            let y = if index > 1 {
                rect.max_y() - height
            } else {
                rect.origin.y
            };
            let corner = project_bounds(Rect::new(x, y, width, height), world);
            self.corners.extend(corner);
        }
        true
    }

    /// Whether an item that stays in place looks the same all over the port, so
    /// that moving the pixels under or over it is right.
    fn is_even(&mut self, primitive: &Primitive, world: Matrix) -> bool {
        match primitive {
            Primitive::RoundedRect { shape, .. } => self.holds(*shape, world),
            Primitive::Border { shape, sides } => self.holds(inside(*shape, sides), world),
            // A shadow leaves out the box that casts it.
            Primitive::Shadow { shape, shadow } if !shadow.inset => self.holds(*shape, world),
            _ => false,
        }
    }
}

/// The inner edge of a border, with the corners of the outer one, which reach
/// at least as far into the box.
fn inside(shape: RoundedRect, sides: &[BorderSide; 4]) -> RoundedRect {
    let [top, right, bottom, left] = sides.map(|side| side.width);
    let rect = Rect::new(
        shape.rect.origin.x + left,
        shape.rect.origin.y + top,
        shape.rect.size.width - left - right,
        shape.rect.size.height - top - bottom,
    );
    RoundedRect {
        rect,
        radii: shape.radii,
    }
}

/// The parts of an area that are not in another one.
fn around(area: Rect, inner: Option<Rect>) -> Vec<Rect> {
    let Some(inner) = inner.and_then(|inner| inner.intersection(&area)) else {
        return vec![area];
    };
    let [left, top, right, bottom] = [area.origin.x, area.origin.y, area.max_x(), area.max_y()];
    let [from, to] = [inner.origin.y, inner.max_y()];
    let sides = [
        [left, top, right, from],
        [left, to, right, bottom],
        [left, from, inner.origin.x, to],
        [inner.max_x(), from, right, to],
    ];
    (sides.into_iter())
        .filter(|[left, top, right, bottom]| right > left && bottom > top)
        .map(|[left, top, right, bottom]| Rect::new(left, top, right - left, bottom - top))
        .collect()
}

fn contains(outer: Rect, inner: Rect) -> bool {
    outer.origin.x <= inner.origin.x
        && outer.origin.y <= inner.origin.y
        && outer.max_x() >= inner.max_x()
        && outer.max_y() >= inner.max_y()
}

fn translation_only(matrix: Matrix) -> bool {
    matrix[0] == [1.0, 0.0, 0.0, 0.0]
        && matrix[1] == [0.0, 1.0, 0.0, 0.0]
        && matrix[2] == [0.0, 0.0, 1.0, 0.0]
        && matrix[3][3] == 1.0
}
