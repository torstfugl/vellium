// SPDX-License-Identifier: MIT

use std::sync::Arc;

use vellium_paint::{
    ClipId, ClipShape, CommittedFrame, Damage, EffectId, Matrix, Primitive, ScrollId, ScrollNode,
    TransformId, chrome_damage, drawn_damage, project_bounds, shows_effects, world_transforms,
};
use vellium_types::{
    Rect, Size,
    render::{ResourceSeq, Viewport},
};

use super::targets::{Surface, Target};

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
    Shift {
        source: [u32; 2],
        destination: PixelRect,
    },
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

    fn all(&self) -> Vec<Update> {
        let all = |tile: &Tile| Update::Rasterize(tile.area);
        self.tiles.iter().map(all).collect()
    }

    fn damaged(&self, damage: &[PixelRect]) -> Vec<Update> {
        let update = |tile: &Tile| {
            damage
                .iter()
                .filter_map(|&rect| intersection(tile.area, rect))
                .reduce(union)
                .map_or(Update::Keep, Update::Rasterize)
        };
        self.tiles.iter().map(update).collect()
    }

    /// `changed` is the last resource update that changes frames already drawn.
    pub fn updates(&self, frame: &CommittedFrame, changed: ResourceSeq) -> Vec<Update> {
        let Some(old) = &self.previous else {
            return self.all();
        };
        let a = &old.frame;
        let b = &frame.frame;
        if changed > a.resource_updates {
            return self.all();
        }
        if a.property_trees == b.property_trees && same_items(old, frame) {
            return vec![Update::Keep; self.tiles.len()];
        }
        if let Some(damage) = scrollbar_state_damage(old, frame) {
            return self.damaged(&damage);
        }
        if let Some(motion) = scroll_motion(old, frame) {
            // An effect can show what moved in tiles that the scroller is not
            // in, and a scroll can move its items without its clip.
            if shows_effects(b, frame.viewport) {
                return self.all();
            }
            return self
                .tiles
                .iter()
                .map(|tile| motion.update(tile.area))
                .collect();
        }
        let damage = match &b.damage {
            Damage::Rects { base, .. }
                if *base == old.id && a.property_trees == b.property_trees =>
            {
                b.damage.clone()
            }
            // Something fades or moves, or frames between these two were never
            // drawn.
            _ => drawn_damage(old, frame.viewport, b, changed),
        };
        let Damage::Rects { rects, .. } = damage else {
            return self.all();
        };
        let damage: Vec<_> = rects
            .iter()
            .filter_map(|&rect| pixel_bounds(rect, frame.viewport, false))
            .collect();
        self.damaged(&damage)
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

/// The same pixels in fewer areas, where damage crossed from tile to tile.
pub(super) fn joined(areas: Vec<PixelRect>) -> Vec<PixelRect> {
    let size = |[_, _, width, height]: PixelRect| u64::from(width) * u64::from(height);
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

struct Motion {
    port: PixelRect,
    common: PixelRect,
    delta: [i64; 2],
    chrome: Vec<PixelRect>,
}

impl Motion {
    fn new(port: PixelRect, delta: [i64; 2]) -> Option<Self> {
        let [x, y, w, h] = port.map(i64::from);
        let [dx, dy] = delta;
        if dx <= -w || dx >= w || dy <= -h || dy >= h || delta == [0; 2] {
            return None;
        }
        let common = [
            (x + dx.max(0)) as u32,
            (y + dy.max(0)) as u32,
            (w - dx.abs()) as u32,
            (h - dy.abs()) as u32,
        ];
        Some(Self {
            port,
            common,
            delta,
            chrome: Vec::new(),
        })
    }

    fn update(&self, tile: PixelRect) -> Update {
        let hits_chrome = |area| {
            self.chrome
                .iter()
                .any(|bar| intersection(area, *bar).is_some())
        };
        if hits_chrome(tile) {
            return Update::Rasterize(tile);
        }
        let Some(part) = intersection(tile, self.port) else {
            return Update::Keep;
        };
        if intersection(tile, self.common) != Some(part) {
            return Update::Rasterize(tile);
        }
        let source = [
            (i64::from(part[0]) - self.delta[0]) as u32,
            (i64::from(part[1]) - self.delta[1]) as u32,
        ];
        if hits_chrome([source[0], source[1], part[2], part[3]]) {
            return Update::Rasterize(tile);
        }
        Update::Shift {
            source,
            destination: part,
        }
    }
}

/// A hover or fade changes pixels inside the retained chrome item, including
/// pixels its previous thumb covered.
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
                && a.scrollbar_interaction[bar.slot()] != b.scrollbar_interaction[bar.slot()]
        };
        slots.iter().any(differs).then_some(index)
    });
    let damage = chrome_damage(&old.frame, &next.frame, next.viewport, changed)?;
    let pixels = |rect| pixel_bounds(rect, next.viewport, false);
    Some(damage.into_iter().filter_map(pixels).collect())
}

/// A scrollport can move already-composited pixels when only its content
/// moves, and every stationary item covering it is spatially uniform.
fn scroll_motion(old: &CommittedFrame, next: &CommittedFrame) -> Option<Motion> {
    if !same_items(old, next) {
        return None;
    }
    let a = &old.frame.property_trees;
    let b = &next.frame.property_trees;
    if !a.same_structure(b)
        || a.scrolls.len() != b.scrolls.len()
        || a.transforms.iter().any(|node| node.sticky.is_some())
    {
        return None;
    }
    let mut changed = a
        .scrolls
        .iter()
        .zip(&*b.scrolls)
        .enumerate()
        .filter(|(_, (a, b))| a != b);
    let (index, (previous, scroller)) = changed.next()?;
    if changed.next().is_some() || index == 0 {
        return None;
    }
    let mut geometry = scroller.clone();
    geometry.initial_offset = previous.initial_offset;
    geometry.generation = previous.generation;
    geometry.moved = previous.moved;
    geometry.scrollbar_interaction = previous.scrollbar_interaction;
    if &geometry != previous {
        return None;
    }
    let id = ScrollId(index as u32);
    let world = world_transforms(b);
    let space = world[scroller.space.0 as usize];
    if !translation_only(space) {
        return None;
    }
    let port = project_bounds(scroller.scrollport, space)?;
    let port_pixels = pixel_bounds(port, next.viewport, true)?;
    let viewport_rect = Rect::new(0.0, 0.0, next.viewport.css.width, next.viewport.css.height);
    // Reused source pixels must have been visible in the previous scene.
    if !contains(viewport_rect, port) {
        return None;
    }
    let scale = next.viewport.scale;
    let delta = [
        f64::from(previous.initial_offset.x - scroller.initial_offset.x) * scale,
        f64::from(previous.initial_offset.y - scroller.initial_offset.y) * scale,
    ];
    // Far down a page, an f32 offset can't sit exactly on a device pixel.
    let offsets = [previous.initial_offset, scroller.initial_offset];
    let largest = offsets.map(|at| f64::from(at.x.abs().max(at.y.abs())));
    let slack = (largest[0].max(largest[1]) * scale * f64::from(f32::EPSILON)).max(1e-4);
    if delta
        .iter()
        .any(|n| !n.is_finite() || (n - n.round()).abs() > slack)
    {
        return None;
    }
    let mut motion = Motion::new(port_pixels, delta.map(|n| n.round() as i64))?;

    let moving = |mut transform: TransformId| {
        while transform != TransformId(0) {
            let node = &b.transforms[transform.0 as usize];
            if node.scroll == id {
                return true;
            }
            transform = node.parent;
        }
        false
    };
    let stationary_clip = |mut clip: ClipId| -> Option<bool> {
        let mut clips_to_port = false;
        while clip != ClipId(0) {
            let node = &b.clips[clip.0 as usize];
            if !moving(node.space) {
                let rect = match &node.shape {
                    Some(ClipShape::Rect(rect)) => *rect,
                    Some(ClipShape::RoundedRect(shape)) if shape.radii == [Size::default(); 4] => {
                        shape.rect
                    }
                    _ => return None,
                };
                let transform = world[node.space.0 as usize];
                if !translation_only(transform) {
                    return None;
                }
                let clip_bounds = project_bounds(rect, transform)?;
                if !contains(clip_bounds, port) {
                    return None;
                }
                clips_to_port |= clip_bounds == port;
            }
            clip = node.parent;
        }
        Some(clips_to_port)
    };

    for item in next.frame.display_list.iter() {
        let props = item.properties;
        if moving(props.transform) {
            if !stationary_clip(props.clip)? {
                return None;
            }
        } else {
            let transform = world[props.transform.0 as usize];
            let bounds = project_bounds(item.ink()?, transform)?;
            let fringe = (2.0 / scale) as f32;
            let ink = Rect::new(
                bounds.origin.x - fringe,
                bounds.origin.y - fringe,
                bounds.size.width + 2.0 * fringe,
                bounds.size.height + 2.0 * fringe,
            );
            // The chrome is stationary but its pixels change with the thumb.
            // Neither a source nor a destination containing it can be copied.
            if matches!(&item.primitive, Primitive::Scrollbar { scroll, .. } if *scroll == id) {
                if let Some(area) = pixel_bounds(ink, next.viewport, false) {
                    motion.chrome.push(area);
                }
                continue;
            }
            if let Some(overlap) = ink.intersection(&port)
                && overlap.size.width > 0.0
                && overlap.size.height > 0.0
            {
                let Primitive::RoundedRect { shape, .. } = item.primitive else {
                    return None;
                };
                if shape.radii != [Size::default(); 4]
                    || !translation_only(transform)
                    || !contains(bounds, port)
                {
                    return None;
                }
                stationary_clip(props.clip)?;
            }
        }
    }
    Some(motion)
}

fn same_items(a: &CommittedFrame, b: &CommittedFrame) -> bool {
    Arc::ptr_eq(&a.frame.display_list, &b.frame.display_list)
        || a.frame.display_list == b.frame.display_list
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
