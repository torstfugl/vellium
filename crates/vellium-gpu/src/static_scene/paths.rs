// SPDX-License-Identifier: MIT

use std::sync::Arc;

use guillotiere::{SimpleAtlasAllocator, size2};
use vellium_paint::{
    ClipNode, ClipShape, DisplayItem, FillRule, Frame, GradientGeometry, Matrix, PathBrush,
    Primitive, reaches,
};
use vellium_types::{Rect, render::Viewport};
use vello::{
    kurbo::{Affine, BezPath, Shape, Vec2},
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
    Item(&'a vellium_paint::PathPaint),
}

impl Source<'_> {
    pub(super) fn bounds(self) -> vello::kurbo::Rect {
        match self {
            Self::Clip(path, _) => path.bounding_box(),
            Self::Item(item) => item.bounds(),
        }
    }

    fn draw(self, scene: &mut vello::Scene, matrix: Affine) {
        match self {
            Self::Clip(path, rule) => {
                scene.fill(fill(rule), matrix, Color::WHITE, None, path.as_ref())
            }
            Self::Item(item) => {
                if let Some((value, rule)) = &item.fill {
                    let (brush, transform) = brush(value);
                    scene.fill(fill(*rule), matrix, &brush, transform, item.path.as_ref());
                }
                if let Some((value, stroke)) = &item.stroke {
                    let (brush, transform) = brush(value);
                    scene.stroke(stroke, matrix, &brush, transform, item.path.as_ref());
                }
            }
        }
    }
}

pub(super) fn brush(value: &PathBrush) -> (Brush, Option<Affine>) {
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

pub(super) fn fill(rule: FillRule) -> Fill {
    match rule {
        FillRule::NonZero => Fill::NonZero,
        FillRule::EvenOdd => Fill::EvenOdd,
    }
}

struct Job<'a> {
    source: Source<'a>,
    index: usize,
    bounds: vello::kurbo::Rect,
    size: [u32; 2],
    pixel_grid: Affine,
    origin: Vec2,
    aligned: bool,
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
        frame: &Frame,
        viewport: Viewport,
        matrices: &[Matrix],
    ) -> Result<Self, Error> {
        let scale = viewport.scale;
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
        let mut jobs: Vec<_> = clips
            .chain(items)
            .filter_map(|(index, source, space)| {
                let bounds = source.bounds();
                if bounds.width() <= 0.0 || bounds.height() <= 0.0 || !bounds.is_finite() {
                    return None;
                }
                let world = matrices[space as usize];
                if !reaches(to_css(bounds), world, viewport, window) {
                    return None;
                }
                let allowed = limit - 4;
                let mut aligned = None;
                if let Some(grid) = path_pixel_grid(world, scale) {
                    let mut raster = whole_pixels(grid.transform_rect_bbox(bounds));
                    if !is_small(raster.1) {
                        raster = seen_pixels(raster, world, viewport)?;
                    }
                    let [width, height] = raster.1;
                    aligned = (width.max(height) <= allowed).then_some((grid, raster));
                }
                let (pixel_grid, (origin, size)) = aligned.unwrap_or_else(|| {
                    let side = bounds.width().max(bounds.height());
                    let grid = Affine::scale(scale.min(f64::from(allowed) / side));
                    (grid, whole_pixels(grid.transform_rect_bbox(bounds)))
                });
                let bounds = pixel_grid
                    .inverse()
                    .transform_rect_bbox(vello::kurbo::Rect::new(
                        origin.x,
                        origin.y,
                        origin.x + f64::from(size[0]),
                        origin.y + f64::from(size[1]),
                    ));
                Some(Job {
                    source,
                    index,
                    bounds,
                    size,
                    pixel_grid,
                    origin,
                    aligned: aligned.is_some(),
                })
            })
            .collect();
        if jobs.is_empty() {
            *small = SmallPaths::default();
            return Ok(paths);
        }
        jobs.sort_by_key(|job| std::cmp::Reverse(job.size[0].max(job.size[1])));

        let mut side = jobs[0].size[0]
            .max(jobs[0].size[1])
            .max(32)
            .next_power_of_two()
            .min(limit);
        let placements = loop {
            let mut allocator = SimpleAtlasAllocator::new(size2(side as i32, side as i32));
            let placements: Option<Vec<_>> = jobs
                .iter()
                .map(|job| allocator.allocate(size2(job.size[0] as i32, job.size[1] as i32)))
                .collect();
            if let Some(placements) = placements {
                break placements;
            }
            if side == limit {
                return Err("frame paths exceed the Vello atlas extent".into());
            }
            side = (side * 2).min(limit);
        };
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
        let mut scene = vello::Scene::new();
        let mut vello_draws = false;
        small.begin(jobs.iter().map(|job| job.size));
        for (job, placement) in jobs.into_iter().zip(placements) {
            let origin = placement.min;
            let bounds = job.bounds;
            let at = [origin.x as u32, origin.y as u32];
            let local = Affine::translate(-job.origin) * job.pixel_grid;
            if !small.draw(job.source, local, job.size, at)
                && !small.keep_large(job.source, local, job.size, at)
            {
                let atlas = Affine::translate((f64::from(at[0]), f64::from(at[1])));
                job.source.draw(&mut scene, atlas * local);
                vello_draws = true;
            }
            let sprite = Some(Sprite {
                bounds: Rect::new(
                    bounds.x0 as f32,
                    bounds.y0 as f32,
                    bounds.width() as f32,
                    bounds.height() as f32,
                ),
                texels: [at[0], at[1], job.size[0], job.size[1]],
                aligned: job.aligned,
            });
            match job.source {
                Source::Clip(..) => paths.clips[job.index] = sprite,
                Source::Item(..) => paths.items[job.index] = sprite,
            }
        }
        if !vello_draws && let Some(atlas) = small.same_atlas(extent(width, height)) {
            paths.view = atlas.create_view(&Default::default());
            return Ok(paths);
        }
        let atlas = device.create_texture(&wgpu::TextureDescriptor {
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
        });
        paths.view = atlas.create_view(&Default::default());
        if vello_draws {
            if renderer.vello_used().is_none() {
                let _pipelines = crate::StartupSpan::new("vello-paths-pipelines");
                renderer.vello_mut()?;
            }
            renderer.vello_mut()?.render_to_texture(
                device,
                queue,
                &scene,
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

/// The whole pixels around a raster, with one more on each side.
fn whole_pixels(raster: vello::kurbo::Rect) -> (Vec2, [u32; 2]) {
    let origin = Vec2::new(raster.x0.floor() - 1.0, raster.y0.floor() - 1.0);
    let size = [
        (raster.x1.ceil() + 1.0 - origin.x) as u32,
        (raster.y1.ceil() + 1.0 - origin.y) as u32,
    ];
    (origin, size)
}

/// The part of a large raster on the device grid that the viewport shows.
/// KaTeX draws the line of every root thousands of pixels long and clips it.
fn seen_pixels(
    (origin, size): (Vec2, [u32; 2]),
    world: Matrix,
    viewport: Viewport,
) -> Option<(Vec2, [u32; 2])> {
    let scale = viewport.scale / f64::from(world[3][3]);
    let axis = |axis: usize, start: f64| {
        // `path_pixel_grid` leaves out this whole-pixel part of the place.
        let place = (f64::from(world[3][axis]) * scale).floor();
        let low = start.max(-place - 1.0);
        let high =
            (start + f64::from(size[axis])).min(f64::from(viewport.device[axis]) - place + 1.0);
        (high > low).then_some((low, (high - low) as u32))
    };
    let (x, width) = axis(0, origin.x)?;
    let (y, height) = axis(1, origin.y)?;
    Some((Vec2::new(x, y), [width, height]))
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
