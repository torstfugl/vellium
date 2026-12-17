// SPDX-License-Identifier: MIT
//! Draws icons and other small paths on the CPU. Most pages have nothing
//! larger, and then the window needs no Vello renderer.

use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

use rustc_hash::{FxHashMap, FxHasher};
use vellium_paint::{FillRule, PathPaint};
use vello::{
    kurbo::{Affine, BezPath},
    peniko::{Brush, Color, Fill},
};
use vello_cpu::{PaintType, Pixmap, RenderContext, Resources};
use wgpu::util::DeviceExt;

use super::paths::{Source, brush, fill};

const ROW_ALIGNMENT: usize = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize;

/// Larger paths are Vello's.
const MAX_SPRITE_PIXELS: u32 = 256 * 256;
/// A frame with more than this in small paths is Vello's too.
const MAX_FRAME_PIXELS: u32 = 1024 * 1024;

/// Sprites of the last frame, which a scroll or an animation elsewhere on the
/// page draws again.
#[derive(Default)]
pub(super) struct SmallPaths {
    tools: Option<(RenderContext, Resources)>,
    sprites: FxHashMap<Key, Vec<Sprite>>,
    /// This frame's sprites and their atlas positions.
    placed: Vec<Placed>,
    /// The last frame's atlas and what is in it, if that is sprites alone.
    atlas: Option<(wgpu::Texture, Vec<Placed>)>,
    over_budget: bool,
}

#[derive(Debug)]
struct Placed {
    at: [u32; 2],
    size: [u32; 2],
    rgba: Arc<[u8]>,
}

impl PartialEq for Placed {
    fn eq(&self, other: &Self) -> bool {
        self.at == other.at && self.size == other.size && Arc::ptr_eq(&self.rgba, &other.rgba)
    }
}

/// The path's hash, the matrix it is drawn with and the sprite's size.
type Key = (u64, [u64; 6], [u32; 2]);

struct Sprite {
    shape: Shape,
    used: bool,
    rgba: Arc<[u8]>,
}

#[derive(PartialEq)]
enum Shape {
    Clip(Arc<BezPath>, FillRule),
    Item(PathPaint),
}

impl Shape {
    fn new(source: Source<'_>) -> Self {
        match source {
            Source::Clip(path, rule) => Self::Clip(Arc::clone(path), rule),
            Source::Item(item) => Self::Item(item.clone()),
        }
    }

    /// Layout makes a path again when its element moves, so the same icon can
    /// come from another allocation.
    fn path_hash(&self) -> u64 {
        let (Self::Clip(path, _) | Self::Item(PathPaint { path, .. })) = self;
        let mut hash = FxHasher::default();
        for element in path.elements() {
            std::mem::discriminant(element).hash(&mut hash);
            if let Some(end) = element.end_point() {
                [end.x, end.y].map(f64::to_bits).hash(&mut hash);
            }
        }
        hash.finish()
    }

    fn draw(&self, context: &mut RenderContext) {
        match self {
            Self::Clip(path, rule) => {
                context.set_fill_rule(fill(*rule));
                context.set_paint(Color::WHITE);
                context.reset_paint_transform();
                context.fill_path(path);
            }
            Self::Item(item) => {
                if let Some((value, rule)) = &item.fill {
                    set_brush(context, value);
                    context.set_fill_rule(fill(*rule));
                    context.fill_path(&item.path);
                }
                if let Some((value, stroke)) = &item.stroke {
                    set_brush(context, value);
                    context.set_fill_rule(Fill::NonZero);
                    context.set_stroke(stroke.clone());
                    context.stroke_path(&item.path);
                }
            }
        }
    }
}

fn set_brush(context: &mut RenderContext, value: &vellium_paint::PathBrush) {
    let (brush, transform) = brush(value);
    let paint: PaintType = match brush {
        Brush::Solid(color) => color.into(),
        Brush::Gradient(gradient) => gradient.into(),
        Brush::Image(_) => unreachable!("path brushes have no images"),
    };
    context.set_paint(paint);
    context.set_paint_transform(transform.unwrap_or(Affine::IDENTITY));
}

pub(super) fn is_small([width, height]: [u32; 2]) -> bool {
    width.saturating_mul(height) <= MAX_SPRITE_PIXELS && width.max(height) <= u32::from(u16::MAX)
}

impl SmallPaths {
    /// Starts a frame whose paths need sprites of these sizes.
    pub(super) fn begin(&mut self, sizes: impl Iterator<Item = [u32; 2]>) {
        let pixels = sizes
            .filter(|&size| is_small(size))
            .fold(0_u32, |sum, [width, height]| {
                sum.saturating_add(width * height)
            });
        self.over_budget = pixels > MAX_FRAME_PIXELS;
    }

    /// Draws a path for the atlas position `at`. False leaves it to Vello.
    pub(super) fn draw(
        &mut self,
        source: Source<'_>,
        matrix: Affine,
        size: [u32; 2],
        at: [u32; 2],
    ) -> bool {
        if self.over_budget || !is_small(size) {
            return false;
        }
        let shape = Shape::new(source);
        let key = (
            shape.path_hash(),
            matrix.as_coeffs().map(f64::to_bits),
            size,
        );
        let same_place = self.sprites.entry(key).or_default();
        let index = same_place
            .iter()
            .position(|sprite| sprite.shape == shape)
            .unwrap_or_else(|| {
                let tools = self
                    .tools
                    .get_or_insert_with(|| (RenderContext::new(1, 1), Resources::new()));
                same_place.push(Sprite {
                    rgba: rasterize(tools, &shape, matrix, size),
                    shape,
                    used: false,
                });
                same_place.len() - 1
            });
        let sprite = &mut same_place[index];
        sprite.used = true;
        let rgba = Arc::clone(&sprite.rgba);
        self.placed.push(Placed { at, size, rgba });
        true
    }

    /// Ends the frame if the last one left an atlas of this size with the same
    /// sprites in the same places.
    pub(super) fn same_atlas(&mut self, size: wgpu::Extent3d) -> Option<&wgpu::Texture> {
        let (atlas, placed) = self.atlas.as_ref()?;
        if atlas.size() != size || *placed != self.placed {
            return None;
        }
        self.placed.clear();
        self.forget_unused();
        self.atlas.as_ref().map(|(atlas, _)| atlas)
    }

    /// Ends the frame: fills the atlas and forgets what it did not use. The
    /// next frame may take the atlas again if it is `ours` alone.
    pub(super) fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        atlas: wgpu::Texture,
        ours: bool,
    ) {
        let placed = std::mem::take(&mut self.placed);
        if !placed.is_empty() {
            // One buffer for all of them: wgpu gives each texture write a
            // buffer of its own, which takes 64 KiB on Direct3D 12.
            let mut rows = Vec::new();
            for Placed { size, rgba, .. } in &placed {
                for row in rgba.chunks_exact(size[0] as usize * 4) {
                    rows.extend_from_slice(row);
                    rows.resize(rows.len().next_multiple_of(ROW_ALIGNMENT), 0);
                }
            }
            let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("vellium small paths"),
                contents: &rows,
                usage: wgpu::BufferUsages::COPY_SRC,
            });
            let mut encoder = device.create_command_encoder(&Default::default());
            let mut offset = 0;
            for Placed {
                at: [x, y],
                size: [width, height],
                ..
            } in &placed
            {
                let bytes_per_row = (width * 4).next_multiple_of(ROW_ALIGNMENT as u32);
                encoder.copy_buffer_to_texture(
                    wgpu::TexelCopyBufferInfo {
                        buffer: &buffer,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset,
                            bytes_per_row: Some(bytes_per_row),
                            rows_per_image: None,
                        },
                    },
                    wgpu::TexelCopyTextureInfo {
                        origin: wgpu::Origin3d { x: *x, y: *y, z: 0 },
                        ..atlas.as_image_copy()
                    },
                    crate::extent(*width, *height),
                );
                offset += u64::from(bytes_per_row) * u64::from(*height);
            }
            queue.submit([encoder.finish()]);
        }
        self.atlas = ours.then_some((atlas, placed));
        self.forget_unused();
    }

    fn forget_unused(&mut self) {
        self.sprites.retain(|_, same_place| {
            same_place.retain_mut(|sprite| std::mem::take(&mut sprite.used));
            !same_place.is_empty()
        });
    }
}

fn rasterize(
    (context, resources): &mut (RenderContext, Resources),
    shape: &Shape,
    matrix: Affine,
    size: [u32; 2],
) -> Arc<[u8]> {
    let [width, height] = size.map(|side| side as u16);
    context.reset_and_resize(width, height);
    context.set_transform(matrix);
    shape.draw(context);
    context.flush();
    let mut pixmap = Pixmap::new(width, height);
    context.render(&mut pixmap, resources);
    // Vello's atlas has straight alpha as well.
    bytemuck::cast_slice(&pixmap.take_unpremultiplied()).into()
}

#[cfg(test)]
mod tests {
    use vello::kurbo::{Rect, Shape as _};

    use super::*;

    fn square(side: f64) -> Arc<BezPath> {
        Arc::new(Rect::new(1.0, 1.0, 1.0 + side, 1.0 + side).to_path(0.1))
    }

    #[test]
    fn a_small_path_is_drawn_here_and_a_large_one_is_not() {
        let path = square(2.5);
        let source = Source::Clip(&path, FillRule::NonZero);
        let mut paths = SmallPaths::default();
        paths.begin([[5, 5]].into_iter());
        assert!(paths.draw(source, Affine::IDENTITY, [5, 5], [7, 9]));
        assert!(!paths.draw(source, Affine::IDENTITY, [257, 256], [0, 0]));

        let Placed { at, rgba, .. } = &paths.placed[0];
        assert_eq!(*at, [7, 9]);
        let pixel = |x: usize, y: usize| &rgba[(y * 5 + x) * 4..][..4];
        assert_eq!(pixel(0, 0), [0, 0, 0, 0]);
        assert_eq!(pixel(1, 1), [255, 255, 255, 255]);
        // Half covered, with the colour itself undimmed.
        assert_eq!(pixel(3, 1)[..3], [255, 255, 255]);
        assert!(pixel(3, 1)[3].abs_diff(128) <= 2, "{:?}", pixel(3, 1));
    }

    #[test]
    fn a_sprite_is_reused_only_for_the_same_shape_and_matrix() {
        let mut paths = SmallPaths::default();
        let mut draw = |rule, matrix| {
            // Layout makes an equal path again when its element moves.
            let path = square(2.0);
            assert!(paths.draw(Source::Clip(&path, rule), matrix, [4, 4], [0, 0]));
            Arc::clone(&paths.placed.last().unwrap().rgba)
        };
        let first = draw(FillRule::NonZero, Affine::IDENTITY);
        assert!(Arc::ptr_eq(
            &first,
            &draw(FillRule::NonZero, Affine::IDENTITY)
        ));
        assert!(!Arc::ptr_eq(
            &first,
            &draw(FillRule::EvenOdd, Affine::IDENTITY)
        ));
        let moved = draw(FillRule::NonZero, Affine::translate((0.5, 0.0)));
        assert_ne!(first, moved);
    }

    #[test]
    fn a_frame_full_of_paths_goes_to_vello() {
        let path = square(2.0);
        let mut paths = SmallPaths::default();
        paths.begin(std::iter::repeat_n([256, 256], 17));
        let source = Source::Clip(&path, FillRule::NonZero);
        assert!(!paths.draw(source, Affine::IDENTITY, [4, 4], [0, 0]));
    }
}
