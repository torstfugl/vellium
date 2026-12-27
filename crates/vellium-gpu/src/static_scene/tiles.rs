// SPDX-License-Identifier: MIT

use std::{cmp::Reverse, sync::Arc};

use vellium_paint::{
    CommittedFrame, Damage, EffectId, Primitive, ScrollId, ScrollNode, Scrolled, chrome_damage,
    drawn_damage, scrolled,
};
use vellium_types::{Rect, render::Viewport};

use super::{
    regions::parts,
    resources::Resources,
    targets::{Surface, Target},
};

pub(super) const TILE_SIZE: u32 = 512;
pub(super) const TEXTURE_BUDGET: u64 = 256 * 1024 * 1024;
pub(super) type PixelRect = [u32; 4];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TileStats {
    pub rasterized: usize,
    pub shifted: usize,
    pub reused: usize,
}

pub(super) struct TileCache {
    pub scene: Target,
    pub tiles: Vec<Tile>,
    pub previous: Option<CommittedFrame>,
    pub viewport: Viewport,
    pub below: Option<Below>,
}

/// The scene right after a backdrop filter that covers most of it, for changes
/// to what is over that. It holds only areas that were drawn before.
pub(super) struct Below {
    pub id: EffectId,
    pub surface: Surface,
    pub areas: Vec<PixelRect>,
}

impl Below {
    const MAX_AREAS: usize = 16;

    pub fn has(&self, areas: &[PixelRect]) -> bool {
        let known = |&area| {
            let mut areas = self.areas.iter();
            areas.any(|&known| intersection(known, area) == Some(area))
        };
        areas.iter().all(known)
    }

    pub fn add(&mut self, areas: &[PixelRect]) {
        self.areas
            .retain(|&known| !areas.iter().any(|&area| union(known, area) == area));
        self.areas.extend(areas);
        let extra = self.areas.len().saturating_sub(Self::MAX_AREAS);
        self.areas.drain(..extra);
    }
}

pub(super) struct Tile {
    pub area: PixelRect,
    /// Holds the pixels a scroll moves on their way back into the scene.
    /// Made when one first does.
    target: Option<Target>,
}

impl Tile {
    pub fn target(&mut self, device: &wgpu::Device) -> &Target {
        let [_, _, width, height] = self.area;
        self.target
            .get_or_insert_with(|| Target::new(device, [width, height]))
    }

    /// Where a part of the tile is in its own target.
    pub fn within(&self, [x, y, width, height]: PixelRect) -> PixelRect {
        [x - self.area[0], y - self.area[1], width, height]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Update {
    Keep,
    /// Draw this part of the tile again.
    Rasterize(PixelRect),
    /// Move pixels into the tile. Some of them can be drawn again after that.
    Shift {
        source: [u32; 2],
        destination: PixelRect,
    },
}

/// What the next frame changes in the scene.
pub(super) struct Updates {
    pub tiles: Vec<Update>,
    /// What to draw once the pixels have moved, in areas that share none.
    pub areas: Vec<PixelRect>,
}

impl TileCache {
    pub fn new(device: &wgpu::Device, viewport: Viewport, supports_view_formats: bool) -> Self {
        let [width, height] = viewport.device;
        let tiles = (0..height)
            .step_by(TILE_SIZE as usize)
            .flat_map(|y| {
                (0..width).step_by(TILE_SIZE as usize).map(move |x| Tile {
                    area: [x, y, TILE_SIZE.min(width - x), TILE_SIZE.min(height - y)],
                    target: None,
                })
            })
            .collect();
        Self {
            scene: Target::scene(device, viewport.device, supports_view_formats),
            tiles,
            previous: None,
            viewport,
            below: None,
        }
    }

    /// Drop everything but the scene and what the next frame is compared with.
    pub fn trim(&mut self) {
        for tile in &mut self.tiles {
            tile.target = None;
        }
        self.below = None;
    }

    fn all(&self) -> Updates {
        let [width, height] = self.viewport.device;
        self.damaged(vec![[0, 0, width, height]])
    }

    fn damaged(&self, damage: Vec<PixelRect>) -> Updates {
        self.moved(None, separate(damage))
    }

    fn moved(&self, motion: Option<&Motion>, areas: Vec<PixelRect>) -> Updates {
        let update = |tile: &Tile| {
            let shift = motion.and_then(|motion| motion.shift(tile.area));
            shift.unwrap_or_else(|| {
                parts(&areas, tile.area)
                    .reduce(union)
                    .map_or(Update::Keep, Update::Rasterize)
            })
        };
        Updates {
            tiles: self.tiles.iter().map(update).collect(),
            areas,
        }
    }

    pub fn updates(&mut self, frame: &CommittedFrame, resources: &Resources) -> Updates {
        let Some(old) = &self.previous else {
            return self.all();
        };
        let a = &old.frame;
        let b = &frame.frame;
        let changed = resources.changed();
        if changed > a.resource_updates {
            return self.all();
        }
        let canvases = resources.canvases_since(a.resource_updates);
        let pixels = |rects: &[Rect]| {
            let pixels = |&rect| pixel_bounds(rect, frame.viewport, false);
            rects.iter().filter_map(pixels).collect()
        };
        if !canvases.is_empty() {
            let damage = drawn_damage(old, frame.viewport, b, changed, &canvases);
            // One of them can be under the group that this is kept for.
            self.below = None;
            return match damage {
                Damage::Rects { rects, .. } => self.damaged(pixels(&rects)),
                Damage::Full => self.all(),
            };
        }
        if a.property_trees == b.property_trees && same_items(old, frame) {
            return self.damaged(Vec::new());
        }
        if let Some(damage) = scrollbar_state_damage(old, frame) {
            return self.damaged(damage);
        }
        if let Some(scroll) = scrolled(old, frame.viewport, b, changed)
            && let Some((motion, areas)) = motion(&scroll, frame.viewport)
        {
            return self.moved(Some(&motion), areas);
        }
        let damage = match &b.damage {
            Damage::Rects { base, .. }
                if *base == old.id && a.property_trees == b.property_trees =>
            {
                b.damage.clone()
            }
            // Something fades or moves, or frames between these two were never
            // drawn.
            _ => drawn_damage(old, frame.viewport, b, changed, &canvases),
        };
        let Damage::Rects { rects, .. } = damage else {
            return self.all();
        };
        self.damaged(pixels(&rects))
    }
}

pub(super) fn intersection(a: PixelRect, b: PixelRect) -> Option<PixelRect> {
    let x = a[0].max(b[0]);
    let y = a[1].max(b[1]);
    let right = (a[0] + a[2]).min(b[0] + b[2]);
    let bottom = (a[1] + a[3]).min(b[1] + b[3]);
    (right > x && bottom > y).then(|| [x, y, right - x, bottom - y])
}

pub(super) fn union(a: PixelRect, b: PixelRect) -> PixelRect {
    let x = a[0].min(b[0]);
    let y = a[1].min(b[1]);
    let right = (a[0] + a[2]).max(b[0] + b[2]);
    let bottom = (a[1] + a[3]).max(b[1] + b[3]);
    [x, y, right - x, bottom - y]
}

/// How many pixels are in an area.
pub(super) fn size([_, _, width, height]: PixelRect) -> u64 {
    u64::from(width) * u64::from(height)
}

/// The same pixels in fewer areas, where damage crossed from tile to tile.
pub(super) fn joined(areas: Vec<PixelRect>) -> Vec<PixelRect> {
    let mut joined: Vec<PixelRect> = Vec::new();
    for mut area in areas {
        while let Some(at) = joined
            .iter()
            .position(|&other| size(union(area, other)) == size(area) + size(other))
        {
            area = union(area, joined.swap_remove(at));
        }
        joined.push(area);
    }
    joined
}

pub(super) fn pixel_bounds(rect: Rect, viewport: Viewport, aligned: bool) -> Option<PixelRect> {
    let scale = viewport.scale;
    let [mut x, mut y, mut right, mut bottom] =
        [rect.origin.x, rect.origin.y, rect.max_x(), rect.max_y()]
            .map(|edge| f64::from(edge) * scale);
    if ![x, y, right, bottom].iter().all(|edge| edge.is_finite()) {
        return None;
    }
    if aligned {
        if [x, y, right, bottom]
            .iter()
            .any(|edge| (edge - edge.round()).abs() > 1e-4)
        {
            return None;
        }
        [x, y, right, bottom] = [x.round(), y.round(), right.round(), bottom.round()];
    } else {
        [x, y, right, bottom] = [x.floor(), y.floor(), right.ceil(), bottom.ceil()];
    }
    let [width, height] = viewport.device;
    let x = x.clamp(0.0, f64::from(width)) as u32;
    let y = y.clamp(0.0, f64::from(height)) as u32;
    let right = right.clamp(0.0, f64::from(width)) as u32;
    let bottom = bottom.clamp(0.0, f64::from(height)) as u32;
    (right > x && bottom > y).then(|| [x, y, right - x, bottom - y])
}

/// The most areas that a frame draws again one by one.
const MAX_AREAS: usize = 10;

/// Drawing so many pixels more costs less than another area.
const FEW_PIXELS: i64 = 2048;

/// Few areas that share no pixel and hold all of the given ones.
pub(super) fn separate(mut areas: Vec<PixelRect>) -> Vec<PixelRect> {
    areas.sort_unstable_by_key(|&area| Reverse(size(area)));
    let mut large: Vec<PixelRect> = Vec::new();
    // Many are parts of others, such as the text in a box.
    areas.retain(|&area| {
        let held = |&other: &PixelRect| intersection(other, area) == Some(area);
        let kept = !large.iter().any(held);
        if kept && large.len() < 32 {
            large.push(area);
            return false;
        }
        kept
    });
    // Finding the best pair takes long among very many, and a large one would
    // take in much with any other.
    areas.sort_unstable_by_key(|&[x, y, ..]| [y, x]);
    let run = areas.len().div_ceil(32).max(1);
    let bounds = |run: &[PixelRect]| run.iter().copied().reduce(union);
    large.extend(areas.chunks(run).filter_map(bounds));
    let mut areas = large;
    let size = |area| size(area) as i64;
    while areas.len() > 1 {
        let pairs = (1..areas.len()).flat_map(|b| (0..b).map(move |a| (a, b)));
        // How many pixels that neither has a union would add.
        let waste = |&(a, b): &(usize, usize)| {
            let (a, b) = (areas[a], areas[b]);
            size(union(a, b)) - size(a) - size(b) + intersection(a, b).map_or(0, size)
        };
        let Some((a, b)) = pairs.min_by_key(waste) else {
            break;
        };
        if areas.len() <= MAX_AREAS && waste(&(a, b)) > FEW_PIXELS {
            break;
        }
        let other = areas.swap_remove(b);
        areas[a] = union(areas[a], other);
    }
    let mut apart: Vec<PixelRect> = Vec::new();
    for area in areas {
        let mut left = vec![area];
        for &taken in &apart {
            left = left
                .into_iter()
                .flat_map(|area| without(area, taken))
                .collect();
        }
        apart.extend(left);
    }
    joined(apart)
}

/// The parts of an area around another one.
fn without(area: PixelRect, taken: PixelRect) -> impl Iterator<Item = PixelRect> {
    let [x, y, width, height] = area;
    let parts = match intersection(area, taken) {
        None => [area, [0; 4], [0; 4], [0; 4]],
        Some([left, top, w, h]) => {
            let (right, bottom) = (left + w, top + h);
            [
                [x, y, width, top - y],
                [x, bottom, width, y + height - bottom],
                [x, top, left - x, h],
                [right, top, x + width - right, h],
            ]
        }
    };
    parts.into_iter().filter(|&[_, _, w, h]| w > 0 && h > 0)
}

/// Pixels that move inside a scrollport.
struct Motion {
    /// Where they end up.
    common: PixelRect,
    delta: [i64; 2],
}

impl Motion {
    fn new(port: PixelRect, delta: [i64; 2]) -> Option<Self> {
        let [x, y, w, h] = port.map(i64::from);
        let [dx, dy] = delta;
        if dx <= -w || dx >= w || dy <= -h || dy >= h {
            return None;
        }
        let common = [
            (x + dx.max(0)) as u32,
            (y + dy.max(0)) as u32,
            (w - dx.abs()) as u32,
            (h - dy.abs()) as u32,
        ];
        Some(Self { common, delta })
    }

    fn shift(&self, tile: PixelRect) -> Option<Update> {
        let destination = intersection(tile, self.common)?;
        Some(Update::Shift {
            source: [
                (i64::from(destination[0]) - self.delta[0]) as u32,
                (i64::from(destination[1]) - self.delta[1]) as u32,
            ],
            destination,
        })
    }
}

/// A hover, a fade or a thumb that moves ahead of the content changes pixels
/// inside the retained chrome item, including pixels its previous thumb covered.
fn scrollbar_state_damage(old: &CommittedFrame, next: &CommittedFrame) -> Option<Vec<PixelRect>> {
    let a = &old.frame.property_trees;
    let b = &next.frame.property_trees;
    if !same_items(old, next) || !a.same_structure(b) || a.scrolls.len() != b.scrolls.len() {
        return None;
    }
    let mut slots = Vec::new();
    for (i, (before, after)) in a.scrolls.iter().zip(&*b.scrolls).enumerate() {
        if before == after {
            continue;
        }
        let mut geometry = after.clone();
        geometry.scrollbar_interaction = before.scrollbar_interaction;
        geometry.waits = before.waits;
        if &geometry != before {
            return None;
        }
        slots.push((ScrollId(i as u32), before, after));
    }
    if slots.is_empty() {
        return None;
    }
    let items = next.frame.display_list.iter().enumerate();
    let changed = items.filter_map(|(index, item)| {
        let Primitive::Scrollbar { scroll, bar } = &item.primitive else {
            return None;
        };
        let differs = |(id, a, b): &(ScrollId, &ScrollNode, &ScrollNode)| {
            id == scroll
                && (a.bar_offset() != b.bar_offset()
                    || a.scrollbar_interaction[bar.slot()] != b.scrollbar_interaction[bar.slot()])
        };
        slots.iter().any(differs).then_some(index)
    });
    let damage = chrome_damage(&old.frame, &next.frame, next.viewport, changed)?;
    let pixels = |rect| pixel_bounds(rect, next.viewport, false);
    Some(damage.into_iter().filter_map(pixels).collect())
}

/// The pixels that a scroll moves, and all that has to be drawn after that.
/// `None` if little would stay.
fn motion(scroll: &Scrolled, viewport: Viewport) -> Option<(Motion, Vec<PixelRect>)> {
    let port = pixel_bounds(scroll.port, viewport, true)?;
    let motion = Motion::new(port, scroll.by)?;
    let redraw = scroll.redraw.iter();
    let areas = redraw
        .filter_map(|&rect| pixel_bounds(rect, viewport, false))
        .chain(without(port, motion.common));
    let areas = separate(areas.collect());
    let drawn: u64 = areas.iter().copied().map(size).sum();
    let [width, height] = viewport.device.map(u64::from);
    (drawn * 4 <= width * height * 3).then_some((motion, areas))
}

fn same_items(a: &CommittedFrame, b: &CommittedFrame) -> bool {
    Arc::ptr_eq(&a.frame.display_list, &b.frame.display_list)
        || a.frame.display_list == b.frame.display_list
}

pub(super) fn copy(
    encoder: &mut wgpu::CommandEncoder,
    from: &Target,
    source: [u32; 2],
    to: &Target,
    destination: PixelRect,
) {
    let [x, y, width, height] = destination;
    let origin = |[x, y]: [u32; 2]| wgpu::Origin3d { x, y, z: 0 };
    encoder.copy_texture_to_texture(
        wgpu::TexelCopyTextureInfo {
            origin: origin(source),
            ..from.texture.as_image_copy()
        },
        wgpu::TexelCopyTextureInfo {
            origin: origin([x, y]),
            ..to.texture.as_image_copy()
        },
        crate::extent(width, height),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sidebar_and_a_header_stay_apart_from_many_small_areas() {
        let [header, sidebar] = [[0, 0, 1000, 50], [0, 50, 200, 650]];
        let links = (0..60).map(|i| [20, 60 + i * 10, 80, 9]);
        let text = (0..60).map(|i| [10 + i * 16, 10, 15, 20]);
        let small = links.chain(text).flat_map(|area| [area, area]);
        let mut areas = separate([sidebar, header].into_iter().chain(small).collect());
        areas.sort();
        assert_eq!(areas, [header, sidebar]);
    }

    #[test]
    fn changes_far_apart_do_not_draw_what_is_between() {
        let areas = separate(vec![[0, 0, 20, 20], [480, 480, 20, 20], [22, 0, 10, 20]]);
        let drawn: u64 = areas.iter().copied().map(size).sum();
        assert!(areas.len() == 2 && drawn < 1100, "{areas:?}");
    }
}
