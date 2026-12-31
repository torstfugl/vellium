// SPDX-License-Identifier: MIT

use std::sync::Arc;

use guillotiere::{SimpleAtlasAllocator, size2};
use vellium_paint::{
    ClipNode, ClipShape, DisplayItem, FillRule, Frame, GradientGeometry, InversePlane, Matrix,
    PathBrush, PathPaint, Primitive, reaches,
};
use vellium_types::{Rect, render::Viewport};
use vello::{
    kurbo::{Affine, BezPath, Shape, Stroke, Vec2},
    peniko::{Brush, Color, ColorStop, Extend, Fill, Gradient},
};

use super::{
    color::{dynamic, hue, srgb, tag},
    small_paths::{SmallPaths, is_small},
};
use crate::{Error, SCENE_FORMAT, extent};

#[derive(Clone, Copy, Debug)]
pub(super) struct Sprite {
    pub bounds: Rect,
    pub texels: [u32; 4],
    pub aligned: bool,
}

#[derive(Debug)]
pub(super) struct Paths {
    pub view: wgpu::TextureView,
    pub clips: Vec<Option<Sprite>>,
    pub items: Vec<Option<Sprite>>,
}

#[derive(Clone, Copy)]
pub(super) enum Source<'a> {
    Clip(&'a Arc<BezPath>, FillRule),
    Item(&'a PathPaint),
    /// Paths above each other with nothing between them.
    Items(&'a [&'a PathPaint]),
}

impl Source<'_> {
    pub(super) fn bounds(self) -> vello::kurbo::Rect {
        match self {
            Self::Clip(path, _) => path.bounding_box(),
            Self::Item(item) => item.bounds(),
            Self::Items(items) => {
                let bounds = items.iter().map(|item| item.bounds());
                bounds.reduce(|a, b| a.union(b)).unwrap_or_default()
            }
        }
    }

    fn draw(self, scene: &mut vello::Scene, matrix: Affine, sprite: vello::kurbo::Rect) {
        self.parts(matrix, sprite, &mut |part| {
            let Part {
                path,
                matrix,
                brush,
                turn,
                draw,
            } = part;
            match draw {
                Fills::Inside(rule) => scene.fill(rule, matrix, &brush, turn, path),
                Fills::Along(stroke) => scene.stroke(stroke, matrix, &brush, turn, path),
            }
        });
    }

    /// Gives the fill and the stroke of a path, as far as they are in a sprite.
    pub(super) fn parts(
        self,
        matrix: Affine,
        sprite: vello::kurbo::Rect,
        draw: &mut dyn FnMut(Part<'_>),
    ) {
        if let Self::Items(items) = self {
            for item in items {
                Self::Item(item).parts(matrix, sprite, draw);
            }
            return;
        }
        let mut part = |path: &BezPath, fills: Fills<'_>, brush: (Brush, Option<Affine>)| {
            let (brush, turn) = brush;
            let stroke = match fills {
                Fills::Inside(_) => None,
                Fills::Along(stroke) => Some(stroke),
            };
            let cut = vellium_canvas::within(path, stroke, matrix, sprite);
            draw(match &cut {
                Some(path) => Part {
                    path,
                    draw: match fills {
                        Fills::Along(_) => Fills::Inside(Fill::NonZero),
                        inside => inside,
                    },
                    matrix: Affine::IDENTITY,
                    brush,
                    turn: Some(matrix * turn.unwrap_or_default()),
                },
                None => Part {
                    path,
                    draw: fills,
                    matrix,
                    brush,
                    turn,
                },
            });
        };
        match self {
            Self::Clip(path, rule) => {
                part(path, Fills::Inside(fill(rule)), (Color::WHITE.into(), None));
            }
            Self::Item(item) => {
                if let Some((value, rule)) = &item.fill {
                    part(&item.path, Fills::Inside(fill(*rule)), brush(value));
                }
                if let Some((value, stroke)) = &item.stroke {
                    part(&item.path, Fills::Along(stroke), brush(value));
                }
            }
            Self::Items(_) => {}
        }
    }
}

/// What to draw of a path.
#[derive(Clone, Copy)]
pub(super) enum Fills<'a> {
    Inside(Fill),
    Along(&'a Stroke),
}

pub(super) struct Part<'a> {
    pub path: &'a BezPath,
    pub draw: Fills<'a>,
    pub matrix: Affine,
    pub brush: Brush,
    /// From the space of the brush to that of the path.
    pub turn: Option<Affine>,
}

fn brush(value: &PathBrush) -> (Brush, Option<Affine>) {
    let PathBrush::Gradient(value) = value else {
        let PathBrush::Color(color) = value else {
            unreachable!()
        };
        return (Color::new(srgb(*color)).into(), None);
    };
    let first = value.stops.first().map_or(0.0, |stop| stop.0);
    let last = value.stops.last().map_or(1.0, |stop| stop.0);
    if first >= last {
        let rgba = value.stops.last().map_or([0.0; 4], |stop| srgb(stop.1));
        return (Color::new(rgba).into(), None);
    }
    let point = |p: vellium_types::Point| (f64::from(p.x), f64::from(p.y));
    let (gradient, transform) = match value.geometry {
        GradientGeometry::Linear { start, end } => {
            let along = |t: f32| {
                (
                    f64::from(start.x + (end.x - start.x) * t),
                    f64::from(start.y + (end.y - start.y) * t),
                )
            };
            (Gradient::new_linear(along(first), along(last)), None)
        }
        GradientGeometry::Radial { center, radii } => {
            let center = point(center);
            let rx = radii.width.max(1e-5);
            let scale = Affine::translate(center)
                * Affine::scale_non_uniform(1.0, f64::from(radii.height.max(1e-5) / rx))
                * Affine::translate((-center.0, -center.1));
            (
                Gradient::new_two_point_radial(
                    center,
                    rx * first.max(0.0),
                    center,
                    rx * last.max(1e-5),
                ),
                Some(scale),
            )
        }
        GradientGeometry::Conic {
            center,
            start_angle,
        } => {
            let start = start_angle - std::f32::consts::FRAC_PI_2;
            let angle = |position| start + position * std::f32::consts::TAU;
            (
                Gradient::new_sweep(point(center), angle(first), angle(last)),
                None,
            )
        }
    };
    let stops: Vec<_> = value
        .stops
        .iter()
        .map(|(position, color)| ColorStop {
            offset: (position - first) / (last - first),
            color: dynamic(*color),
        })
        .collect();
    let spread = if value.repeating {
        Extend::Repeat
    } else {
        Extend::Pad
    };
    let gradient = gradient
        .with_stops(stops.as_slice())
        .with_extend(spread)
        .with_interpolation_cs(tag(value.interpolation))
        .with_hue_direction(hue(value.hue));
    (gradient.into(), transform)
}

fn fill(rule: FillRule) -> Fill {
    match rule {
        FillRule::NonZero => Fill::NonZero,
        FillRule::EvenOdd => Fill::EvenOdd,
    }
}

/// Which pixels of a path its sprite has.
#[derive(Clone, Copy)]
struct SpriteGrid {
    /// From the space of the path to those pixels.
    pixels: Affine,
    origin: Vec2,
    size: [u32; 2],
    /// They are the pixels of the window.
    aligned: bool,
    /// The path goes on beyond them.
    cut: bool,
}

struct Job<'a> {
    source: Source<'a>,
    index: usize,
    grid: SpriteGrid,
}

/// The most pixels of a path that a transform turns to have all at once, which
/// spares drawing it anew while it turns. Of a larger one the sprite has what
/// shows.
const MAX_TURNED_PIXELS: f64 = (4096 * 4096) as f64;

impl SpriteGrid {
    /// None if nothing of the path shows.
    fn new(
        path: vello::kurbo::Rect,
        world: Matrix,
        viewport: Viewport,
        limit: u32,
    ) -> Option<Self> {
        if let Some(pixels) = path_pixel_grid(world, viewport.scale) {
            let raster = pixels.transform_rect_bbox(path);
            let whole = whole_pixels(raster);
            let (origin, size) = match whole.filter(|(_, size)| is_small(*size)) {
                Some(whole) => whole,
                None => seen_pixels(raster, world, viewport)?,
            };
            if size.iter().all(|&side| side <= limit) {
                return Some(Self {
                    pixels,
                    origin,
                    size,
                    aligned: true,
                    cut: whole != Some((origin, size)),
                });
            }
        }
        let turned = turned_scale(world);
        let mut scale = viewport.scale * turned.max(1.0);
        let is_large = path.area() * scale * scale > MAX_TURNED_PIXELS;
        let seen = is_large.then(|| seen_part(path, world, viewport)).flatten();
        if is_large {
            scale = viewport.scale * turned;
        }
        let part = seen.unwrap_or(path);
        if part.width() <= 0.0 || part.height() <= 0.0 {
            return None;
        }
        Self::unaligned(part, scale, limit).map(|grid| Self {
            cut: seen.is_some(),
            ..grid
        })
    }

    /// The pixels of a part of a path at `scale`, or fewer if it takes more
    /// than `limit` on a side.
    fn unaligned(part: vello::kurbo::Rect, scale: f64, limit: u32) -> Option<Self> {
        let side = part.width().max(part.height());
        let pixels = Affine::scale(scale.min(f64::from(limit - 4) / side));
        let (origin, size) = whole_pixels(pixels.transform_rect_bbox(part))?;
        Some(Self {
            pixels,
            origin,
            size,
            aligned: false,
            cut: false,
        })
    }

    /// The same part of the path in half as many pixels on each side.
    fn halved(self) -> Self {
        let scale = self.pixels.as_coeffs();
        let scale = scale[0].max(scale[3]) / 2.0;
        let side = self.size[0].max(self.size[1]).div_ceil(2) + 4;
        let halved = Self::unaligned(self.part(), scale, side);
        halved.map_or(self, |halved| Self {
            cut: self.cut,
            ..halved
        })
    }

    /// The sprite's pixels in its atlas.
    fn raster(self) -> vello::kurbo::Rect {
        let [width, height] = self.size.map(f64::from);
        let Vec2 { x, y } = self.origin;
        vello::kurbo::Rect::new(x, y, x + width, y + height)
    }

    /// What the sprite covers in the space of the path.
    fn part(self) -> vello::kurbo::Rect {
        self.pixels.inverse().transform_rect_bbox(self.raster())
    }
}

fn with_vello(renderer: &mut vellium_canvas::Renderer) -> Result<&mut vello::Renderer, Error> {
    if renderer.vello_used().is_none() {
        let _pipelines = crate::StartupSpan::new("vello-paths-pipelines");
        renderer.vello_mut()?;
    }
    renderer.vello_mut()
}

/// Where a sprite is in the atlas, and its size.
type Place = ([u32; 2], [u32; 2]);

/// What Vello draws of an atlas. A scene has room for so much, and the rest
/// goes in further ones, which start with the unfinished sprite of the last.
struct Passes<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    size: [u32; 2],
    scene: vello::Scene,
    batch: vellium_canvas::Batch,
    /// The sprites that end in this scene.
    sprites: Vec<Place>,
    /// It has the sprites of the scenes before.
    atlas: Option<wgpu::Texture>,
}

impl<'a> Passes<'a> {
    fn new(device: &'a wgpu::Device, queue: &'a wgpu::Queue, size: [u32; 2]) -> Self {
        Self {
            device,
            queue,
            size,
            scene: vello::Scene::new(),
            batch: Default::default(),
            sprites: Vec::new(),
            atlas: None,
        }
    }

    /// Whether Vello has nothing to draw.
    fn is_empty(&self) -> bool {
        self.sprites.is_empty() && self.atlas.is_none()
    }

    fn draw(
        &mut self,
        renderer: &mut vellium_canvas::Renderer,
        source: Source<'_>,
        matrix: Affine,
        (at, size): Place,
        cut: bool,
    ) -> Result<(), Error> {
        let sprite = vello::kurbo::Rect::from_origin_size(
            (f64::from(at[0]), f64::from(at[1])),
            (f64::from(size[0]), f64::from(size[1])),
        );
        let items: Vec<_> = match source {
            Source::Items(items) => items.iter().map(|item| Source::Item(item)).collect(),
            source => vec![source],
        };
        let mut continued = None;
        for item in items {
            let area = matrix.transform_rect_bbox(item.bounds()).intersect(sprite);
            let tiles = vellium_canvas::tiles(area);
            if self.batch.is_full(tiles) {
                let texture = self.end_pass(renderer)?;
                if let Some(image) = continued.take() {
                    renderer.unregister(image);
                }
                let image = renderer.register(&vellium_canvas::Image {
                    texture,
                    origin: at,
                    size,
                    natural: size,
                    premultiplied: false,
                });
                let place = Affine::translate(sprite.origin().to_vec2());
                self.scene.draw_image(&image, place);
                self.batch.add_image(size[0], size[1]);
                continued = Some(image);
            }
            self.batch.add_tiles(tiles);
            // What does not show would be drawn over the sprites beside it.
            if cut {
                self.scene
                    .push_clip_layer(Fill::NonZero, Affine::IDENTITY, &sprite);
            }
            item.draw(&mut self.scene, matrix, sprite);
            if cut {
                self.scene.pop_layer();
            }
        }
        self.sprites.push((at, size));
        if let Some(image) = continued {
            // The scene draws from it, so it cannot wait for the others.
            self.end_pass(renderer)?;
            renderer.unregister(image);
        }
        Ok(())
    }

    fn end_pass(
        &mut self,
        renderer: &mut vellium_canvas::Renderer,
    ) -> Result<wgpu::Texture, Error> {
        with_vello(renderer)?;
        let texture = renderer.render(&self.scene, self.size)?;
        let atlas = self
            .atlas
            .get_or_insert_with(|| new_atlas(self.device, self.size));
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for ([x, y], [width, height]) in self.sprites.drain(..) {
            let place = |texture| wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            };
            encoder.copy_texture_to_texture(place(&texture), place(atlas), extent(width, height));
        }
        self.queue.submit([encoder.finish()]);
        // The textures of all scenes at once can be too much for the GPU.
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        self.scene.reset();
        self.batch = Default::default();
        Ok(texture)
    }

    /// The atlas, if there is more than one scene.
    fn finish(
        &mut self,
        renderer: &mut vellium_canvas::Renderer,
    ) -> Result<Option<wgpu::Texture>, Error> {
        if self.atlas.is_some() && !self.sprites.is_empty() {
            self.end_pass(renderer)?;
        }
        Ok(self.atlas.take())
    }
}

fn new_atlas(device: &wgpu::Device, [width, height]: [u32; 2]) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("vellium Vello path atlas"),
        size: extent(width, height),
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: SCENE_FORMAT,
        usage: wgpu::TextureUsages::STORAGE_BINDING
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// How many pixels the sprites of a frame can have before paths above each other
/// share theirs, and how many times those of the window.
const APART_PIXELS: f64 = (8 * 1024 * 1024) as f64;
const APART_WINDOWS: f64 = 8.0;

/// The most pixels of the atlas, and how many times those of the window.
const ATLAS_PIXELS: f64 = (8192 * 8192) as f64;
const ATLAS_WINDOWS: f64 = 32.0;

/// Paths that can share a sprite, with the places of the first one and the last
/// in the display list.
struct Pile<'a> {
    items: Vec<&'a PathPaint>,
    first: usize,
    last: usize,
}

/// The paths that follow each other in the same place, as long as one sprite
/// for them is smaller than their own ones.
fn piles<'a>(jobs: &[Job<'a>], list: &[DisplayItem]) -> Vec<Pile<'a>> {
    let mut piles: Vec<(Pile<'a>, vello::kurbo::Rect, f64)> = Vec::new();
    for job in jobs {
        let Source::Item(item) = job.source else {
            continue;
        };
        let bounds = job.grid.part();
        if let Some((pile, all, area)) = piles.last_mut() {
            let between = &list[pile.last + 1..=job.index];
            let own = &list[pile.last];
            let follows = between.iter().all(|next| {
                matches!(next.primitive, Primitive::Path(_))
                    && next.properties == own.properties
                    && next.document == own.document
            });
            let union = all.union(bounds);
            if follows && union.area() <= *area + bounds.area() {
                pile.items.push(item);
                pile.last = job.index;
                (*all, *area) = (union, union.area());
                continue;
            }
        }
        let pile = Pile {
            items: vec![item],
            first: job.index,
            last: job.index,
        };
        piles.push((pile, bounds, bounds.area()));
    }
    let piles = piles.into_iter().map(|(pile, ..)| pile);
    piles.filter(|pile| pile.items.len() > 1).collect()
}

/// Places the sprites of the paths in an atlas of at most `limit` pixels on a
/// side, and of about `most` unless one sprite is longer. Where they do not fit, the largest ones get fewer pixels, and those
/// that still do not are left out.
fn place_sprites(jobs: &mut Vec<Job<'_>>, limit: u32, most: f64) -> Vec<guillotiere::Rectangle> {
    let area = |job: &Job<'_>| job.grid.size.map(f64::from).iter().product::<f64>();
    let most = f64::from(limit).powi(2).min(most);
    let most_side = (most.sqrt().ceil() as u32).next_power_of_two();
    while jobs.iter().map(area).sum::<f64>() > most {
        let largest = jobs.iter().map(area).fold(0.0, f64::max);
        if largest <= 256.0 {
            let mut left = most;
            jobs.retain(|job| {
                left -= area(job);
                left >= 0.0
            });
            break;
        }
        for job in jobs.iter_mut().filter(|job| area(job) > largest / 4.0) {
            job.grid = job.grid.halved();
        }
    }
    loop {
        jobs.sort_by_key(|job| std::cmp::Reverse(job.grid.size[0].max(job.grid.size[1])));
        let mut side = jobs
            .first()
            .map_or(0, |job| job.grid.size[0].max(job.grid.size[1]))
            .max(32)
            .next_power_of_two()
            .min(limit);
        let limit = side.max(most_side).min(limit);
        loop {
            let mut allocator = SimpleAtlasAllocator::new(size2(side as i32, side as i32));
            let placements: Vec<_> = jobs
                .iter()
                .map_while(|Job { grid, .. }| {
                    allocator.allocate(size2(grid.size[0] as i32, grid.size[1] as i32))
                })
                .collect();
            if placements.len() == jobs.len() {
                return placements;
            }
            if side == limit {
                if jobs.iter().all(|job| area(job) <= 256.0) {
                    jobs.truncate(placements.len());
                    return placements;
                }
                break;
            }
            side = (side * 2).min(limit);
        }
        let largest = jobs.iter().map(area).fold(0.0, f64::max);
        for job in jobs.iter_mut().filter(|job| area(job) > largest / 4.0) {
            job.grid = job.grid.halved();
        }
    }
}

/// Whether the page has paths and none of them is among the visible items or
/// clips one.
pub(super) fn kept_out(frame: &Frame, visible: &[bool]) -> bool {
    let is_path = |item: &DisplayItem| matches!(item.primitive, Primitive::Path(_));
    let mut paths = frame
        .display_list
        .iter()
        .zip(visible)
        .filter(|(item, _)| is_path(item))
        .peekable();
    let clips = |clip: &ClipNode| matches!(clip.shape, Some(ClipShape::Path(..)));
    paths.peek().is_some()
        && paths.all(|(_, visible)| !visible)
        && !frame.property_trees.clips.iter().any(clips)
}

impl Paths {
    /// Draws no paths.
    pub fn none(frame: &Frame, placeholder: &wgpu::TextureView) -> Self {
        Self {
            view: placeholder.clone(),
            clips: vec![None; frame.property_trees.clips.len()],
            items: vec![None; frame.display_list.len()],
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        (renderer, small): (&mut vellium_canvas::Renderer, &mut SmallPaths),
        placeholder: &wgpu::TextureView,
        (frame, visible): (&Frame, &[bool]),
        viewport: Viewport,
        matrices: &[Matrix],
    ) -> Result<Self, Error> {
        let window = [0, 0, viewport.device[0], viewport.device[1]];
        let mut paths = Self::none(frame, placeholder);
        let clips = frame
            .property_trees
            .clips
            .iter()
            .enumerate()
            .filter_map(|(index, clip)| {
                if let Some(ClipShape::Path(path, rule)) = &clip.shape {
                    Some((index, Source::Clip(path, *rule), clip.space.0))
                } else {
                    None
                }
            });
        let items = frame
            .display_list
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                if let Primitive::Path(path) = &item.primitive {
                    Some((index, Source::Item(path), item.properties.transform.0))
                } else {
                    None
                }
            });
        let limit = device.limits().max_texture_dimension_2d;
        let job = |source: Source<'_>, space: u32| {
            let path = source.bounds();
            if path.width() <= 0.0 || path.height() <= 0.0 || !path.is_finite() {
                return None;
            }
            let world = matrices[space as usize];
            if !reaches(to_css(path), world, viewport, window) {
                return None;
            }
            SpriteGrid::new(path, world, viewport, limit)
        };
        let mut jobs: Vec<_> = clips
            .chain(items)
            .filter_map(|(index, source, space)| {
                let grid = job(source, space)?;
                Some(Job {
                    source,
                    index,
                    grid,
                })
            })
            .collect();
        let all: f64 = jobs.iter().map(|job| job.grid.raster().area()).sum();
        let shown = f64::from(viewport.device[0]) * f64::from(viewport.device[1]);
        let list = &frame.display_list;
        let piles = if all > APART_PIXELS.max(APART_WINDOWS * shown) {
            piles(&jobs, list)
        } else {
            Vec::new()
        };
        let mut place = 0;
        jobs.retain(|job| {
            // The clips have places of their own.
            if !matches!(job.source, Source::Item(_)) {
                return true;
            }
            while piles.get(place).is_some_and(|pile| pile.last < job.index) {
                place += 1;
            }
            !piles.get(place).is_some_and(|pile| pile.first <= job.index)
        });
        jobs.extend(piles.iter().filter_map(|pile| {
            let source = Source::Items(&pile.items);
            // An item that is drawn now brings all of them.
            let mut drawn = (pile.first..=pile.last).filter(|&index| visible[index]);
            Some(Job {
                source,
                index: drawn.next().unwrap_or(pile.first),
                grid: job(source, list[pile.first].properties.transform.0)?,
            })
        }));
        if jobs.is_empty() {
            *small = SmallPaths::default();
            return Ok(paths);
        }
        let placements = place_sprites(&mut jobs, limit, ATLAS_PIXELS.max(ATLAS_WINDOWS * shown));
        let width = placements
            .iter()
            .map(|rect| rect.max.x as u32)
            .max()
            .unwrap();
        let height = placements
            .iter()
            .map(|rect| rect.max.y as u32)
            .max()
            .unwrap();
        let mut passes = Passes::new(device, queue, [width, height]);
        small.begin(jobs.iter().map(|job| job.grid.size));
        for (job, placement) in jobs.into_iter().zip(placements) {
            let origin = placement.min;
            let SpriteGrid { size, .. } = job.grid;
            let bounds = job.grid.part();
            let at = [origin.x as u32, origin.y as u32];
            let local = Affine::translate(-job.grid.origin) * job.grid.pixels;
            if !small.draw(job.source, local, size, at)
                && !small.keep_large(job.source, local, size, at)
            {
                let atlas = Affine::translate((f64::from(at[0]), f64::from(at[1])));
                passes.draw(
                    renderer,
                    job.source,
                    atlas * local,
                    (at, size),
                    job.grid.cut,
                )?;
            }
            let sprite = Some(Sprite {
                bounds: to_css(bounds),
                texels: [at[0], at[1], size[0], size[1]],
                aligned: job.grid.aligned,
            });
            match job.source {
                Source::Clip(..) => paths.clips[job.index] = sprite,
                Source::Item(..) | Source::Items(..) => paths.items[job.index] = sprite,
            }
        }
        if passes.is_empty()
            && let Some(atlas) = small.same_atlas(extent(width, height))
        {
            paths.view = atlas.create_view(&Default::default());
            return Ok(paths);
        }
        let started = passes.finish(renderer)?;
        let is_drawn = started.is_some() || passes.is_empty();
        let atlas = started.unwrap_or_else(|| new_atlas(device, [width, height]));
        paths.view = atlas.create_view(&Default::default());
        if !is_drawn {
            with_vello(renderer)?.render_to_texture(
                device,
                queue,
                &passes.scene,
                &paths.view,
                &vello::RenderParams {
                    base_color: Color::TRANSPARENT,
                    width,
                    height,
                    antialiasing_method: vello::AaConfig::Area,
                },
            )?;
        }
        // Vello clears the whole atlas, so these come after it.
        small.upload(device, queue, atlas);
        Ok(paths)
    }
}

fn to_css(bounds: vello::kurbo::Rect) -> Rect {
    Rect::new(
        bounds.x0 as f32,
        bounds.y0 as f32,
        bounds.width() as f32,
        bounds.height() as f32,
    )
}

/// The whole pixels around a raster, with one more on each side, if it has
/// that many at all.
fn whole_pixels(raster: vello::kurbo::Rect) -> Option<(Vec2, [u32; 2])> {
    let origin = Vec2::new(raster.x0.floor() - 1.0, raster.y0.floor() - 1.0);
    let size = [
        raster.x1.ceil() + 1.0 - origin.x,
        raster.y1.ceil() + 1.0 - origin.y,
    ];
    let fits = |side: &f64| (0.0..f64::from(u16::MAX)).contains(side);
    size.iter()
        .all(fits)
        .then(|| (origin, size.map(|side| side as u32)))
}

/// The part of a large raster on the device grid that the viewport shows.
/// KaTeX draws the line of every root thousands of pixels long and clips it.
fn seen_pixels(
    raster: vello::kurbo::Rect,
    world: Matrix,
    viewport: Viewport,
) -> Option<(Vec2, [u32; 2])> {
    let scale = viewport.scale / f64::from(world[3][3]);
    let axis = |axis: usize, start: f64, end: f64| {
        // `path_pixel_grid` leaves out this whole-pixel part of the place.
        let place = (f64::from(world[3][axis]) * scale).floor();
        let low = (start.floor() - 1.0).max(-place - 1.0);
        let high = (end.ceil() + 1.0).min(f64::from(viewport.device[axis]) - place + 1.0);
        (high > low).then_some((low, (high - low) as u32))
    };
    let (x, width) = axis(0, raster.x0, raster.x1)?;
    let (y, height) = axis(1, raster.y0, raster.y1)?;
    Some((Vec2::new(x, y), [width, height]))
}

/// How much larger than its own size a path shows that a transform turns.
/// It is a power of two, so that a turn with a small change of size keeps the
/// sprite.
fn turned_scale(world: Matrix) -> f64 {
    let [x, y] = [world[0], world[1]].map(|[a, b, ..]| f64::from(a).hypot(f64::from(b)));
    let scale = x.max(y) / f64::from(world[3][3]);
    if scale.is_finite() {
        scale.max(1e-9).log2().round().exp2()
    } else {
        1.0
    }
}

/// The part of a path that can show in the viewport, in its own space, unless
/// a perspective shows too much of it to tell.
fn seen_part(
    path: vello::kurbo::Rect,
    world: Matrix,
    viewport: Viewport,
) -> Option<vello::kurbo::Rect> {
    let InversePlane(inverse) = InversePlane::new(world)?;
    // Two pixels more cover what is sampled beside the edge.
    let margin = 2.0 / viewport.scale;
    let [width, height] = viewport.device.map(|side| f64::from(side) / viewport.scale);
    let mut seen: Option<vello::kurbo::Rect> = None;
    let mut before = 0.0;
    for x in [-margin, width + margin] {
        for y in [-margin, height + margin] {
            let [px, py, w] = [0, 1, 2].map(|row| {
                let [a, b, c] = inverse[row];
                a * x + b * y + c
            });
            if w == 0.0 || w * before < 0.0 {
                return None;
            }
            before = w;
            let point = vello::kurbo::Point::new(px / w, py / w);
            seen = Some(match seen {
                Some(seen) => seen.union_pt(point),
                None => vello::kurbo::Rect::from_points(point, point),
            });
        }
    }
    seen.filter(|seen| seen.is_finite())
        .map(|seen| seen.intersect(path))
}

/// Rasterize axis-aligned paths on the root device grid. Integer world
/// translations affect only placement, so the atlas needs the phase alone.
fn path_pixel_grid(world: Matrix, scale: f64) -> Option<Affine> {
    let w = f64::from(world[3][3]);
    if world[0][1] != 0.0
        || world[1][0] != 0.0
        || world[0][3] != 0.0
        || world[1][3] != 0.0
        || w <= 0.0
        || world[0][0] <= 0.0
        || world[1][1] <= 0.0
    {
        return None;
    }
    let scale = scale / w;
    let phase = (
        (f64::from(world[3][0]) * scale).rem_euclid(1.0),
        (f64::from(world[3][1]) * scale).rem_euclid(1.0),
    );
    let grid = Affine::translate(phase)
        * Affine::scale_non_uniform(
            f64::from(world[0][0]) * scale,
            f64::from(world[1][1]) * scale,
        );
    grid.is_finite().then_some(grid)
}

#[cfg(test)]
mod tests {
    use vello::kurbo::Rect as Area;

    use super::*;

    const VIEWPORT: Viewport = Viewport {
        css: vellium_types::Size {
            width: 400.0,
            height: 300.0,
        },
        device: [800, 600],
        scale: 2.0,
        epoch: 0,
    };

    fn turned(scale: f32, x: f32) -> Matrix {
        let (sin, cos) = 0.5_f32.sin_cos();
        [
            [cos * scale, sin * scale, 0.0, 0.0],
            [-sin * scale, cos * scale, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [x, 0.0, 0.0, 1.0],
        ]
    }

    #[test]
    fn a_huge_path_takes_the_pixels_that_show() {
        let huge = Area::new(-1e9, -1e9, 1e9, 1e9);
        for world in [turned(1.0, 9.0), turned(1e6, 9.0), turned(1e-3, 0.0)] {
            let grid = SpriteGrid::new(huge, world, VIEWPORT, 16384).unwrap();
            assert!(grid.cut && !grid.aligned);
            assert!(grid.size.iter().all(|&side| side < 2800), "{:?}", grid.size);
            // Each corner of the window is on it.
            let InversePlane([[a, b, c], [d, e, f], _]) = InversePlane::new(world).unwrap();
            for (x, y) in [(0.0, 0.0), (400.0, 0.0), (0.0, 300.0), (400.0, 300.0)] {
                let at = (a * x + b * y + c, d * x + e * y + f);
                assert!(grid.part().contains(at), "{at:?} in {:?}", grid.part());
            }
        }
        let small = Area::new(0.0, 0.0, 90.0, 50.0);
        let grid = SpriteGrid::new(small, turned(1.2, 9.0), VIEWPORT, 16384).unwrap();
        assert_eq!((grid.size, grid.cut), ([182, 102], false));
    }

    #[test]
    fn paths_share_a_sprite_where_nothing_is_between_them() {
        use vellium_paint::{ItemId, PaintColor, RoundedRect};
        let square = |x: f64, side: f64| PathPaint {
            path: Arc::new(Area::new(x, 0.0, x + side, side).to_path(0.1)),
            fill: None,
            stroke: None,
        };
        let item = |primitive| DisplayItem {
            document: vellium_types::DocumentId::ROOT,
            id: ItemId(vellium_types::fragment::FragmentId(1), 0),
            bounds: Rect::default(),
            properties: Default::default(),
            primitive,
        };
        let solid = Primitive::RoundedRect {
            shape: RoundedRect::new(Rect::default(), Default::default()),
            color: PaintColor::srgb([0.0; 4]),
        };
        let list = [
            item(Primitive::Path(square(0.0, 300.0))),
            item(Primitive::Path(square(20.0, 300.0))),
            // This one is far from the others.
            item(Primitive::Path(square(9000.0, 50.0))),
            item(Primitive::Path(square(0.0, 300.0))),
            item(solid),
            item(Primitive::Path(square(0.0, 300.0))),
        ];
        let jobs: Vec<_> = list
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                let Primitive::Path(path) = &item.primitive else {
                    return None;
                };
                let source = Source::Item(path);
                let bounds = path.path.bounding_box();
                let grid = SpriteGrid::unaligned(bounds, 1.0, 16384)?;
                Some(Job {
                    source,
                    index,
                    grid,
                })
            })
            .collect();
        let piles = piles(&jobs, &list);
        let places: Vec<_> = piles.iter().map(|pile| (pile.first, pile.last)).collect();
        assert_eq!(places, [(0, 1)]);
    }

    #[test]
    fn sprites_get_smaller_until_they_fit() {
        let path = Arc::new(BezPath::new());
        let area = Area::new(0.0, 0.0, 250.0, 250.0);
        for (limit, most) in [(1024, f64::INFINITY), (16384, 1024.0 * 1024.0)] {
            let mut jobs: Vec<_> = (0..40)
                .map(|index| Job {
                    source: Source::Clip(&path, FillRule::NonZero),
                    index,
                    grid: SpriteGrid::unaligned(area, 1.0, 256).unwrap(),
                })
                .collect();
            let places = place_sprites(&mut jobs, limit, most);
            assert_eq!((jobs.len(), places.len()), (40, 40));
            for (job, place) in jobs.iter().zip(&places) {
                assert!(place.max.x <= 1024 && place.max.y <= 1024);
                let part = job.grid.part();
                assert!(part.x0 <= 0.0 && part.x1 >= 250.0, "{part:?}");
            }
        }
    }
}
