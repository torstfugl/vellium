// SPDX-License-Identifier: MIT
//! Draws icons and other small paths on the CPU. Most pages have nothing
//! larger, and then the window needs no Vello renderer. Also keeps what Vello
//! drew of the larger ones.

use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

use rustc_hash::{FxHashMap, FxHasher};
use vellium_paint::{FillRule, PathPaint};
use vello::{
    kurbo::{Affine, BezPath, Rect},
    peniko::{Brush, Fill},
};
use vello_cpu::{PaintType, Pixmap, RenderContext, Resources};
use wgpu::util::DeviceExt;

use super::paths::{Fills, Source};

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
    placed: Placement,
    /// Where this frame's atlas takes Vello's sprites from the last one, with
    /// the place there first.
    copies: Vec<([u32; 2], [u32; 2], [u32; 2])>,
    /// The last frame's atlas and what is in it.
    atlas: Option<(wgpu::Texture, Placement)>,
    /// Where Vello's sprites are in the list of that atlas.
    large: FxHashMap<Key, Vec<usize>>,
    over_budget: bool,
}

#[derive(Default, PartialEq)]
struct Placement {
    small: Vec<Placed>,
    /// Vello's sprites.
    large: Vec<Large>,
}

#[derive(PartialEq)]
struct Large {
    key: Key,
    shape: Shape,
    at: [u32; 2],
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
    Items(Box<[PathPaint]>),
}

impl Shape {
    fn new(source: Source<'_>) -> Self {
        match source {
            Source::Clip(path, rule) => Self::Clip(Arc::clone(path), rule),
            Source::Item(item) => Self::Item(item.clone()),
            Source::Items(items) => Self::Items(items.iter().copied().cloned().collect()),
        }
    }

    fn key(&self, matrix: Affine, size: [u32; 2]) -> Key {
        // Adding zero makes the two zeros one.
        let matrix = matrix.as_coeffs().map(|value| (value + 0.0).to_bits());
        (self.path_hash(), matrix, size)
    }

    /// Layout makes a path again when its element moves, so the same icon can
    /// come from another allocation.
    fn path_hash(&self) -> u64 {
        let mut hash = FxHasher::default();
        let mut add = |path: &BezPath| {
            for element in path.elements() {
                std::mem::discriminant(element).hash(&mut hash);
                if let Some(end) = element.end_point() {
                    [end.x, end.y].map(f64::to_bits).hash(&mut hash);
                }
            }
        };
        match self {
            Self::Clip(path, _) | Self::Item(PathPaint { path, .. }) => add(path),
            Self::Items(items) => items.iter().for_each(|item| add(&item.path)),
        }
        hash.finish()
    }

    fn draw(&self, context: &mut RenderContext, matrix: Affine, size: [u32; 2]) {
        let items: Vec<_>;
        let source = match self {
            Self::Clip(path, rule) => Source::Clip(path, *rule),
            Self::Item(item) => Source::Item(item),
            Self::Items(all) => {
                items = all.iter().collect();
                Source::Items(&items)
            }
        };
        let sprite = Rect::from_origin_size((0.0, 0.0), (f64::from(size[0]), f64::from(size[1])));
        source.parts(matrix, sprite, &mut |part| {
            context.set_transform(part.matrix);
            set_brush(context, part.brush, part.turn);
            match part.draw {
                Fills::Inside(rule) => {
                    context.set_fill_rule(rule);
                    context.fill_path(part.path);
                }
                Fills::Along(stroke) => {
                    context.set_fill_rule(Fill::NonZero);
                    context.set_stroke(stroke.clone());
                    context.stroke_path(part.path);
                }
            }
        });
    }
}

fn set_brush(context: &mut RenderContext, brush: Brush, transform: Option<Affine>) {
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
        // A frame that failed can have left some.
        self.placed = Placement::default();
        self.copies.clear();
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
        let same_place = self.sprites.entry(shape.key(matrix, size)).or_default();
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
        self.placed.small.push(Placed { at, size, rgba });
        true
    }

    /// Takes one of Vello's sprites for the atlas position `at` from the last
    /// frame. False if Vello has to draw it. A path comes out of Vello with
    /// other rounding in another place of the atlas, so one that is drawn anew
    /// would not match its pixels in the scene.
    pub(super) fn keep_large(
        &mut self,
        source: Source<'_>,
        matrix: Affine,
        size: [u32; 2],
        at: [u32; 2],
    ) -> bool {
        let shape = Shape::new(source);
        let key = shape.key(matrix, size);
        let kept = self.atlas.as_ref().and_then(|(_, last)| {
            let mut same_place = self.large.get(&key)?.iter().map(|&at| &last.large[at]);
            same_place
                .find(|sprite| sprite.shape == shape)
                .map(|sprite| sprite.at)
        });
        self.placed.large.push(Large { key, shape, at });
        self.copies.extend(kept.map(|from| (from, at, size)));
        kept.is_some()
    }

    /// Ends the frame if the last one left an atlas of this size with the same
    /// sprites in the same places.
    pub(super) fn same_atlas(&mut self, size: wgpu::Extent3d) -> Option<&wgpu::Texture> {
        let (atlas, placed) = self.atlas.as_ref()?;
        if atlas.size() != size || *placed != self.placed {
            return None;
        }
        self.placed = Placement::default();
        self.copies.clear();
        self.forget_unused();
        self.atlas.as_ref().map(|(atlas, _)| atlas)
    }

    /// Ends the frame: fills the atlas and forgets what it did not use.
    pub(super) fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        atlas: wgpu::Texture,
    ) {
        let placed = std::mem::take(&mut self.placed);
        let copies = std::mem::take(&mut self.copies);
        let mut encoder = device.create_command_encoder(&Default::default());
        if let Some((last, _)) = &self.atlas {
            for (from, to, size) in &copies {
                encoder.copy_texture_to_texture(
                    place(last, *from),
                    place(&atlas, *to),
                    crate::extent(size[0], size[1]),
                );
            }
        }
        if !placed.small.is_empty() {
            // One buffer for all of them: wgpu gives each texture write a
            // buffer of its own, which takes 64 KiB on Direct3D 12.
            let mut rows = Vec::new();
            for Placed { size, rgba, .. } in &placed.small {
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
            let mut offset = 0;
            for Placed {
                at: [x, y],
                size: [width, height],
                ..
            } in &placed.small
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
                    place(&atlas, [*x, *y]),
                    crate::extent(*width, *height),
                );
                offset += u64::from(bytes_per_row) * u64::from(*height);
            }
        }
        if !copies.is_empty() || !placed.small.is_empty() {
            queue.submit([encoder.finish()]);
        }
        self.large.clear();
        for (index, sprite) in placed.large.iter().enumerate() {
            self.large.entry(sprite.key).or_default().push(index);
        }
        self.atlas = Some((atlas, placed));
        self.forget_unused();
    }

    fn forget_unused(&mut self) {
        self.sprites.retain(|_, same_place| {
            same_place.retain_mut(|sprite| std::mem::take(&mut sprite.used));
            !same_place.is_empty()
        });
    }
}

fn place(texture: &wgpu::Texture, [x, y]: [u32; 2]) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo {
        origin: wgpu::Origin3d { x, y, z: 0 },
        ..texture.as_image_copy()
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
    shape.draw(context, matrix, size);
    context.flush();
    let mut pixmap = Pixmap::new(width, height);
    context.render(&mut pixmap, resources);
    // Vello's atlas has straight alpha as well.
    bytemuck::cast_slice(&pixmap.take_unpremultiplied()).into()
}

#[cfg(test)]
mod tests {
    use vello::kurbo::Shape as _;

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

        let Placed { at, rgba, .. } = &paths.placed.small[0];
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
            Arc::clone(&paths.placed.small.last().unwrap().rgba)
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

    /// Nothing but a root, for frames whose items a test puts in by hand.
    struct Page;

    impl vellium_types::fragment::MirrorRead for Page {
        fn document(&self) -> vellium_types::NodeId {
            vellium_types::NodeId::NONE
        }
        fn node(&self, _: vellium_types::NodeId) -> Option<vellium_types::fragment::NodeRead<'_>> {
            None
        }
        fn atom(&self, _: vellium_types::fragment::AtomId) -> Option<&[u16]> {
            None
        }
    }

    /// An edit beside an icon leaves the atlas as it is, and an edit of the
    /// icon does not.
    #[test]
    fn icons_out_of_the_changed_area_are_not_prepared() {
        use vellium_paint::{
            CommittedFrame, DisplayItem, FillRule, ItemId, PaintColor, PathBrush, PathPaint,
            Primitive, RoundedRect,
        };
        use vellium_types::{
            DocumentId, NodeId, Rect, Size, fragment as css, fragment::FragmentId, render,
        };
        if std::env::var("VELLIUM_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let mut gpu = pollster::block_on(crate::StaticRenderer::headless()).unwrap();
        let window = Rect::new(0.0, 0.0, 600.0, 600.0);
        let root = css::Fragment {
            id: FragmentId(1),
            owner: NodeId::new(1, 0).unwrap(),
            kind: css::FragmentKind::Viewport,
            parent: None,
            containing_block: None,
            children: Box::default(),
            border_box: window,
            padding: Default::default(),
            border: Default::default(),
            margin: Default::default(),
            first_baseline: None,
            last_baseline: None,
            scrollable_overflow: window,
            scroll: None,
            sticky: None,
            content: css::FragmentContent::None,
            style: Arc::default(),
        };
        let tree = css::FragmentTree {
            root: root.id,
            caret: None,
            ime_area: None,
            nodes: [(root.id, root)].into(),
            generation: 0,
            scroll_revision: 0,
        };
        let mut draw = |step: u64, width: f32, side: f64| {
            let color = PaintColor::srgb([0.0, 0.0, 1.0, 1.0]);
            let item = |id, bounds, primitive| DisplayItem {
                document: DocumentId::ROOT,
                id: ItemId(FragmentId(id), 0),
                bounds,
                properties: Default::default(),
                primitive,
            };
            let bar = Rect::new(10.0, 10.0, width, 20.0);
            let icon = vello::kurbo::Rect::new(100.0, 100.0, 100.0 + side, 100.0 + side);
            let mut frame =
                vellium_paint::build_frame(&tree, &Page, Default::default(), 1.0).unwrap();
            frame.display_list = Arc::new(vec![
                item(
                    2,
                    bar,
                    Primitive::RoundedRect {
                        shape: RoundedRect::new(bar, Default::default()),
                        color,
                    },
                ),
                item(
                    3,
                    Rect::new(100.0, 100.0, 16.0, 16.0),
                    Primitive::Path(PathPaint {
                        path: Arc::new(icon.to_path(0.1)),
                        fill: Some((PathBrush::Color(color), FillRule::NonZero)),
                        stroke: None,
                    }),
                ),
            ]);
            // An atlas in use is there after the frame.
            gpu.small_paths = SmallPaths::default();
            gpu.render_cached(&CommittedFrame {
                id: render::FrameId(step),
                viewport: render::Viewport {
                    css: Size {
                        width: 600.0,
                        height: 600.0,
                    },
                    device: [600, 600],
                    scale: 1.0,
                    epoch: 1,
                },
                frame,
                publication: None,
                drag_overlay: None,
                debug: None,
            })
            .unwrap();
            assert!(gpu.tile_stats().rasterized > 0);
            gpu.small_paths.atlas.is_some()
        };
        assert!(draw(1, 30.0, 14.0));
        assert!(!draw(2, 40.0, 14.0));
        assert!(draw(3, 40.0, 11.0));
        assert!(!draw(4, 20.0, 11.0));
    }
}
