// SPDX-License-Identifier: MIT

use std::{
    collections::{HashMap, HashSet},
    ops::Range,
};

use bytemuck::{Pod, Zeroable};
use vellium_paint::{
    BorderStyle, ClipId, ClipShape, CommittedFrame, DisplayItem, EffectId, Gradient,
    GradientGeometry, ImagePiece, ImageSource, InversePlane, Matrix, Primitive, PropertyRefs,
    PropertyTrees, RoundedRect, SamplingMode, ScrollbarArrow, ScrollbarMark, pixel_aligned,
    project_bounds, resolve_gradient,
};
use vellium_types::{
    Point, Rect, Size,
    fragment::{BackgroundImage, FragmentId},
    render::{GlyphKey, ResourceKey, Viewport},
};

use super::{
    background::{Tile, tile},
    color::{RAMP_WIDTH, bevel, gradient_ramp, srgb},
    counts::DrawCounts,
    depth,
    paths::Paths,
    resources::{Resources, texture},
    tiles::{PixelRect, intersection, size, union},
};
use crate::{Error, SCENE_FORMAT, extent};

/// Reads the first gradient ramp texel at or past a pixel instead of blending
/// two. A CSS gradient's ramp samples the gradient per texel, so this matches
/// Chromium's per-pixel evaluation at hard stops; a ramp resource with a few
/// texels to interpolate keeps the linear blend.
const UNBLENDED_RAMP: u32 = 8;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(super) struct Instance {
    bounds: [f32; 4],
    shape: [f32; 4],
    radii: [[f32; 4]; 2],
    inner: [f32; 4],
    inner_radii: [[f32; 4]; 2],
    colors: [[f32; 4]; 4],
    params: [f32; 4],
    extra: [f32; 4],
    texels: [f32; 4],
    sample_rect: [f32; 4],
    tile: [f32; 4],
    period: [f32; 4],
    flags: [u32; 4],
    clip_stop: [u32; 4],
}

/// Whether an `f32` can tell quarter device pixels apart at a position, as
/// [`GlyphKey::at_unsnapped`] needs.
fn tells_quarters(position: Point, scale: f32) -> bool {
    const LIMIT: f32 = (1 << 21) as f32;
    [position.x, position.y]
        .iter()
        .all(|at| (at * scale).abs() < LIMIT)
}

/// The number of glyphs in a run from which on each is looked at.
const LONG_RUN: usize = 256;

impl Instance {
    fn new(bounds: Rect, props: PropertyRefs, kind: u32) -> Self {
        Self {
            bounds: rect(bounds),
            flags: [props.transform.0, props.clip.0, kind, 0],
            ..Self::zeroed()
        }
    }

    fn shape(&mut self, shape: RoundedRect) {
        self.shape = rect(shape.rect);
        self.radii = radii(shape);
    }

    fn tile(&mut self, tile: Tile) {
        self.tile = rect(tile.rect);
        self.period[..2].copy_from_slice(&tile.period);
        self.period[2] = 1.0;
    }

    /// `flags.w`: geometry kind in bits 0-1, repeating in bit 2, and
    /// [`UNBLENDED_RAMP`] in bit 3.
    fn gradient(
        &mut self,
        shape: RoundedRect,
        geometry: GradientGeometry,
        range: [f32; 2],
        repeating: bool,
    ) {
        self.flags[2] = 3;
        self.shape(shape);
        let (kind, params) = gradient_geometry(geometry);
        self.flags[3] = kind | ((repeating as u32) << 2);
        self.params = params;
        self.extra[..2].copy_from_slice(&range);
    }

    /// A scrollbar arrow: `params` holds two corners of its triangle, and
    /// `extra` the third and the corner radius.
    fn arrow(&mut self, button: Rect, arrow: ScrollbarArrow, color: [f32; 4]) {
        self.flags[2] = 7;
        self.shape(RoundedRect::new(button, Default::default()));
        let [a, b, c] = arrow.corners;
        self.params = [a.x, a.y, b.x, b.y];
        self.extra = [c.x, c.y, arrow.radius, 0.0];
        self.colors[0] = color;
    }

    /// The colours of the inner halves of groove and ridge sides. Borders
    /// sample no image, so they use the sampling fields.
    fn inner_half_colors(&mut self, [top, right, bottom, left]: [[f32; 4]; 4]) {
        self.texels = top;
        self.sample_rect = right;
        self.tile = bottom;
        self.period = left;
    }

    /// The edges of a large part of the inner box that its corners leave alone,
    /// on whole device pixels, in the space of the item.
    fn hole(&self, world: Matrix, scale: f32) -> Option<[f32; 4]> {
        // Smaller ones cost less to draw than to leave out.
        const LEAST: f32 = 4096.0;
        if !only_moved(world) {
            return None;
        }
        let [x, y, width, height] = self.inner;
        let [[tl, _, tr, _], [br, _, bl, _]] = self.inner_radii;
        let [[_, tl_y, _, tr_y], [_, br_y, _, bl_y]] = self.inner_radii;
        let edge = |at: f32, moved: f32| (at + moved) * scale;
        let [dx, dy] = [world[3][0], world[3][1]];
        // A pixel of room for the soft edge.
        let left = edge(x + tl.max(bl), dx).ceil() + 1.0;
        let right = edge(x + width - tr.max(br), dx).floor() - 1.0;
        let top = edge(y + tl_y.max(tr_y), dy).ceil() + 1.0;
        let bottom = edge(y + height - bl_y.max(br_y), dy).floor() - 1.0;
        let large = right > left && bottom > top && (right - left) * (bottom - top) >= LEAST;
        large.then(|| {
            [
                left / scale - dx,
                top / scale - dy,
                right / scale - dx,
                bottom / scale - dy,
            ]
        })
    }

    fn inner(&mut self, shape: RoundedRect) {
        self.inner = rect(shape.rect);
        self.inner_radii = radii(shape);
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(super) struct RasterTransform {
    forward: Matrix,
    inverse: [[f32; 4]; 3],
}

impl RasterTransform {
    pub fn new(forward: Matrix) -> Self {
        Self {
            forward,
            inverse: inverse_plane(forward).unwrap_or_default(),
        }
    }
}

fn inverse_plane(world: Matrix) -> Option<[[f32; 4]; 3]> {
    let InversePlane(inverse) = InversePlane::new(world)?;
    Some(inverse.map(|[a, b, c]| [a as f32, b as f32, c as f32, 0.0]))
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub(super) struct Clip {
    inverse: [[f32; 4]; 3],
    shape: [f32; 4],
    radii: [[f32; 4]; 2],
    texels: [f32; 4],
    flags: [u32; 4],
}

impl Clip {
    /// The device pixels that can show through, or `None` if there are none.
    fn reach(
        &self,
        node: &vellium_paint::ClipNode,
        viewport: Viewport,
        world: Matrix,
    ) -> Option<PixelRect> {
        let window = [0, 0, viewport.device[0], viewport.device[1]];
        // The soft edge of a stretched clip can be wider than a pixel.
        if self.flags[1] != 0 || !only_moved(world) {
            return Some(window);
        }
        clip_box(window, node, world, viewport.scale as f32)
    }

    /// Whether every pixel of an area is wholly inside.
    fn holds(&self, area: PixelRect, world: Matrix, scale: f32) -> bool {
        if !only_moved(world) || self.flags[1] != 0 {
            return false;
        }
        // What an edge on a device pixel can be off by.
        const SLACK: f32 = 1e-3;
        let [x, y, width, height] = self.shape;
        let [left, right] = [x, x + width].map(|x| (x + world[3][0]) * scale);
        let [top, bottom] = [y, y + height].map(|y| (y + world[3][1]) * scale);
        let from = [area[0], area[1]].map(|edge| edge as f32 + SLACK);
        let to = [area[0] + area[2], area[1] + area[3]].map(|edge| edge as f32 - SLACK);
        if from[0] < left || from[1] < top || to[0] > right || to[1] > bottom {
            return false;
        }
        let [[a, b, c, d], [e, f, g, h]] = self.radii.map(|radii| radii.map(|r| r * scale));
        let clear = |[width, height]: [f32; 2], at_right: bool, at_bottom: bool| {
            let past_x = if at_right {
                to[0] <= right - width
            } else {
                from[0] >= left + width
            };
            let past_y = if at_bottom {
                to[1] <= bottom - height
            } else {
                from[1] >= top + height
            };
            width == 0.0 || height == 0.0 || past_x || past_y
        };
        clear([a, b], false, false)
            && clear([c, d], true, false)
            && clear([e, f], true, true)
            && clear([g, h], false, true)
    }
}

#[derive(Debug)]
pub(super) struct Batch {
    pub indices: Range<u32>,
    pub effect: EffectId,
    pub texture: usize,
    pub scissor: [u32; 4],
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Masks {
    pub composite: Option<u32>,
    pub backdrop: Option<u32>,
}

#[derive(Debug)]
pub(super) struct Prepared {
    pub instances: Vec<Instance>,
    pub batches: Vec<Batch>,
    pub textures: Vec<wgpu::TextureView>,
    pub matrices: Vec<Matrix>,
    pub clips: Vec<Clip>,
    pub masks: Vec<Masks>,
    /// How many instances a draw can have besides those of the masks. A page
    /// with more loses the uppermost of them.
    most: usize,
}

fn border_instance(
    mut draw: Instance,
    shape: RoundedRect,
    sides: [vellium_paint::BorderSide; 4],
    world: Matrix,
    scale: f32,
) -> Option<Instance> {
    draw.flags[2] = 1;
    let mut outer = shape;
    draw.params = sides.map(|side| side.width.max(0.0));
    let mut inner = shape.inset(draw.params);
    if pixel_aligned(world, scale) {
        let snapped = snap_rect(outer.rect, scale);
        if snapped.size.width <= 0.0 || snapped.size.height <= 0.0 {
            return None;
        }
        // The curved corners keep analytic coverage. Snap the
        // straight outer and inner edges in the same paint space.
        outer = RoundedRect::new(snapped, outer.radii);
        inner = RoundedRect::new(snap_rect(inner.rect, scale), inner.radii);
        draw.params = [
            inner.rect.origin.y - outer.rect.origin.y,
            outer.rect.max_x() - inner.rect.max_x(),
            outer.rect.max_y() - inner.rect.max_y(),
            inner.rect.origin.x - outer.rect.origin.x,
        ];
        draw.bounds = rect(inflate(outer.rect, 1.0 / scale));
    }
    draw.shape(outer);
    draw.inner(inner);
    draw.extra = sides.map(|side| border_style(side.style) as f32);
    let colors: [_; 4] = std::array::from_fn(|index| side_colors(sides[index], index));
    draw.colors = colors.map(|[outer, _]| outer);
    draw.inner_half_colors(colors.map(|[_, inner]| inner));
    Some(draw)
}

/// How many instances the shaders can read in one draw.
fn most_instances(device: &wgpu::Device) -> usize {
    let bytes = device.limits().max_storage_buffer_binding_size;
    usize::try_from(bytes).unwrap_or(usize::MAX) / size_of::<Instance>()
}

impl Prepared {
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        resources: &Resources,
        (frame, visible, drawn): (&CommittedFrame, &[bool], PixelRect),
        (paths, matrices, effect_areas): (&Paths, Vec<Matrix>, &[Option<PixelRect>]),
        placeholder: &wgpu::TextureView,
        warned_3d: &mut HashSet<FragmentId>,
    ) -> Result<Self, Error> {
        let viewport = frame.viewport;
        let scale = viewport.scale as f32;
        let list = &frame.frame.display_list;
        let props = &frame.frame.property_trees;
        let mut scissor = Vec::with_capacity(props.clips.len());
        let mut clips: Vec<Clip> = Vec::with_capacity(props.clips.len());
        let mut stops = vec![false; props.clips.len()];
        for effect in props.effects.iter() {
            stops[effect.clip.0 as usize] = true;
        }
        for (index, node) in props.clips.iter().enumerate() {
            let mut clip = Clip::zeroed();
            let mut bounds = scissor.get(node.parent.0 as usize).copied().unwrap_or([
                0,
                0,
                viewport.device[0],
                viewport.device[1],
            ]);
            let world = matrices[node.space.0 as usize];
            if let Some(inverse) = inverse_plane(world) {
                clip.inverse = inverse;
                match &node.shape {
                    Some(ClipShape::RoundedRect(shape)) => {
                        let shape = snap_shape(*shape, world, scale);
                        clip.shape = rect(shape.rect);
                        clip.radii = radii(shape);
                        // Square overflow takes the same scissor fast path as a rect.
                        if clip.radii == [[0.0; 4]; 2] {
                            bounds = scissor_rect(bounds, shape.rect, world, scale);
                        }
                    }
                    Some(ClipShape::Rect(shape)) => {
                        let shape = snap_box(*shape, world, scale);
                        clip.shape = rect(shape);
                        bounds = scissor_rect(bounds, shape, world, scale);
                    }
                    Some(ClipShape::AxisAligned { rect: shape, axes }) => {
                        clip.shape = rect(snap_box(*shape, world, scale));
                        clip.flags[1..].copy_from_slice(&[1, axes[0] as u32, axes[1] as u32]);
                    }
                    Some(ClipShape::Path(..)) => {
                        if let Some(sprite) = paths.clips[index] {
                            clip.shape = rect(sprite.bounds);
                            clip.texels = sprite.texels.map(|p| p as f32);
                            clip.flags[1] = 2;
                            clip.flags[2] = sprite.aligned as u32;
                        } else {
                            clip.flags[1] = 3;
                        }
                    }
                    None => {}
                }
            } else {
                clip.flags[1] = 3;
            }
            scissor.push(bounds);
            clip.flags[0] = match (index, clip.reach(node, viewport, world)) {
                (1.., Some(area)) => {
                    let holds = |id: ClipId| {
                        let space = props.clips[id.0 as usize].space;
                        !stops[id.0 as usize]
                            && clips[id.0 as usize].holds(area, matrices[space.0 as usize], scale)
                    };
                    next_cut(&clips, node.parent, holds).0
                }
                _ => node.parent.0,
            };
            clips.push(clip);
        }
        let ramps = Ramps::new(
            device,
            queue,
            (list, visible),
            (&matrices, scale),
            placeholder,
        )?;
        let mut scene = Self {
            instances: Vec::new(),
            batches: Vec::new(),
            textures: vec![placeholder.clone(), paths.view.clone(), ramps.view],
            matrices,
            clips,
            masks: Vec::new(),
            most: most_instances(device).saturating_sub(2 * props.effects.len()),
        };
        let prefix = frame.frame.resource_updates;
        let full = [0, 0, viewport.device[0], viewport.device[1]];
        let order = depth::paint_order(list, props, &scene.matrices, warned_3d);
        let scrolls = &props.scrolls;
        let covered = order
            .iter()
            .rposition(|&index| visible[index] && scene.covers(&list[index], drawn, props, scale))
            .unwrap_or(0);
        for index in order.into_iter().skip(covered) {
            if !visible[index] {
                continue;
            }
            let item = &list[index];
            let props_ref = item.properties;
            let stop = clip_stop(
                &props.clips,
                props_ref.clip,
                props.effects[props_ref.effect.0 as usize].clip,
            );
            let scissor = if stop == ClipId(0) {
                scissor[props_ref.clip.0 as usize]
            } else {
                full
            };
            if scissor[2] == 0 || scissor[3] == 0 {
                continue;
            }
            let mut draw = Instance::new(inflate(item.bounds, 1.0 / scale), props_ref, 0);
            draw.clip_stop[0] = stop.0;
            if let Some(drawn) = item.ink().and_then(|ink| {
                let world = scene.matrices[props_ref.transform.0 as usize];
                device_bounds(ink, world, scale, scissor)
            }) {
                draw.flags[1] = scene.first_cut(props_ref.clip, stop, drawn, props, scale).0;
            }
            let props = props_ref;
            match &item.primitive {
                Primitive::RoundedRect { shape, color } => {
                    let mut shape = *shape;
                    // Snap box edges in device-aligned paint spaces. Transforms
                    // that move the box off the device grid retain their geometry.
                    if pixel_aligned(scene.matrices[props.transform.0 as usize], scale) {
                        let snapped = snap_rect(shape.rect, scale);
                        if snapped.size.width <= 0.0 || snapped.size.height <= 0.0 {
                            continue;
                        }
                        shape = RoundedRect::new(snapped, shape.radii);
                        draw.bounds = rect(inflate(snapped, 1.0 / scale));
                    }
                    draw.shape(shape);
                    draw.colors[0] = srgb(*color);
                    scene.push(draw, props.effect, 0, scissor);
                }
                Primitive::Scrollbar { scroll, bar } => {
                    let world = scene.matrices[props.transform.0 as usize];
                    bar.paint(
                        item.bounds,
                        &scrolls[scroll.0 as usize],
                        scrolls[scroll.0 as usize].scrollbar_interaction[bar.slot()],
                        scale,
                        |mark| {
                            let (shape, color, sides) = match mark {
                                ScrollbarMark::Box {
                                    shape,
                                    color,
                                    border,
                                } => (shape, color, border),
                                ScrollbarMark::Arrow { arrow, color } => {
                                    let button = snap_box(arrow.button, world, scale);
                                    let mut part = draw;
                                    part.bounds = rect(inflate(button, 1.0 / scale));
                                    part.arrow(button, arrow, srgb(color));
                                    scene.push(part, props.effect, 0, scissor);
                                    return;
                                }
                            };
                            if shape.rect.size.width <= 0.0 || shape.rect.size.height <= 0.0 {
                                return;
                            }
                            let shape = snap_shape(shape, world, scale);
                            let mut part = draw;
                            part.bounds = rect(inflate(shape.rect, 1.0 / scale));
                            if color.rgba[3] > 0.0 {
                                part.shape(shape);
                                part.colors[0] = srgb(color);
                                scene.push(part, props.effect, 0, scissor);
                            }
                            if sides.iter().any(|side| side.width > 0.0)
                                && let Some(border) =
                                    border_instance(part, shape, sides, world, scale)
                            {
                                scene.push(border, props.effect, 0, scissor);
                            }
                        },
                    );
                }
                Primitive::Border { shape, sides } => {
                    let world = scene.matrices[props.transform.0 as usize];
                    if let Some(border) = border_instance(draw, *shape, *sides, world, scale) {
                        scene.push_around(border, world, scale, props.effect, scissor);
                    }
                }
                Primitive::Shadow { shape, shadow } => {
                    let world = scene.matrices[props.transform.0 as usize];
                    draw.flags[2] = 2;
                    draw.flags[3] = shadow.inset as u32;
                    let shape = snap_shape(*shape, world, scale);
                    draw.inner(shape);
                    let mut shifted = shape.spread(if shadow.inset {
                        -shadow.spread
                    } else {
                        shadow.spread
                    });
                    shifted.rect.origin.x += shadow.offset.x;
                    shifted.rect.origin.y += shadow.offset.y;
                    draw.shape(shifted);
                    draw.colors[0] = srgb(shadow.color);
                    draw.params[0] = shadow.blur * 0.5;
                    if shadow.inset {
                        scene.push(draw, props.effect, 0, scissor);
                    } else {
                        scene.push_around(draw, world, scale, props.effect, scissor);
                    }
                }
                Primitive::GradientRamp {
                    shape,
                    key,
                    geometry,
                    stop_range,
                    repeating,
                } => {
                    let resource =
                        resources.get(item.document, ResourceKey::Gradient(*key), prefix)?;
                    let Some(place) = resource.levels.first() else {
                        continue;
                    };
                    let shape =
                        snap_shape(*shape, scene.matrices[props.transform.0 as usize], scale);
                    draw.gradient(shape, *geometry, *stop_range, *repeating);
                    draw.texels = place.rect.map(|p| p as f32);
                    let texture = scene.bind_texture(&place.view);
                    scene.push(draw, props.effect, texture, scissor);
                }
                Primitive::BackgroundImage {
                    shape,
                    origin,
                    layer,
                } => match layer.image {
                    BackgroundImage::Gradient(_) => {
                        if let Some(ramp) = ramps.rows.get(&index) {
                            let shape = snap_shape(
                                *shape,
                                scene.matrices[props.transform.0 as usize],
                                scale,
                            );
                            draw.gradient(shape, ramp.geometry, ramp.range, ramp.repeating);
                            draw.flags[3] |= UNBLENDED_RAMP;
                            draw.tile(ramp.tile.around(shape.rect));
                            draw.texels = ramp.texels();
                            scene.push(draw, props.effect, 2, scissor);
                        }
                    }
                    BackgroundImage::Image(key) => {
                        let Some(resource) =
                            resources.get_kept(item.document, ResourceKey::Image(key), prefix)?
                        else {
                            continue;
                        };
                        let [w, h] = resource.sent;
                        let intrinsic = Size {
                            width: w as f32,
                            height: h as f32,
                        };
                        if let Some(tile) = tile(layer, *origin, Some(intrinsic)) {
                            let levels = resources.image_levels(item.document, resource, prefix);
                            let Some(largest) = levels.first() else {
                                continue;
                            };
                            let [_, _, w, h] = largest.rect.map(|side| side as f32);
                            let src = Rect::new(0.0, 0.0, w, h);
                            let world = scene.matrices[props.transform.0 as usize];
                            let tile = tile.snapped(*origin, snap_box(*origin, world, scale));
                            let level =
                                mip_level(src, tile.rect, world, scale, SamplingMode::Linear);
                            let placed = &levels[level.min(levels.len() - 1)];
                            draw.flags[2] = 4;
                            draw.flags[3] = 1;
                            draw.shape(snap_shape(*shape, world, scale));
                            draw.tile(tile);
                            draw.texels = placed.rect.map(|p| p as f32);
                            draw.sample_rect = draw.texels;
                            let texture = scene.bind_texture(&placed.view);
                            scene.push(draw, props.effect, texture, scissor);
                        }
                    }
                },
                Primitive::ImagePiece(piece) => {
                    let world = scene.matrices[props.transform.0 as usize];
                    let Some(place) = PiecePlace::new(piece, world, scale) else {
                        continue;
                    };
                    match piece.image {
                        BackgroundImage::Gradient(_) => {
                            let Some(ramp) = ramps.rows.get(&index) else {
                                continue;
                            };
                            let (shape, tile, geometry) = place.gradient(piece, ramp.geometry);
                            if matches!(geometry, GradientGeometry::Conic { .. }) {
                                // An angle has no other shape, so the space is
                                // stretched in place of the gradient.
                                draw.flags[0] = scene.matrices.len() as u32;
                                scene.matrices.push(multiply(world, place.stretch(piece)));
                            }
                            draw.bounds = rect(shape);
                            // Whole pixels leave no edge to soften.
                            let edge = RoundedRect::new(place.around(shape), Default::default());
                            draw.gradient(edge, geometry, ramp.range, ramp.repeating);
                            draw.flags[3] |= UNBLENDED_RAMP;
                            draw.tile(tile);
                            draw.texels = ramp.texels();
                            scene.push(draw, props.effect, 2, scissor);
                        }
                        BackgroundImage::Image(key) => {
                            let Some(resource) = resources.get_kept(
                                item.document,
                                ResourceKey::Image(key),
                                prefix,
                            )?
                            else {
                                continue;
                            };
                            let levels = resources.image_levels(item.document, resource, prefix);
                            let sides = |rect: [u32; 4]| {
                                [
                                    rect[2] as f32 / piece.size.width,
                                    rect[3] as f32 / piece.size.height,
                                ]
                            };
                            let Some(largest) = levels.first() else {
                                continue;
                            };
                            let [x, y] = sides(largest.rect);
                            let src = Rect::new(
                                0.0,
                                0.0,
                                piece.from.size.width * x,
                                piece.from.size.height * y,
                            );
                            let level = piece_level(src.size, place.tile.rect, world, scale);
                            let placed = &levels[level.min(levels.len() - 1)];
                            let [x, y] = sides(placed.rect);
                            draw.flags[2] = 4;
                            draw.flags[3] = 1;
                            draw.bounds = rect(place.to);
                            draw.shape = rect(place.around(place.to));
                            draw.tile(place.tile);
                            // Nothing of the parts next to it shows at its edges.
                            let [left, top, width, height] = placed.rect.map(|side| side as f32);
                            let [from_x, from_width] =
                                texels(piece.from.origin.x * x, piece.from.size.width * x, width);
                            let [from_y, from_height] =
                                texels(piece.from.origin.y * y, piece.from.size.height * y, height);
                            draw.texels = [left + from_x, top + from_y, from_width, from_height];
                            draw.sample_rect = draw.texels;
                            let texture = scene.bind_texture(&placed.view);
                            scene.push(draw, props.effect, texture, scissor);
                        }
                    }
                }
                Primitive::Backdrop => {
                    draw.shape(RoundedRect::new(item.bounds, Default::default()));
                    scene.push(draw, props.effect, 0, scissor);
                }
                Primitive::Image(image) => {
                    let canvas;
                    let mut original = None;
                    let levels = match image.source {
                        ImageSource::Decoded(key) => {
                            let Some(resource) = resources.get_kept(
                                item.document,
                                ResourceKey::Image(key),
                                prefix,
                            )?
                            else {
                                continue;
                            };
                            original = Some(resource.sent);
                            resources.image_levels(item.document, resource, prefix)
                        }
                        ImageSource::Canvas { id, .. } => {
                            canvas = resources.canvas_placement(
                                device,
                                queue,
                                item.document,
                                id,
                                prefix,
                            );
                            canvas.as_slice()
                        }
                    };
                    let Some(largest) = levels.first() else {
                        continue;
                    };
                    let original = original.unwrap_or([largest.rect[2], largest.rect[3]]);
                    let world = scene.matrices[props.transform.0 as usize];
                    let mut src = image.src;
                    src.size.width *= largest.rect[2] as f32 / original[0] as f32;
                    src.size.height *= largest.rect[3] as f32 / original[1] as f32;
                    let level = mip_level(src, image.dst, world, scale, image.sampling);
                    let placed = &levels[level.min(levels.len() - 1)];
                    draw.flags[2] = 4;
                    draw.flags[3] = (image.sampling == SamplingMode::Linear) as u32;
                    if matches!(image.source, ImageSource::Canvas { .. }) {
                        draw.flags[3] |= 2;
                    }
                    draw.bounds = rect(item.bounds);
                    draw.shape = rect(image.dst);
                    draw.texels = placed.rect.map(|p| p as f32);
                    let sx = placed.rect[2] as f32 / original[0] as f32;
                    let sy = placed.rect[3] as f32 / original[1] as f32;
                    draw.sample_rect = [
                        draw.texels[0] + image.src.origin.x * sx,
                        draw.texels[1] + image.src.origin.y * sy,
                        image.src.size.width * sx,
                        image.src.size.height * sy,
                    ];
                    let texture = scene.bind_texture(&placed.view);
                    scene.push(draw, props.effect, texture, scissor);
                }
                Primitive::GlyphRun(run) => {
                    let world = scene.matrices[props.transform.0 as usize];
                    let [nudge_x, nudge_y] = pixel_nudge(world, scale);
                    let unscaled = GlyphKey::units(viewport.scale);
                    let grid = run
                        .glyphs
                        .first()
                        .filter(|(key, _)| key.scale != unscaled)
                        .and_then(|&(key, first)| {
                            PixelGrid::new(world, scale, key.raster_scale(), first)
                        });
                    // Only what shows of a long line may take an instance.
                    let long = run.glyphs.len() > LONG_RUN;
                    let around = 16.0 * run.ink.size.height;
                    for &(key, position) in run.glyphs.iter() {
                        if long {
                            let near = Rect::new(
                                position.x - around,
                                position.y - around,
                                2.0 * around,
                                2.0 * around,
                            );
                            if !vellium_paint::reaches(near, world, viewport, scissor) {
                                continue;
                            }
                        }
                        let known = ResourceKey::Glyph(key);
                        let resource = match resources.get_kept(item.document, known, prefix) {
                            Ok(Some(resource)) => resource,
                            Ok(None) => continue,
                            // The bitmap can be for another part of a pixel.
                            Err(_) if !tells_quarters(position, scale) => continue,
                            Err(error) => return Err(error),
                        };
                        let Some(placed) = resource.levels.first() else {
                            continue;
                        };
                        let [bx, by] = resource.bearing.map(|v| v as f32 * resource.enlarged);
                        let [x, y, w, h] = placed.rect.map(|p| p as f32);
                        let [wide, high] = [w, h].map(|side| side * resource.enlarged);
                        let [anchor_x, anchor_y] = key.device_origin(position);
                        draw.flags[3] = 1;
                        let mut turned = None;
                        let dst = if key.scale == unscaled {
                            Rect::new(
                                (anchor_x + bx + nudge_x) / scale,
                                (anchor_y - by + nudge_y) / scale,
                                wide / scale,
                                high / scale,
                            )
                        } else {
                            let raster = key.raster_scale();
                            let snapped = GlyphKey::snap(position, f64::from(raster));
                            let [x, y] = key.device_origin(snapped);
                            let [x, y] = [x + bx, y - by];
                            if let Some(grid) = &grid {
                                draw.flags[3] = 0;
                                grid.rect(x, y, wide, high)
                            } else {
                                // Fade the border out over a texel more, which
                                // the sampler fills with the outermost ones.
                                let rim = Rect::new(
                                    x - resource.enlarged,
                                    y - resource.enlarged,
                                    wide + 2.0 * resource.enlarged,
                                    high + 2.0 * resource.enlarged,
                                );
                                let to_space = |r: Rect| {
                                    Rect::new(
                                        r.origin.x / raster,
                                        r.origin.y / raster,
                                        r.size.width / raster,
                                        r.size.height / raster,
                                    )
                                };
                                turned = Some(to_space(rim));
                                to_space(Rect::new(x, y, wide, high))
                            }
                        };
                        if long && !vellium_paint::reaches(dst, world, viewport, scissor) {
                            continue;
                        }
                        draw.flags[2] = if resource.coverage { 5 } else { 4 };
                        draw.bounds = rect(dst);
                        draw.shape = draw.bounds;
                        draw.texels = [x, y, w, h];
                        draw.sample_rect = draw.texels;
                        if let Some(rim) = turned {
                            let [x, y, w, h] = draw.texels;
                            draw.bounds = rect(rim);
                            draw.tile = draw.bounds;
                            draw.period = [0.0, 0.0, 1.0, 0.0];
                            draw.sample_rect = [x - 1.0, y - 1.0, w + 2.0, h + 2.0];
                        }
                        draw.colors[0] = srgb(run.color);
                        let texture = scene.bind_texture(&placed.view);
                        scene.push(draw, props.effect, texture, scissor);
                    }
                }
                Primitive::Path(_) => {
                    if let Some(sprite) = paths.items[index] {
                        draw.flags[2] = 6;
                        draw.flags[3] = sprite.aligned as u32;
                        draw.bounds = rect(sprite.bounds);
                        draw.shape = draw.bounds;
                        draw.texels = sprite.texels.map(|p| p as f32);
                        scene.push(draw, props.effect, 1, scissor);
                    }
                }
            }
        }
        let viewport_rect = Rect::new(0.0, 0.0, full[2] as f32 / scale, full[3] as f32 / scale);
        for (index, effect) in props.effects.iter().enumerate() {
            let ancestor = props.effects[effect.parent.0 as usize].clip;
            let stop = clip_stop(&props.clips, effect.clip, ancestor);
            let basic = PropertyRefs {
                clip: effect.clip,
                ..Default::default()
            };
            // Most clips end on whole pixels, and only what is inside of them is
            // brought into the group around this one.
            let cut = effect_areas[index].map_or(stop, |area| {
                scene.first_cut(effect.clip, stop, area, props, scale)
            });
            let composite = (index != 0 && cut != stop).then(|| {
                scene.push_mask(
                    RoundedRect::new(viewport_rect, Default::default()),
                    PropertyRefs { clip: cut, ..basic },
                    stop,
                    scale,
                )
            });
            let backdrop = (index != 0 && !effect.backdrop.is_empty()).then(|| {
                let refs = PropertyRefs {
                    transform: effect.space,
                    ..basic
                };
                scene.push_mask(effect.bounds, refs, stop, scale)
            });
            scene.masks.push(Masks {
                composite,
                backdrop,
            });
        }
        Ok(scene)
    }

    /// Whether an item leaves nothing to see of what is under it in an area.
    fn covers(
        &self,
        item: &DisplayItem,
        area: PixelRect,
        props: &PropertyTrees,
        scale: f32,
    ) -> bool {
        let refs = item.properties;
        let Primitive::RoundedRect { shape, color } = item.primitive else {
            return false;
        };
        let world = self.matrices[refs.transform.0 as usize];
        if refs.effect != EffectId(0) || color.rgba[3] < 1.0 {
            return false;
        }
        let mut solid = Clip::zeroed();
        let shape = snap_shape(shape, world, scale);
        solid.shape = rect(shape.rect);
        solid.radii = radii(shape);
        solid.holds(area, world, scale)
            && self.first_cut(refs.clip, ClipId(0), area, props, scale) == ClipId(0)
    }

    /// The first of the clips from `clip` up to `stop` that can cut off some of
    /// an area. The shader walks through each clip for every pixel, and most
    /// boxes are well inside of all of theirs.
    fn first_cut(
        &self,
        mut clip: ClipId,
        stop: ClipId,
        area: PixelRect,
        props: &PropertyTrees,
        scale: f32,
    ) -> ClipId {
        while clip != stop {
            let node = &props.clips[clip.0 as usize];
            let world = self.matrices[node.space.0 as usize];
            let shape = &self.clips[clip.0 as usize];
            if !shape.holds(area, world, scale) {
                break;
            }
            clip = ClipId(shape.flags[0]);
        }
        clip
    }

    /// Has every draw start from the white that a cleared scene has.
    pub fn start_white(&mut self, viewport: Viewport) {
        let [width, height] = viewport.device;
        let scale = viewport.scale as f32;
        // Past the window, so that the soft edge stays outside it.
        let window = Rect::new(0.0, 0.0, width as f32 / scale, height as f32 / scale);
        let white = self.push_mask(
            RoundedRect::new(inflate(window, 4.0 / scale), Default::default()),
            PropertyRefs::default(),
            ClipId(0),
            scale,
        );
        self.batches.insert(
            0,
            Batch {
                indices: white..white + 1,
                effect: EffectId(0),
                texture: 0,
                scissor: [0, 0, width, height],
            },
        );
    }

    /// The device pixels a batch can change, or `None` if there are none.
    pub fn ink(&self, batch: &Batch, size: [u32; 2], scale: f32) -> Option<PixelRect> {
        self.quads(batch, size, scale)
            .map(|(_, ink)| ink)
            .reduce(union)
    }

    /// The draws of a batch in some area, for the counts of a frame.
    pub fn count(
        &self,
        batch: &Batch,
        area: PixelRect,
        window: [u32; 2],
        scale: f32,
    ) -> DrawCounts {
        let mut counts = DrawCounts::default();
        for (instance, ink) in self.quads(batch, window, scale) {
            let Some(shown) = intersection(ink, area) else {
                continue;
            };
            counts.quads += 1;
            counts.filled += size(shown);
            if instance.flags[1] != instance.clip_stop[0] {
                counts.clipped += size(shown);
            }
        }
        counts
    }

    /// The draws of a batch that show, with the device pixels they can change.
    fn quads(
        &self,
        batch: &Batch,
        size: [u32; 2],
        scale: f32,
    ) -> impl Iterator<Item = (&Instance, PixelRect)> {
        // The rasterizer draws the pixels whose centers a quad covers, give or
        // take the 1/256 pixel it rounds corners to.
        const SLACK: f32 = 0.5 + 1.0 / 128.0;
        let scissor = batch.scissor;
        let span = move |start: f32, end: f32, limit: u32| {
            let clamp = |edge: f32| edge.clamp(0.0, limit as f32) as u32;
            let start = clamp((start * scale - SLACK).ceil());
            (
                start,
                clamp((end * scale + SLACK).floor()).saturating_sub(start),
            )
        };
        self.instances[batch.indices.start as usize..batch.indices.end as usize]
            .iter()
            // The item of a backdrop filter only marks its place.
            .filter(|instance| instance.flags[2] != 0 || instance.colors[0] != [0.0; 4])
            .filter_map(move |instance| {
                let [x, y, w, h] = instance.bounds;
                let world = self.matrices[instance.flags[0] as usize];
                let Some(quad) = project_bounds(Rect::new(x, y, w, h), world) else {
                    return Some((instance, scissor));
                };
                let (x, w) = span(quad.origin.x, quad.max_x(), size[0]);
                let (y, h) = span(quad.origin.y, quad.max_y(), size[1]);
                Some((instance, intersection([x, y, w, h], scissor)?))
            })
    }

    fn push_mask(
        &mut self,
        shape: RoundedRect,
        refs: PropertyRefs,
        stop: ClipId,
        scale: f32,
    ) -> u32 {
        let mut draw = Instance::new(inflate(shape.rect, 1.0 / scale), refs, 0);
        draw.colors[0] = [1.0; 4];
        draw.clip_stop[0] = stop.0;
        draw.shape(shape);
        let index = self.instances.len() as u32;
        self.instances.push(draw);
        index
    }

    fn bind_texture(&mut self, view: &wgpu::TextureView) -> usize {
        self.textures
            .iter()
            .position(|known| known == view)
            .unwrap_or_else(|| {
                self.textures.push(view.clone());
                self.textures.len() - 1
            })
    }

    /// Adds something that draws nothing in its inner box, in pieces around
    /// that where it is large.
    fn push_around(
        &mut self,
        instance: Instance,
        world: Matrix,
        scale: f32,
        effect: EffectId,
        scissor: [u32; 4],
    ) {
        let Some(hole) = instance.hole(world, scale) else {
            return self.push(instance, effect, 0, scissor);
        };
        let [x, y, width, height] = instance.bounds;
        // Unlike `clamp`, this takes a box that ends nowhere.
        let within = |edge: f32, from: f32, side: f32| edge.max(from).min(from + side);
        let left = within(hole[0], x, width);
        let right = within(hole[2], x, width);
        let top = within(hole[1], y, height);
        let bottom = within(hole[3], y, height);
        for bounds in [
            [x, y, width, top - y],
            [x, top, left - x, bottom - top],
            [right, top, x + width - right, bottom - top],
            [x, bottom, width, y + height - bottom],
        ] {
            if bounds[2] > 0.0 && bounds[3] > 0.0 {
                self.push(Instance { bounds, ..instance }, effect, 0, scissor);
            }
        }
    }

    fn push(&mut self, instance: Instance, effect: EffectId, texture: usize, scissor: [u32; 4]) {
        if self.instances.len() >= self.most {
            return;
        }
        let index = self.instances.len() as u32;
        self.instances.push(instance);
        if let Some(last) = self.batches.last_mut()
            && last.effect == effect
            && last.texture == texture
            && last.scissor == scissor
        {
            last.indices.end += 1;
        } else {
            self.batches.push(Batch {
                indices: index..index + 1,
                effect,
                texture,
                scissor,
            });
        }
    }
}

/// The first clip from `clip` on that does not hold all that shows through the one
/// inside of it. The shader goes from each clip to this one for every pixel, and what
/// is between them takes nothing away. What holds a clip also holds all that it does.
fn next_cut(clips: &[Clip], mut clip: ClipId, holds: impl Fn(ClipId) -> bool) -> ClipId {
    while clip != ClipId(0) && holds(clip) {
        clip = ClipId(clips[clip.0 as usize].flags[0]);
    }
    clip
}

pub(super) fn clip_stop(
    clips: &[vellium_paint::ClipNode],
    mut clip: ClipId,
    ancestor: ClipId,
) -> ClipId {
    while clip != ancestor && clip != ClipId(0) {
        clip = clips[clip.0 as usize].parent;
    }
    clip
}

/// The part of an area that a clip can leave, or `None` if it leaves nothing.
pub(super) fn clip_box(
    area: PixelRect,
    clip: &vellium_paint::ClipNode,
    world: Matrix,
    scale: f32,
) -> Option<PixelRect> {
    let shape = match &clip.shape {
        Some(ClipShape::Rect(rect)) => *rect,
        Some(ClipShape::RoundedRect(shape)) => shape.rect,
        _ => return Some(area),
    };
    let bounds = scissor_rect(area, snap_box(shape, world, scale), world, scale);
    (bounds[2] > 0 && bounds[3] > 0).then_some(bounds)
}

fn rect(rect: Rect) -> [f32; 4] {
    [
        rect.origin.x,
        rect.origin.y,
        rect.size.width,
        rect.size.height,
    ]
}

fn radii(shape: RoundedRect) -> [[f32; 4]; 2] {
    let [tl, tr, br, bl] = shape.radii;
    [
        [tl.width, tl.height, tr.width, tr.height],
        [br.width, br.height, bl.width, bl.height],
    ]
}

fn inflate(rect: Rect, padding: f32) -> Rect {
    Rect::new(
        rect.origin.x - padding,
        rect.origin.y - padding,
        rect.size.width + 2.0 * padding,
        rect.size.height + 2.0 * padding,
    )
}

/// Whether a space keeps the size and the direction of what is in it.
fn only_moved(world: Matrix) -> bool {
    world[0] == [1.0, 0.0, 0.0, 0.0] && world[1] == [0.0, 1.0, 0.0, 0.0] && world[3][3] == 1.0
}

/// How far device pixels are from the ones a moved space starts on. Glyph
/// bitmaps and background tiles stay sharp when they are shifted by it.
fn pixel_nudge(world: Matrix, scale: f32) -> [f32; 2] {
    if !only_moved(world) {
        return [0.0; 2];
    }
    [0, 1].map(|axis| {
        let offset = world[3][axis] * scale;
        (offset + 0.5).floor() - offset
    })
}

/// The device pixels under a run whose transform shows bitmaps made at
/// another scale than the layout's at just their size.
struct PixelGrid {
    /// Device pixels per unit of the space.
    scale: [f32; 2],
    /// From the raster pixels of the bitmaps to device pixels. Whole pixels
    /// move, so the letters keep their places to each other.
    shift: [f32; 2],
    offset: [f32; 2],
}

impl PixelGrid {
    /// `first` is where the first glyph of the run is, which goes to the
    /// device pixels nearest to its place.
    fn new(world: Matrix, scale: f32, raster: f32, first: Point) -> Option<Self> {
        let flat = [world[0][1], world[1][0], world[0][3], world[1][3]] == [0.0; 4];
        let sizes = [world[0][0] * scale, world[1][1] * scale];
        let fits = |size: f32| (size / raster - 1.0).abs() < 1.0 / 256.0;
        if !flat || world[3][3] != 1.0 || !sizes.into_iter().all(fits) {
            return None;
        }
        let offset = [world[3][0] * scale, world[3][1] * scale];
        let snapped = GlyphKey::snap(first, f64::from(raster));
        let places = [(first.x, snapped.x), (first.y, snapped.y)];
        let shift = [0, 1].map(|axis| {
            let (place, snapped) = places[axis];
            // The snapped place is on a quarter pixel but for its rounding,
            // which would move a baseline between two pixels up.
            let snapped = (snapped * raster * 4.0).round() / 4.0;
            (place * sizes[axis] + offset[axis] - snapped + 0.5).floor()
        });
        Some(Self {
            scale: sizes,
            shift,
            offset,
        })
    }

    /// The rectangle of a bitmap in raster pixels, in the space.
    fn rect(&self, x: f32, y: f32, width: f32, height: f32) -> Rect {
        let [sx, sy] = self.scale;
        Rect::new(
            (x + self.shift[0] - self.offset[0]) / sx,
            (y + self.shift[1] - self.offset[1]) / sy,
            width / sx,
            height / sy,
        )
    }
}

fn snap_rect(rect: Rect, scale: f32) -> Rect {
    // Blink rounds each edge independently, with half pixels towards +infinity.
    let px = |value: f32| (f64::from(value) * f64::from(scale) + 0.5).floor() as f32 / scale;
    let x = px(rect.origin.x);
    let y = px(rect.origin.y);
    Rect::new(x, y, px(rect.max_x()) - x, px(rect.max_y()) - y)
}

fn snap_box(rect: Rect, world: Matrix, scale: f32) -> Rect {
    if pixel_aligned(world, scale) {
        snap_rect(rect, scale)
    } else {
        rect
    }
}

fn snap_shape(shape: RoundedRect, world: Matrix, scale: f32) -> RoundedRect {
    let rect = snap_box(shape.rect, world, scale);
    RoundedRect::new(rect, shape.radii)
}

fn scissor_rect(current: [u32; 4], rect: Rect, world: Matrix, scale: f32) -> [u32; 4] {
    if world[0][1] != 0.0
        || world[1][0] != 0.0
        || world[0][3] != 0.0
        || world[1][3] != 0.0
        || world[3][3] <= 0.0
    {
        return current;
    }
    let [x, y, _, w] = world[3];
    let a = [
        (rect.origin.x * world[0][0] + x) * scale / w,
        (rect.origin.y * world[1][1] + y) * scale / w,
    ];
    let b = [
        (rect.max_x() * world[0][0] + x) * scale / w,
        (rect.max_y() * world[1][1] + y) * scale / w,
    ];
    let [x, y, width, height] = current;
    let x0 = (a[0].min(b[0]).floor() as u32).clamp(x, x + width);
    let x1 = (a[0].max(b[0]).ceil() as u32).clamp(x, x + width);
    let y0 = (a[1].min(b[1]).floor() as u32).clamp(y, y + height);
    let y1 = (a[1].max(b[1]).ceil() as u32).clamp(y, y + height);
    [x0, y0, x1 - x0, y1 - y0]
}

/// The device pixels that a rectangle can draw on in some scissor, with room
/// for the snap to whole pixels. `None` if it crosses the plane of the eye.
fn device_bounds(ink: Rect, world: Matrix, scale: f32, scissor: PixelRect) -> Option<PixelRect> {
    let quad = project_bounds(ink, world)?;
    let [x, y, width, height] = scissor;
    let low = |edge: f32, from: u32, side: u32| {
        ((edge * scale).floor() - 2.0).clamp(from as f32, (from + side) as f32) as u32
    };
    let high = |edge: f32, from: u32, side: u32| {
        ((edge * scale).ceil() + 2.0).clamp(from as f32, (from + side) as f32) as u32
    };
    let [left, top] = [low(quad.origin.x, x, width), low(quad.origin.y, y, height)];
    let [right, bottom] = [high(quad.max_x(), x, width), high(quad.max_y(), y, height)];
    Some([left, top, right - left, bottom - top])
}

/// The colours of the outer and inner halves of the side at `index`, in
/// top, right, bottom, left order. Only groove and ridge sides differ.
fn side_colors(side: vellium_paint::BorderSide, index: usize) -> [[f32; 4]; 2] {
    let color = srgb(side.color);
    if !side.is_bevel() {
        return [color; 2];
    }
    // Chromium draws a groove or ridge no wider than 1px in its own colour,
    // at every device scale.
    if matches!(side.style, BorderStyle::Groove | BorderStyle::Ridge) && side.width <= 1.0 {
        let plain = if side.current_color {
            bevel(color, true)[1]
        } else {
            color
        };
        return [plain; 2];
    }
    let [dark, light] = bevel(color, side.current_color);
    let top_or_left = index == 0 || index == 3;
    let sunken = matches!(side.style, BorderStyle::Inset | BorderStyle::Groove);
    let outer = if top_or_left == sunken { dark } else { light };
    let inner = match side.style {
        BorderStyle::Groove | BorderStyle::Ridge if outer == dark => light,
        BorderStyle::Groove | BorderStyle::Ridge => dark,
        _ => outer,
    };
    [outer, inner]
}

fn border_style(style: BorderStyle) -> u32 {
    match style {
        BorderStyle::None => 0,
        BorderStyle::Hidden => 1,
        BorderStyle::Solid => 2,
        BorderStyle::Dotted => 3,
        BorderStyle::Dashed => 4,
        BorderStyle::Double => 5,
        BorderStyle::Groove => 6,
        BorderStyle::Ridge => 7,
        BorderStyle::Inset => 8,
        BorderStyle::Outset => 9,
    }
}

fn gradient_geometry(geometry: GradientGeometry) -> (u32, [f32; 4]) {
    match geometry {
        GradientGeometry::Linear { start, end } => (0, [start.x, start.y, end.x, end.y]),
        GradientGeometry::Radial { center, radii } => {
            (1, [center.x, center.y, radii.width, radii.height])
        }
        GradientGeometry::Conic {
            center,
            start_angle,
        } => (2, [center.x, center.y, start_angle, 0.0]),
    }
}

fn mip_level(src: Rect, dst: Rect, world: Matrix, scale: f32, sampling: SamplingMode) -> usize {
    if sampling == SamplingMode::Nearest {
        return 0;
    }
    let project = |p: Point| {
        let w = world[0][3] * p.x + world[1][3] * p.y + world[3][3];
        [
            (world[0][0] * p.x + world[1][0] * p.y + world[3][0]) / w,
            (world[0][1] * p.x + world[1][1] * p.y + world[3][1]) / w,
        ]
    };
    let origin = project(dst.origin);
    let x = project(Point {
        x: dst.max_x(),
        y: dst.origin.y,
    });
    let y = project(Point {
        x: dst.origin.x,
        y: dst.max_y(),
    });
    let distance = |p: [f32; 2]| (p[0] - origin[0]).hypot(p[1] - origin[1]) * scale;
    (src.size.width / distance(x))
        .max(src.size.height / distance(y))
        .log2()
        .max(0.0) as usize
}

/// The start and the length of a part of an image, which is at least one texel.
fn texels(start: f32, length: f32, all: f32) -> [f32; 2] {
    let more = (1.0 - length).max(0.0);
    [
        (start - more / 2.0).clamp(0.0, (all - length - more).max(0.0)),
        length + more,
    ]
}

/// The level that a part of an image is drawn from. As in Skia the side that
/// shrinks the least decides.
fn piece_level(from: Size, to: Rect, world: Matrix, scale: f32) -> usize {
    let long = |axis: usize| world[axis][0].hypot(world[axis][1]) * scale;
    let across = from.width / (to.size.width * long(0));
    let down = from.height / (to.size.height * long(1));
    across.min(down).log2().max(0.0) as usize
}

/// Where a part of a border image goes, on whole device pixels if its space is
/// on them.
struct PiecePlace {
    to: Rect,
    tile: Tile,
    /// The width of a device pixel.
    pixel: f32,
}

impl PiecePlace {
    fn new(piece: &ImagePiece, world: Matrix, scale: f32) -> Option<Self> {
        let to = snap_box(piece.to, world, scale);
        if to.size.width <= 0.0 || to.size.height <= 0.0 {
            return None;
        }
        // The copies stretch along with their place.
        let [x, y] = [
            to.size.width / piece.to.size.width,
            to.size.height / piece.to.size.height,
        ];
        let tile = Tile {
            rect: Rect::new(
                to.origin.x + (piece.tile.origin.x - piece.to.origin.x) * x,
                to.origin.y + (piece.tile.origin.y - piece.to.origin.y) * y,
                piece.tile.size.width * x,
                piece.tile.size.height * y,
            ),
            period: [piece.period[0] * x, piece.period[1] * y],
        };
        Some(Self {
            to,
            tile,
            pixel: 1.0 / scale,
        })
    }

    /// Room around a rectangle, so that its edges are as hard as the pixels.
    fn around(&self, rect: Rect) -> Rect {
        inflate(rect, 4.0 * self.pixel)
    }

    /// How much larger the part is drawn than it is in the image.
    fn stretched(&self, piece: &ImagePiece) -> [f32; 2] {
        [
            self.tile.rect.size.width / piece.from.size.width,
            self.tile.rect.size.height / piece.from.size.height,
        ]
    }

    /// From the space of the image to that of the item.
    fn stretch(&self, piece: &ImagePiece) -> Matrix {
        let [x, y] = self.stretched(piece);
        let tile = self.tile.rect.origin;
        [
            [x, 0.0, 0.0, 0.0],
            [0.0, y, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [
                tile.x - piece.from.origin.x * x,
                tile.y - piece.from.origin.y * y,
                0.0,
                1.0,
            ],
        ]
    }

    /// The gradient of a part, with its place and its copies. That of a conic
    /// one stays in the space of the image.
    fn gradient(
        &self,
        piece: &ImagePiece,
        geometry: GradientGeometry,
    ) -> (Rect, Tile, GradientGeometry) {
        let [x, y] = self.stretched(piece);
        let tile = self.tile.rect.origin;
        let place = |at: Point| Point {
            x: tile.x + (at.x - piece.from.origin.x) * x,
            y: tile.y + (at.y - piece.from.origin.y) * y,
        };
        let geometry = match geometry {
            GradientGeometry::Linear { start, end } => {
                // The lines of one color turn as the part is stretched, and the
                // gradient stays at right angles to them.
                let [dx, dy] = [end.x - start.x, end.y - start.y];
                let [across, down] = [dx / x, dy / y];
                let long = (dx * dx + dy * dy) / (across * across + down * down).max(1e-12);
                let start = place(start);
                let end = Point {
                    x: start.x + across * long,
                    y: start.y + down * long,
                };
                GradientGeometry::Linear { start, end }
            }
            GradientGeometry::Radial { center, radii } => GradientGeometry::Radial {
                center: place(center),
                radii: Size {
                    width: radii.width * x,
                    height: radii.height * y,
                },
            },
            GradientGeometry::Conic { .. } => {
                let back = |rect: Rect| {
                    Rect::new(
                        piece.from.origin.x + (rect.origin.x - tile.x) / x,
                        piece.from.origin.y + (rect.origin.y - tile.y) / y,
                        rect.size.width / x,
                        rect.size.height / y,
                    )
                };
                let copies = Tile {
                    rect: piece.from,
                    period: [self.tile.period[0] / x, self.tile.period[1] / y],
                };
                return (back(self.to), copies, geometry);
            }
        };
        (self.to, self.tile, geometry)
    }
}

fn multiply(a: Matrix, b: Matrix) -> Matrix {
    std::array::from_fn(|column| {
        std::array::from_fn(|row| (0..4).map(|at| a[at][row] * b[column][at]).sum())
    })
}

struct Ramp {
    /// The first texel of its ramp.
    place: [u32; 2],
    range: [f32; 2],
    geometry: GradientGeometry,
    repeating: bool,
    tile: Tile,
}

struct Ramps {
    rows: HashMap<usize, Ramp>,
    view: wgpu::TextureView,
}

impl Ramp {
    fn texels(&self) -> [f32; 4] {
        let [x, y] = self.place.map(|side| side as f32);
        [x, y, RAMP_WIDTH as f32, 1.0]
    }
}

/// How many of the last ramps to look for the same gradient in.
const KNOWN_RAMPS: usize = 256;

impl Ramps {
    fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        (list, visible): (&[vellium_paint::DisplayItem], &[bool]),
        (matrices, scale): (&[Matrix], f32),
        placeholder: &wgpu::TextureView,
    ) -> Result<Self, Error> {
        let mut rows = HashMap::new();
        let mut data = Vec::new();
        // Many boxes can have the same gradient, such as those in a list.
        let mut known: Vec<(Gradient, [u32; 2], [f32; 2])> = Vec::new();
        // The ramps are below each other, and then in more columns.
        let limit = device.limits().max_texture_dimension_2d;
        let most = (limit as usize).pow(2) / RAMP_WIDTH;
        for (index, item) in list.iter().enumerate().filter(|(index, _)| visible[*index]) {
            let world = matrices[item.properties.transform.0 as usize];
            let (image, tile) = match &item.primitive {
                Primitive::BackgroundImage { layer, origin, .. } => {
                    let snapped = snap_box(*origin, world, scale);
                    let tile = tile(layer, *origin, None);
                    (
                        &layer.image,
                        tile.map(|tile| tile.snapped(*origin, snapped)),
                    )
                }
                Primitive::ImagePiece(piece) => {
                    let Size { width, height } = piece.size;
                    let whole = Tile {
                        rect: Rect::new(0.0, 0.0, width, height),
                        period: [0.0; 2],
                    };
                    (&piece.image, Some(whole))
                }
                _ => continue,
            };
            let (BackgroundImage::Gradient(value), Some(mut tile)) = (image, tile) else {
                continue;
            };
            // A repeated pattern starts on a whole pixel, as in Chromium, or
            // its hard stops would cover a different number of them.
            if tile.period != [0.0; 2] {
                tile.rect.origin = snap_box(tile.rect, world, scale).origin;
            }
            let gradient = resolve_gradient(value, tile.rect);
            let same = |(other, ..): &&(Gradient, [u32; 2], [f32; 2])| {
                other.stops == gradient.stops
                    && other.hints == gradient.hints
                    && other.repeating == gradient.repeating
                    && other.interpolation == gradient.interpolation
                    && other.hue == gradient.hue
            };
            let (place, range) = match known.iter().rev().take(KNOWN_RAMPS).find(same) {
                Some(&(_, place, range)) => (place, range),
                None if known.len() == most => continue,
                None => {
                    let index = known.len() as u32;
                    let place = [index / limit * RAMP_WIDTH as u32, index % limit];
                    let (range, bytes) = gradient_ramp(&gradient);
                    data.extend(bytes);
                    known.push((gradient.clone(), place, range));
                    (place, range)
                }
            };
            rows.insert(
                index,
                Ramp {
                    place,
                    range,
                    geometry: gradient.geometry,
                    repeating: gradient.repeating,
                    tile,
                },
            );
        }

        if rows.is_empty() {
            return Ok(Self {
                rows,
                view: placeholder.clone(),
            });
        }
        let count = known.len() as u32;
        let width = RAMP_WIDTH as u32;
        let size = [width * count.div_ceil(limit), count.min(limit)];
        let texture = texture(device, size, SCENE_FORMAT);
        let column = limit as usize * RAMP_WIDTH * 4;
        for (index, ramps) in data.chunks(column).enumerate() {
            let height = (ramps.len() / (RAMP_WIDTH * 4)) as u32;
            let mut place = texture.as_image_copy();
            place.origin.x = index as u32 * width;
            queue.write_texture(
                place,
                ramps,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 4),
                    rows_per_image: Some(height),
                },
                extent(width, height),
            );
        }
        Ok(Self {
            rows,
            view: texture.create_view(&Default::default()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_leads_to_the_next_one_that_can_cut_what_shows_through_it() {
        let clip = |next: u32, [x, y, width, height]: [f32; 4], radius: f32| {
            let mut clip = Clip::zeroed();
            clip.flags[0] = next;
            clip.shape = [x, y, width, height];
            clip.radii = [[radius; 4]; 2];
            clip
        };
        let moved = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ];
        // The third is inside of the second, whose corners are round.
        let clips = [
            clip(0, [0.0; 4], 0.0),
            clip(0, [0.0, 0.0, 90.0, 90.0], 0.0),
            clip(0, [0.0, 0.0, 90.0, 90.0], 20.0),
            clip(2, [1.0, 1.0, 80.0, 80.0], 0.0),
        ];
        let next = |area: PixelRect, stop: u32| {
            let holds = |id: ClipId| id.0 != stop && clips[id.0 as usize].holds(area, moved, 1.0);
            next_cut(&clips, ClipId(3), holds).0
        };
        assert_eq!(next([20, 20, 40, 40], 9), 0);
        assert_eq!(next([2, 2, 40, 40], 9), 2);
        assert_eq!(next([0, 0, 40, 40], 9), 3);
        assert_eq!(next([20, 20, 40, 40], 2), 2);
    }
}
