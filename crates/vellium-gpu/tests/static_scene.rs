// SPDX-License-Identifier: MIT

use std::sync::Arc;

use vellium_gpu::{Error, StaticRenderer, TileStats, Trim};
use vellium_paint::{CommittedFrame, Damage, build_frame, frame_damage};
use vellium_types::{
    NodeId, Point, Rect, Size,
    fragment::{
        ArtValues, AtomId, BackgroundClip, BackgroundImage, BackgroundLayer, BlendMode, BorderSide,
        BorderStyle, Clip, ClipShape, DisplayKind, Edges, FillRule, Filter, Fragment,
        FragmentContent, FragmentId, FragmentKind, FragmentTree, GeometryBox, Gradient,
        GradientGeometry, GradientStop, HueInterpolation, ImageRendering, ImageSize,
        LengthPercentage, MaskCompose, MaskLayer, MirrorRead, Name, NodeKind, NodeRead, Overflow,
        PaintColor, PaintValues, PathCommand, Position2D, PositionKind, PositionedGlyph,
        PositionedRun, RadialExtent, Repeat, ScrollFrame, Shadow, StickyConstraints, SvgGeometry,
        SvgPaint, SvgPath, Transform,
    },
    render::{
        Bitmap, BitmapFormat, FontInstanceId, FrameId, GlyphKey, ImageKey, ResourceKey,
        ResourceMessage, ResourceSender, ResourceSeq, ResourceUpdate, Viewport, resource_channel,
    },
};

const ROOT: FragmentId = FragmentId(1);
const WHITE: [u8; 4] = [255; 4];
const BLACK: [u8; 4] = [0, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];

fn point(x: f32, y: f32) -> Point {
    Point { x, y }
}

fn color(r: f32, g: f32, b: f32) -> PaintColor {
    PaintColor::srgb(r, g, b, 1.0)
}

/// Half covered black text on white and white text on black. Chromium's text
/// gamma and contrast differ on Windows.
const HALF_BLACK: u8 = if cfg!(windows) { 135 } else { 130 };
const HALF_WHITE: u8 = if cfg!(windows) { 186 } else { 143 };

fn solid(background_color: PaintColor) -> PaintValues {
    PaintValues {
        art: ArtValues {
            background_color,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn scale(x: f32, y: f32) -> Transform {
    Transform::Matrix([
        [x, 0.0, 0.0, 0.0],
        [0.0, y, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])
}

fn percent(fraction: f32) -> LengthPercentage {
    LengthPercentage { px: 0.0, fraction }
}

fn length(px: f32) -> LengthPercentage {
    LengthPercentage { px, fraction: 0.0 }
}

fn position(x: f32, y: f32) -> Position2D {
    Position2D {
        x: percent(x),
        y: percent(y),
    }
}

fn gpu() -> Option<StaticRenderer> {
    if std::env::var("VELLIUM_GPU_TESTS").as_deref() != Ok("1") {
        return None;
    }
    let gpu = pollster::block_on(StaticRenderer::headless()).unwrap();
    eprintln!("static renderer adapter: {}", gpu.adapter_name());
    Some(gpu)
}

struct Mirror {
    svg: Option<NodeId>,
}

impl MirrorRead for Mirror {
    fn document(&self) -> NodeId {
        NodeId::new(1, 0).unwrap()
    }
    fn node(&self, id: NodeId) -> Option<NodeRead<'_>> {
        (!id.is_none()).then(|| NodeRead {
            kind: if id == self.document() {
                NodeKind::Document
            } else {
                NodeKind::Element
            },
            links: Default::default(),
            name: (self.svg == Some(id)).then_some(Name {
                local: AtomId(1),
                namespace: Some(AtomId(2)),
                prefix: None,
            }),
            attrs: Vec::new(),
            text: None,
            state: Default::default(),
            own: Default::default(),
            descendants: Default::default(),
            listeners: Default::default(),
        })
    }
    fn atom(&self, id: AtomId) -> Option<&[u16]> {
        static LOCAL: std::sync::LazyLock<Vec<u16>> =
            std::sync::LazyLock::new(|| "svg".encode_utf16().collect());
        static NAMESPACE: std::sync::LazyLock<Vec<u16>> =
            std::sync::LazyLock::new(|| "http://www.w3.org/2000/svg".encode_utf16().collect());
        match id.0 {
            1 => Some(&LOCAL),
            2 => Some(&NAMESPACE),
            _ => None,
        }
    }
}

struct Scene {
    tree: FragmentTree,
    viewport: Viewport,
    mirror: Mirror,
}

impl Scene {
    fn new(device: [u32; 2], scale: f64, style: PaintValues) -> Self {
        let css = Size {
            width: device[0] as f32 / scale as f32,
            height: device[1] as f32 / scale as f32,
        };
        let root = fragment(
            ROOT,
            None,
            Rect::new(0.0, 0.0, css.width, css.height),
            style,
        );
        Self {
            tree: FragmentTree {
                root: ROOT,
                caret: None,
                ime_area: None,
                nodes: [(ROOT, root)].into(),
                generation: 0,
                scroll_revision: 0,
            },
            viewport: Viewport {
                css,
                device,
                scale,
                epoch: 1,
            },
            mirror: Mirror { svg: None },
        }
    }

    fn add(&mut self, parent: FragmentId, rect: Rect, style: PaintValues) -> &mut Fragment {
        let id = FragmentId(self.tree.nodes.len() as u64 + 1);
        let parent_fragment = self.tree.nodes.get_mut(&parent).unwrap();
        let mut children = parent_fragment.children.to_vec();
        children.push(id);
        parent_fragment.children = children.into_boxed_slice();
        self.tree
            .nodes
            .insert(id, fragment(id, Some(parent), rect, style));
        self.tree.nodes.get_mut(&id).unwrap()
    }

    fn commit(&self, prefix: ResourceSeq) -> CommittedFrame {
        CommittedFrame {
            id: FrameId(1),
            viewport: self.viewport,
            frame: build_frame(&self.tree, &self.mirror, prefix, self.viewport.scale).unwrap(),
            publication: None,
            drag_overlay: None,
            debug: None,
        }
    }

    fn render(&self, gpu: &mut StaticRenderer, prefix: ResourceSeq) -> Result<Pixels, Error> {
        gpu.render_rgba(&self.commit(prefix)).map(|data| Pixels {
            width: self.viewport.device[0] as usize,
            data,
        })
    }
}

fn fragment(
    id: FragmentId,
    parent: Option<FragmentId>,
    rect: Rect,
    mut style: PaintValues,
) -> Fragment {
    style.stacking.display = DisplayKind::Block;
    Fragment {
        id,
        owner: NodeId::new(id.0 as u32, 0).unwrap(),
        kind: if id == ROOT {
            FragmentKind::Viewport
        } else {
            FragmentKind::Box
        },
        parent,
        containing_block: parent,
        children: Box::new([]),
        border_box: rect,
        padding: Edges::default(),
        border: Edges::default(),
        margin: Edges::default(),
        first_baseline: None,
        last_baseline: None,
        scrollable_overflow: rect,
        scroll: None,
        sticky: None,
        content: FragmentContent::None,
        style: Arc::new(style),
    }
}

struct Pixels {
    width: usize,
    data: Vec<u8>,
}

impl Pixels {
    fn at(&self, x: usize, y: usize) -> [u8; 4] {
        let at = (x + y * self.width) * 4;
        self.data[at..at + 4].try_into().unwrap()
    }

    fn near(&self, x: usize, y: usize, pixel: [u8; 4], delta: u8) {
        let actual = self.at(x, y);
        assert!(
            actual
                .into_iter()
                .zip(pixel)
                .all(|(a, b)| a.abs_diff(b) <= delta),
            "({x}, {y}) expected {pixel:?}, got {actual:?}"
        );
    }
}

#[test]
fn renders_propagated_canvas_and_box_geometry() {
    let Some(mut gpu) = gpu() else { return };
    let canvas = PaintColor::srgb(0.0, 0.0, 1.0, 0.5);
    let mut viewport = solid(canvas);
    viewport.box_paint.radii = [position(0.5, 0.5); 4];
    let mut scene = Scene::new([73, 43], 1.0, viewport);
    let mut body = solid(canvas);
    body.box_paint.background_propagated = true;
    scene.add(ROOT, Rect::new(3.0, 2.0, 68.0, 39.0), body);
    let mut box_style = solid(color(1.0, 0.0, 0.0));
    box_style.box_paint.radii = [Position2D {
        x: length(6.0),
        y: length(4.0),
    }; 4];
    box_style.box_paint.border.top = BorderSide {
        style: BorderStyle::Double,
        color: color(0.0, 0.0, 0.0),
    };
    box_style.art.box_shadows = Box::new([Shadow {
        offset: point(5.0, 1.0),
        blur: 4.0,
        spread: 1.0,
        color: color(0.0, 0.0, 0.0),
        inset: false,
    }]);
    scene
        .add(ROOT, Rect::new(10.0, 8.0, 34.0, 20.0), box_style)
        .border
        .top = 6.0;
    let rgba = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
    assert_eq!(rgba.data.len(), 73 * 43 * 4);
    rgba.near(0, 0, [127, 127, 255, 255], 1);
    rgba.near(5, 38, [127, 127, 255, 255], 1);
    assert_eq!(rgba.at(25, 18), RED);
    assert_eq!(rgba.at(25, 8), [0, 0, 0, 255]);
    assert_eq!(rgba.at(25, 11), RED);
    assert_eq!(rgba.at(25, 13), [0, 0, 0, 255]);
    assert!(rgba.at(46, 19)[2] < 90);
    assert_eq!(rgba.at(59, 19), rgba.at(0, 0));
}

/// As in Chromium, both lines are whole pixels wide and the gap takes the rest.
#[test]
fn double_borders_have_sharp_lines_at_every_width() {
    let Some(mut gpu) = gpu() else { return };
    for (width, line) in [
        (3, 1),
        (4, 1),
        (5, 2),
        (6, 2),
        (7, 2),
        (8, 3),
        (10, 3),
        (11, 4),
    ] {
        let mut scene = Scene::new([50, 50], 1.0, solid(color(1.0, 1.0, 1.0)));
        let mut style = PaintValues::default();
        let side = BorderSide {
            style: BorderStyle::Double,
            color: color(0.0, 0.0, 0.0),
        };
        style.box_paint.border = Edges {
            top: side,
            right: side,
            bottom: side,
            left: side,
        };
        let all = width as f32;
        scene
            .add(ROOT, Rect::new(5.0, 5.0, 40.0, 40.0), style)
            .border = Edges {
            top: all,
            right: all,
            bottom: all,
            left: all,
        };
        let pixels = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
        for at in 0..width {
            let black = at < line || at >= width - line;
            let expected = if black { [0, 0, 0, 255] } else { WHITE };
            for (x, y) in [(5 + at, 25), (25, 5 + at), (44 - at, 25), (25, 44 - at)] {
                assert_eq!(pixels.at(x, y), expected, "{width} px, {at} px in");
            }
        }
        assert_eq!(pixels.at(5 + width, 25), WHITE);
    }
}

#[test]
fn a_blurred_box_shadow_accounts_for_the_finite_width_and_height() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([30, 20], 1.0, PaintValues::default());
    let mut style = PaintValues::default();
    style.art.box_shadows = Box::new([Shadow {
        offset: point(0.0, 0.0),
        blur: 8.0,
        spread: 0.0,
        color: color(0.0, 0.0, 0.0),
        inset: false,
    }]);
    scene.add(ROOT, Rect::new(10.0, 10.0, 2.0, 2.0), style);
    let rgba = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
    // At this pixel the Gaussian integral over the 2×2 box is about .032.
    // A single-edge falloff would make the shadow much darker.
    rgba.near(8, 10, [247, 247, 247, 255], 2);
    assert_eq!(rgba.at(10, 10), WHITE);
}

#[test]
fn a_spread_shadow_has_square_corners_and_whole_pixels_like_its_box() {
    let Some(mut gpu) = gpu() else { return };
    let black = color(0.0, 0.0, 0.0);
    // Between two pixels, as a centered box can be, both snap to the next.
    for (at, inset) in [(10.0, false), (9.5, false), (9.5, true)] {
        let mut scene = Scene::new([40, 40], 1.0, PaintValues::default());
        let mut style = PaintValues::default();
        style.art.box_shadows = Box::new([Shadow {
            offset: point(0.0, 0.0),
            blur: 0.0,
            spread: 5.0,
            color: black,
            inset,
        }]);
        scene.add(ROOT, Rect::new(at, at, 20.0, 20.0), style);
        let rgba = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
        let ([from, to], [inner, end]) = match inset {
            false => ([5, 34], [10, 29]),
            true => ([10, 29], [15, 24]),
        };
        for (x, y) in [(from, from), (to, from), (from, to), (to, to)] {
            assert_eq!(rgba.at(x, y), BLACK, "{x}, {y} of {at}, {inset}");
        }
        for (x, y) in [(from - 1, 20), (to + 1, 20), (inner, inner), (end, end)] {
            assert_eq!(rgba.at(x, y), WHITE, "{x}, {y} of {at}, {inset}");
        }
    }
}

#[test]
fn resources_carry_atlas_pixels_and_glyph_bearings_across_frames() {
    let Some(mut gpu) = gpu() else { return };
    let (sender, receiver) = resource_channel();
    let image = ImageKey(8);
    let glyph = GlyphKey::for_position(FontInstanceId(4), 11, point(12.25, 8.0), 2.0);
    let color_glyph = GlyphKey {
        glyph_id: 12,
        ..glyph
    };
    let empty_glyph = GlyphKey {
        glyph_id: 13,
        ..glyph
    };
    let bitmap = Bitmap {
        size: [2, 2],
        stride: 12,
        format: BitmapFormat::Rgba8SrgbPremultiplied,
        pixels: [
            255, 0, 0, 255, 0, 255, 0, 255, 17, 17, 17, 17, 0, 0, 255, 255, 0, 0, 0, 0,
        ]
        .into(),
    };
    let before = sender
        .send(ResourceUpdate::PutImage { key: image, bitmap })
        .unwrap();
    let coverage = Bitmap {
        size: [3, 2],
        stride: 5,
        format: BitmapFormat::R8Coverage,
        pixels: [255, 128, 255, 17, 17, 255, 255, 255].into(),
    };
    let color_bitmap = Bitmap {
        size: [2, 2],
        stride: 8,
        format: BitmapFormat::Rgba8SrgbPremultiplied,
        pixels: [0, 128, 0, 128].repeat(4).into(),
    };
    sender
        .send(ResourceUpdate::PutGlyph {
            key: glyph,
            bitmap: coverage.clone(),
            bearing: [1, 2],
            enlarged: 1.0,
        })
        .unwrap();
    sender
        .send(ResourceUpdate::PutGlyph {
            key: color_glyph,
            bitmap: color_bitmap,
            bearing: [0, 2],
            enlarged: 1.0,
        })
        .unwrap();
    let before_free = sender
        .send(ResourceUpdate::PutGlyph {
            key: empty_glyph,
            bitmap: Bitmap {
                size: [0, 0],
                stride: 0,
                pixels: Arc::new([]),
                ..coverage
            },
            bearing: [0, 0],
            enlarged: 1.0,
        })
        .unwrap();
    let mut scene = Scene::new([73, 33], 2.0, PaintValues::default());
    scene
        .add(ROOT, Rect::new(1.0, 1.0, 8.0, 8.0), PaintValues::default())
        .content = FragmentContent::Image {
        key: image,
        intrinsic_size: Size {
            width: 2.0,
            height: 2.0,
        },
    };
    let style = PaintValues::default();
    let run = scene.add(ROOT, Rect::new(10.0, 3.0, 15.0, 10.0), style);
    run.kind = FragmentKind::Text;
    run.content = FragmentContent::Text(Box::new([PositionedRun {
        outlines: None,
        filled: false,
        font: glyph.font,
        scale: 1.0,
        baseline: 8.0,
        bidi_level: 0,
        source_ranges: Default::default(),
        decoration_spans: Box::new([]),
        glyphs: [11, 12, 13]
            .into_iter()
            .enumerate()
            .map(|(i, glyph_id)| PositionedGlyph {
                glyph_id,
                position: point(12.25 + i as f32 * 4.0, 8.0),
                cluster: 0,
            })
            .collect(),
    }]));
    assert!(scene.render(&mut gpu, before).is_err());
    let freed = sender
        .send(ResourceUpdate::Free {
            key: ResourceKey::Image(image),
        })
        .unwrap();
    assert_eq!(gpu.drain_resources(&receiver).unwrap(), freed);
    let rgba = scene.render(&mut gpu, before_free).unwrap();
    assert_eq!(rgba.at(3, 3), RED);
    assert_eq!(rgba.at(3, 16), BLUE);
    assert_eq!(rgba.at(16, 16), WHITE);
    assert_eq!(rgba.at(25, 14), [0, 0, 0, 255]);
    rgba.near(26, 14, [HALF_BLACK, HALF_BLACK, HALF_BLACK, 255], 1);
    rgba.near(32, 14, [127, 255, 127, 255], 1);
    assert!(scene.render(&mut gpu, freed).is_err());
    gpu.retire_resources(freed).unwrap();
    assert!(scene.render(&mut gpu, before_free).is_err());
    assert!(
        gpu.apply_resources([ResourceMessage {
            document: vellium_types::DocumentId::ROOT,
            seq: ResourceSeq(freed.0 + 2),
            update: ResourceUpdate::Free {
                key: ResourceKey::Glyph(glyph)
            }
        }])
        .is_err()
    );
    assert_eq!(gpu.applied_resources(), freed);
}

fn solid_bitmap(size: [u32; 2], pixel: [u8; 4]) -> Bitmap {
    Bitmap {
        size,
        stride: size[0] * 4,
        format: BitmapFormat::Rgba8SrgbPremultiplied,
        pixels: pixel.repeat((size[0] * size[1]) as usize).into(),
    }
}

fn image_scene(key: ImageKey, side: f32) -> Scene {
    let mut scene = Scene::new([20, 20], 1.0, PaintValues::default());
    scene
        .add(
            ROOT,
            Rect::new(0.0, 0.0, side, side),
            PaintValues::default(),
        )
        .content = FragmentContent::Image {
        key,
        intrinsic_size: Size {
            width: side,
            height: side,
        },
    };
    scene
}

#[test]
fn freed_images_retire_without_disturbing_frames_at_older_prefixes_or_later_uploads() {
    let Some(mut gpu) = gpu() else { return };
    let (sender, receiver) = resource_channel();
    // A small image lives in a shared atlas page; one over 512 pixels gets
    // its own texture.
    let small = ImageKey(1);
    let large = ImageKey(2);
    sender
        .send(ResourceUpdate::PutImage {
            key: small,
            bitmap: solid_bitmap([4, 4], [255, 0, 0, 255]),
        })
        .unwrap();
    let put = sender
        .send(ResourceUpdate::PutImage {
            key: large,
            bitmap: solid_bitmap([600, 2], [0, 0, 255, 255]),
        })
        .unwrap();
    assert_eq!(gpu.drain_resources(&receiver).unwrap(), put);
    let small_scene = image_scene(small, 4.0);
    let large_scene = image_scene(large, 4.0);
    assert_eq!(small_scene.render(&mut gpu, put).unwrap().at(1, 1), RED);
    assert_eq!(large_scene.render(&mut gpu, put).unwrap().at(1, 1), BLUE);

    sender
        .send(ResourceUpdate::Free {
            key: ResourceKey::Image(small),
        })
        .unwrap();
    let freed = sender
        .send(ResourceUpdate::Free {
            key: ResourceKey::Image(large),
        })
        .unwrap();
    assert_eq!(gpu.drain_resources(&receiver).unwrap(), freed);
    // Frames at the earlier prefix still draw both; the newer one does not.
    assert_eq!(small_scene.render(&mut gpu, put).unwrap().at(1, 1), RED);
    assert_eq!(large_scene.render(&mut gpu, put).unwrap().at(1, 1), BLUE);
    assert!(small_scene.render(&mut gpu, freed).is_err());
    assert!(large_scene.render(&mut gpu, freed).is_err());

    // Retiring waits only for the last submitted frame, and the atlas slot
    // it releases is reusable by an image that arrives afterwards.
    gpu.retire_resources(freed).unwrap();
    let replacement = ImageKey(3);
    let uploaded = sender
        .send(ResourceUpdate::PutImage {
            key: replacement,
            bitmap: solid_bitmap([4, 4], [0, 255, 0, 255]),
        })
        .unwrap();
    assert_eq!(gpu.drain_resources(&receiver).unwrap(), uploaded);
    assert_eq!(
        image_scene(replacement, 4.0)
            .render(&mut gpu, uploaded)
            .unwrap()
            .at(1, 1),
        GREEN
    );

    // Freeing is strict: a second free of the same key, or of one never put,
    // fails instead of being ignored.
    for key in [small, ImageKey(99)] {
        let seq = ResourceSeq(gpu.applied_resources().0 + 1);
        assert!(
            gpu.apply_resources([ResourceMessage {
                document: vellium_types::DocumentId::ROOT,
                seq,
                update: ResourceUpdate::Free {
                    key: ResourceKey::Image(key)
                },
            }])
            .is_err()
        );
    }
}

#[test]
fn large_and_small_uploads_in_one_batch_read_back_intact() {
    let Some(mut gpu) = gpu() else { return };
    let (sender, receiver) = resource_channel();
    // 640×480 is 1.2 MiB staged, over the staging belt's chunk, so it takes
    // the direct path; the 4×4 image takes the belt into an atlas page. The
    // large one has a padded stride and a distinct pixel per row start.
    let large = ImageKey(1);
    let small = ImageKey(2);
    let (width, height, stride) = (640u32, 480u32, 640 * 4 + 16);
    let mut pixels = vec![0u8; (stride * height) as usize];
    for y in 0..height {
        for x in 0..width {
            let at = (y * stride + x * 4) as usize;
            let tint = if x < 320 { [255, 0, 0] } else { [0, 0, 255] };
            pixels[at..at + 4].copy_from_slice(&[tint[0], tint[1], tint[2], 255]);
        }
    }
    sender
        .send(ResourceUpdate::PutImage {
            key: small,
            bitmap: solid_bitmap([4, 4], [0, 255, 0, 255]),
        })
        .unwrap();
    let put = sender
        .send(ResourceUpdate::PutImage {
            key: large,
            bitmap: Bitmap {
                size: [width, height],
                stride,
                format: BitmapFormat::Rgba8SrgbPremultiplied,
                pixels: pixels.into(),
            },
        })
        .unwrap();
    assert_eq!(gpu.drain_resources(&receiver).unwrap(), put);
    assert_eq!(
        image_scene(small, 4.0)
            .render(&mut gpu, put)
            .unwrap()
            .at(1, 1),
        GREEN
    );
    // Drawn at its own size into a 20×20 box, the image's halves are red and
    // blue; the 1.2 MiB base level took the direct path and the smaller
    // levels the belt.
    let mut scene = Scene::new([20, 20], 1.0, PaintValues::default());
    scene
        .add(
            ROOT,
            Rect::new(0.0, 0.0, 20.0, 20.0),
            PaintValues::default(),
        )
        .content = FragmentContent::Image {
        key: large,
        intrinsic_size: Size {
            width: 640.0,
            height: 480.0,
        },
    };
    let rgba = scene.render(&mut gpu, put).unwrap();
    rgba.near(3, 10, RED, 8);
    rgba.near(16, 10, BLUE, 8);
}

#[test]
fn glyph_coverage_correction_depends_on_text_color() {
    let Some(mut gpu) = gpu() else { return };
    let black = color(0.0, 0.0, 0.0);
    let white = color(1.0, 1.0, 1.0);
    let mut scene = Scene::new([12, 4], 1.0, PaintValues::default());
    scene.add(ROOT, Rect::new(6.0, 0.0, 6.0, 4.0), solid(black));
    let font = FontInstanceId(1);
    for (x, ink) in [(1.0, black), (7.0, white)] {
        let mut style = PaintValues::default();
        style.art.color = ink;
        let fragment = scene.add(ROOT, Rect::new(x, 1.0, 3.0, 1.0), style);
        fragment.kind = FragmentKind::Text;
        fragment.content = FragmentContent::Text(Box::new([PositionedRun {
            outlines: None,
            filled: false,
            font,
            scale: 1.0,
            baseline: 2.0,
            bidi_level: 0,
            source_ranges: Default::default(),
            decoration_spans: Box::new([]),
            glyphs: Box::new([PositionedGlyph {
                glyph_id: 1,
                position: point(x, 2.0),
                cluster: 0,
            }]),
        }]));
    }
    let (sender, receiver) = resource_channel();
    let prefix = sender
        .send(ResourceUpdate::PutGlyph {
            key: GlyphKey::for_position(font, 1, point(1.0, 2.0), 1.0),
            bitmap: Bitmap {
                size: [3, 1],
                stride: 3,
                format: BitmapFormat::R8Coverage,
                pixels: [0, 128, 255].into(),
            },
            bearing: [0, 1],
            enlarged: 1.0,
        })
        .unwrap();
    gpu.drain_resources(&receiver).unwrap();
    let rgba = scene.render(&mut gpu, prefix).unwrap();
    let black = [0, 0, 0, 255];
    assert_eq!(rgba.at(1, 1), WHITE);
    rgba.near(2, 1, [HALF_BLACK, HALF_BLACK, HALF_BLACK, 255], 1);
    assert_eq!(rgba.at(3, 1), black);
    assert_eq!(rgba.at(7, 1), black);
    rgba.near(8, 1, [HALF_WHITE, HALF_WHITE, HALF_WHITE, 255], 1);
    assert_eq!(rgba.at(9, 1), WHITE);
}

#[test]
fn glyphs_and_pattern_tiles_stay_on_whole_pixels_in_a_moved_space() {
    let Some(mut gpu) = gpu() else { return };
    let black = color(0.0, 0.0, 0.0);
    let font = FontInstanceId(1);
    let offset_by = |x, y| Position2D {
        x: length(x),
        y: length(y),
    };
    let dot = |at: f32, color| GradientStop::Color {
        position: Some(vellium_types::fragment::StopPosition::Length(length(at))),
        color,
    };
    let (sender, receiver) = resource_channel();
    let prefix = sender
        .send(ResourceUpdate::PutGlyph {
            key: GlyphKey::for_position(font, 1, point(1.0, 2.0), 1.0),
            bitmap: Bitmap {
                size: [3, 2],
                stride: 3,
                format: BitmapFormat::R8Coverage,
                pixels: [255; 6].into(),
            },
            bearing: [0, 2],
            enlarged: 1.0,
        })
        .unwrap();
    gpu.drain_resources(&receiver).unwrap();
    let mut render = |offset: f32, tile: f32| {
        let mut scene = Scene::new([20, 10], 1.0, PaintValues::default());
        let mut moved = PaintValues::default();
        moved.art.color = black;
        moved.properties.transform = Box::new([Transform::Translate {
            xy: offset_by(offset, offset),
            z: 0.0,
        }]);
        let fragment = scene.add(ROOT, Rect::new(1.0, 0.0, 3.0, 2.0), moved);
        fragment.kind = FragmentKind::Text;
        fragment.content = FragmentContent::Text(Box::new([PositionedRun {
            outlines: None,
            filled: false,
            font,
            scale: 1.0,
            baseline: 2.0,
            bidi_level: 0,
            source_ranges: Default::default(),
            decoration_spans: Box::new([]),
            glyphs: Box::new([PositionedGlyph {
                glyph_id: 1,
                position: point(1.0, 2.0),
                cluster: 0,
            }]),
        }]));
        let mut dots = gradient(GradientGeometry::LinearTo {
            horizontal: 1,
            vertical: 0,
        });
        let layer = &mut dots.box_paint.backgrounds[0];
        layer.size = ImageSize::Explicit([Some(length(5.0)); 2]);
        layer.position = offset_by(tile, 0.0);
        if let BackgroundImage::Gradient(value) = &mut layer.image {
            Arc::get_mut(value).unwrap().stops = Box::new([
                dot(0.0, black),
                dot(2.0, black),
                dot(2.0, PaintColor::srgb(0.0, 0.0, 0.0, 0.0)),
                dot(5.0, PaintColor::srgb(0.0, 0.0, 0.0, 0.0)),
            ]);
        }
        scene.add(ROOT, Rect::new(0.0, 5.0, 20.0, 5.0), dots);
        scene.render(&mut gpu, prefix).unwrap().data
    };
    assert_eq!(render(1.5, 1.5), render(2.0, 2.0));
    assert_eq!(render(1.4, 1.4), render(1.0, 1.0));
}

fn stops() -> Box<[GradientStop]> {
    Box::new([
        GradientStop::Color {
            position: None,
            color: color(1.0, 0.0, 0.0),
        },
        GradientStop::Color {
            position: None,
            color: color(0.0, 0.0, 1.0),
        },
    ])
}

fn gradient(shape: GradientGeometry) -> PaintValues {
    let mut style = PaintValues::default();
    style.box_paint.backgrounds = Box::new([BackgroundLayer {
        attachment: Default::default(),
        blend: Default::default(),
        origin: GeometryBox::Border,
        clip: BackgroundClip::Border,
        size: ImageSize::Explicit([None; 2]),
        position: position(0.0, 0.0),
        repeat: [Repeat::Repeat; 2],
        image: BackgroundImage::Gradient(Arc::new(Gradient {
            geometry: shape,
            space: vellium_types::fragment::ColorSpace::Srgb,
            hue: HueInterpolation::Shorter,
            stops: stops(),
            repeating: false,
        })),
    }]);
    style
}

#[test]
fn a_gradient_does_not_start_again_at_the_end_of_its_box() {
    let Some(mut gpu) = gpu() else { return };
    let stop = |color| GradientStop::Color {
        position: None,
        color,
    };
    for turned_by in [0.0, 0.2] {
        for (x, width) in [(10.0, 40.5), (10.4, 40.3), (10.6, 39.7), (10.0, 40.0)] {
            let mut style = gradient(GradientGeometry::Linear {
                angle_radians: std::f32::consts::FRAC_PI_2,
            });
            let BackgroundImage::Gradient(image) = &mut style.box_paint.backgrounds[0].image else {
                unreachable!()
            };
            Arc::make_mut(image).stops =
                Box::new([color(0.0, 0.0, 0.0), color(1.0, 1.0, 1.0)].map(stop));
            if turned_by != 0.0 {
                style.properties.transform = Box::new([turned(turned_by)]);
            }
            let mut scene = Scene::new([64, 64], 1.0, PaintValues::default());
            scene.add(ROOT, Rect::new(x, 20.0, width, 20.0), style);
            let pixels = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
            // Its light end has nothing dark in it or right after it.
            let end = if turned_by == 0.0 { 46 } else { 58 };
            for y in 0..64 {
                for x in end..64 {
                    let [light, ..] = pixels.at(x, y);
                    assert!(light > 200, "{light} at ({x}, {y}) of a box {width} wide");
                }
            }
        }
    }
}

#[test]
fn takes_the_color_after_a_hard_stop_at_a_pixel_center() {
    let Some(mut gpu) = gpu() else { return };
    // Monaco's diff editor fill: 8px tiles of -45deg stripes whose hard
    // stops fall exactly on pixel centers, where x + y is constant.
    let gray = color(0.8, 0.8, 0.8);
    let clear = PaintColor::srgb(0.0, 0.0, 0.0, 0.0);
    let stop = |fraction: f32, color| GradientStop::Color {
        position: Some(vellium_types::fragment::StopPosition::Length(percent(
            fraction,
        ))),
        color,
    };
    let mut style = PaintValues::default();
    style.box_paint.backgrounds = Box::new([BackgroundLayer {
        attachment: Default::default(),
        blend: Default::default(),
        origin: GeometryBox::Border,
        clip: BackgroundClip::Border,
        size: ImageSize::Explicit([Some(length(8.0)); 2]),
        position: position(0.0, 0.0),
        repeat: [Repeat::Repeat; 2],
        image: BackgroundImage::Gradient(Arc::new(Gradient {
            geometry: GradientGeometry::Linear {
                angle_radians: -std::f32::consts::FRAC_PI_4,
            },
            space: vellium_types::fragment::ColorSpace::Srgb,
            hue: HueInterpolation::Shorter,
            stops: Box::new([
                stop(0.125, gray),
                stop(0.125, clear),
                stop(0.5, clear),
                stop(0.5, gray),
                stop(0.625, gray),
                stop(0.625, clear),
                stop(1.0, clear),
            ]),
            repeating: false,
        })),
    }]);
    let mut scene = Scene::new([16, 16], 1.0, PaintValues::default());
    scene.add(ROOT, Rect::new(0.0, 0.0, 16.0, 16.0), style);
    let frame = scene.commit(ResourceSeq(0));
    let rgba = Pixels {
        width: 16,
        data: gpu.render_rgba(&frame).unwrap(),
    };
    let gray = [204, 204, 204, 255];
    // Within a tile the gradient runs from 0 at the bottom right to 1 at the
    // top left, so a pixel's center sits at (15 - x - y) / 16.
    for (x, y, expected) in [
        (3, 4, gray),   // 8/16: on the stop that starts the second stripe
        (2, 4, gray),   // 9/16
        (1, 4, WHITE),  // 10/16: on the stop that ends it
        (7, 6, WHITE),  // 2/16: on the stop that ends the first stripe
        (7, 7, gray),   // 1/16: before the first stop
        (11, 12, gray), // the next tile's 8/16
    ] {
        assert_eq!(rgba.at(x, y), expected, "pixel ({x}, {y})");
    }
}

fn rectangle(x: f32, y: f32, w: f32, h: f32) -> [PathCommand; 5] {
    [
        PathCommand::Move(point(x, y)),
        PathCommand::Line(point(x + w, y)),
        PathCommand::Line(point(x + w, y + h)),
        PathCommand::Line(point(x, y + h)),
        PathCommand::Close,
    ]
}

#[test]
fn only_the_part_of_a_path_in_the_viewport_takes_memory() {
    let Some(mut gpu) = gpu() else { return };
    // A fallback adapter starts with one, as a check that it works.
    gpu.release_vello();
    let mut draw = |origin: f32, width: f32| {
        let mut scene = Scene::new([64, 40], 1.0, PaintValues::default());
        let mut add = |rect: Rect, fill| {
            let mut style = PaintValues::default();
            style.properties.transform = Box::new([scale(1.0, 1.0)]);
            let local = Rect::new(0.0, 0.0, rect.size.width, rect.size.height);
            let svg = scene.add(ROOT, rect, style);
            svg.kind = FragmentKind::Replaced;
            svg.content = svg_rect(local, fill);
        };
        add(Rect::new(origin, 4.5, width, 20.0), color(0.0, 0.0, 1.0));
        add(Rect::new(0.0, 500.0, 1000.0, 1000.0), color(1.0, 0.0, 0.0));
        let pixels = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
        assert!(!gpu.has_vello());
        pixels
    };
    // Long enough to pass any sprite limit, with both ends out of sight.
    let long = draw(-3000.25, 9000.0);
    let short = draw(-10.25, 100.0);
    assert_eq!(long.at(32, 14), BLUE);
    assert_eq!(long.at(32, 30), WHITE);
    for y in 0..40 {
        for x in 0..64 {
            assert_eq!(long.at(x, y), short.at(x, y), "{x} {y}");
        }
    }
    // A frame with the same paths takes the last one's atlas.
    assert!(draw(-10.25, 100.0).data == short.data);
    // An end in sight stays where it is, at the same fraction of a pixel.
    let ends = draw(20.25, 9000.0);
    assert_eq!(ends.at(19, 14), WHITE);
    ends.near(20, 14, [64, 64, 255, 255], 2);
    assert_eq!(ends.at(21, 14), BLUE);
    assert_eq!(ends.at(63, 14), BLUE);
}

#[test]
fn renders_all_gradient_geometries_and_vello_paths_through_nested_clips() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([111, 65], 1.0, PaintValues::default());
    scene.add(
        ROOT,
        Rect::new(2.0, 2.0, 30.0, 30.0),
        gradient(GradientGeometry::LinearTo {
            horizontal: 1,
            vertical: 0,
        }),
    );
    scene.add(
        ROOT,
        Rect::new(35.0, 2.0, 30.0, 30.0),
        gradient(GradientGeometry::Radial {
            center: position(0.5, 0.5),
            extent: RadialExtent::ClosestSide,
            circle: true,
        }),
    );
    scene.add(
        ROOT,
        Rect::new(68.0, 2.0, 30.0, 30.0),
        gradient(GradientGeometry::Conic {
            center: position(0.5, 0.5),
            from_radians: 0.0,
        }),
    );
    let mut outer = PaintValues::default();
    outer.properties.clip = Some(Clip {
        reference_box: GeometryBox::Border,
        shape: ClipShape::Inset {
            edges: Edges {
                left: length(2.0),
                right: length(4.0),
                ..Default::default()
            },
            radii: [Position2D {
                x: length(5.0),
                y: length(3.0),
            }; 4],
        },
    });
    let parent = scene.add(ROOT, Rect::new(4.0, 35.0, 32.0, 25.0), outer).id;
    let mut inner = PaintValues::default();
    inner.properties.transform = Box::new([scale(1.0, 1.0)]);
    let hole: Vec<_> = rectangle(0.0, 0.0, 30.0, 23.0)
        .into_iter()
        .chain(rectangle(7.0, 6.0, 16.0, 10.0))
        .collect();
    inner.properties.clip = Some(Clip {
        reference_box: GeometryBox::Border,
        shape: ClipShape::Path {
            commands: hole.into(),
            fill_rule: FillRule::EvenOdd,
        },
    });
    let svg = scene.add(parent, Rect::new(4.0, 35.0, 30.0, 23.0), inner);
    svg.kind = FragmentKind::Replaced;
    svg.content = FragmentContent::Svg(Arc::new(SvgGeometry {
        pictures: Box::default(),
        paths: Box::new([SvgPath {
            commands: rectangle(0.0, 0.0, 30.0, 23.0).into(),
            fill: Some(SvgPaint::Color(color(0.0, 0.0, 1.0))),
            fill_rule: FillRule::NonZero,
            stroke: None,
            clips: Box::default(),
            transform: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }]),
    }));
    let rgba = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
    rgba.near(17, 17, [123, 0, 132, 255], 2);
    rgba.near(49, 16, [243, 0, 12, 255], 3);
    assert!(rgba.at(86, 7)[0] > rgba.at(80, 7)[0]);
    assert_eq!(rgba.at(7, 46), BLUE);
    assert_eq!(rgba.at(19, 46), WHITE);
    assert_eq!(rgba.at(5, 46), WHITE);
    assert_eq!(rgba.at(33, 46), WHITE);
}

#[test]
fn conic_gradients_have_no_seam_when_their_center_is_a_pixel_center() {
    let Some(mut gpu) = gpu() else { return };
    // A 31px box puts the center at (15.5, 15.5), the center of pixel (15, 15),
    // so the pixels level with it and below it sit exactly on the axes, where
    // the shader once drew the color from the opposite side.
    let mut scene = Scene::new([31, 31], 1.0, PaintValues::default());
    scene.add(
        ROOT,
        Rect::new(0.0, 0.0, 31.0, 31.0),
        gradient(GradientGeometry::Conic {
            center: position(0.5, 0.5),
            from_radians: 0.0,
        }),
    );
    let rgba = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
    let between = |x: usize, y: usize, [a, b]: [(usize, usize); 2]| {
        let (a, b) = (rgba.at(a.0, a.1), rgba.at(b.0, b.1));
        let mean: [u8; 4] =
            std::array::from_fn(|i| ((u16::from(a[i]) + u16::from(b[i])) / 2) as u8);
        rgba.near(x, y, mean, 6);
    };
    // Right (90 degrees) and left (270 degrees) of the center, on its row.
    for x in [20, 25, 30] {
        between(x, 15, [(x, 14), (x, 16)]);
    }
    for x in [0, 5, 10] {
        between(x, 15, [(x, 14), (x, 16)]);
    }
    // Below the center (180 degrees), on its column.
    for y in [20, 25, 30] {
        between(15, y, [(14, y), (16, y)]);
    }
    // A quarter of the way from red to blue on the right, three quarters on the left.
    rgba.near(30, 15, [191, 0, 64, 255], 12);
    rgba.near(0, 15, [64, 0, 191, 255], 12);
}

fn svg_rect(rect: Rect, fill: PaintColor) -> FragmentContent {
    FragmentContent::Svg(Arc::new(SvgGeometry {
        pictures: Box::default(),
        paths: Box::new([SvgPath {
            commands: rectangle(
                rect.origin.x,
                rect.origin.y,
                rect.size.width,
                rect.size.height,
            )
            .into(),
            fill: Some(SvgPaint::Color(fill)),
            fill_rule: FillRule::NonZero,
            stroke: None,
            clips: Box::default(),
            transform: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
        }]),
    }))
}

#[test]
fn snaps_inline_svg_paint_origin_in_css_pixels_without_moving_hits() {
    let Some(mut gpu) = gpu() else { return };
    for scale in [1, 2] {
        let mut scene = Scene::new(
            [30 * scale, 20 * scale],
            f64::from(scale),
            PaintValues::default(),
        );
        let svg = scene.add(ROOT, Rect::new(10.5, 4.5, 8.0, 9.0), PaintValues::default());
        svg.kind = FragmentKind::Replaced;
        svg.padding.left = 1.0;
        svg.content = svg_rect(Rect::new(0.0, 0.0, 6.0, 8.0), color(0.0, 0.0, 1.0));
        let owner = svg.owner;
        scene.mirror.svg = Some(owner);

        let hit = vellium_paint::HitSnapshot::new(&scene.commit(ResourceSeq(0)));
        assert_eq!(
            vellium_paint::hit_test(&hit, point(10.75, 4.75))
                .unwrap()
                .target,
            owner
        );
        let pixels = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
        let scale = scale as usize;
        assert_eq!(pixels.at(12 * scale - 1, 7 * scale), WHITE);
        assert_eq!(pixels.at(12 * scale, 7 * scale), BLUE);
        assert_eq!(pixels.at(14 * scale, 5 * scale - 1), WHITE);
        assert_eq!(pixels.at(14 * scale, 5 * scale), BLUE);
    }
}

#[test]
fn rasterizes_fractionally_translated_svg_on_the_device_grid() {
    let Some(mut gpu) = gpu() else { return };
    let render = |gpu: &mut StaticRenderer, offset, x| {
        let mut scene = Scene::new([30, 20], 1.0, PaintValues::default());
        let mut style = PaintValues::default();
        if offset != 0.0 {
            style.properties.transform = Box::new([Transform::Translate {
                xy: Position2D {
                    x: length(offset),
                    y: length(0.0),
                },
                z: 0.0,
            }]);
        }
        let svg = scene.add(ROOT, Rect::new(10.0, 4.0, 2.0, 10.0), style);
        svg.kind = FragmentKind::Replaced;
        svg.content = svg_rect(Rect::new(x, 0.0, 0.5, 8.0), color(0.0, 0.0, 0.0));
        scene.mirror.svg = Some(svg.owner);
        scene.render(gpu, ResourceSeq(0)).unwrap()
    };
    let translated = render(&mut gpu, 0.75, 0.0);
    let positioned = render(&mut gpu, 0.0, 0.75);
    assert_eq!(translated.data, positioned.data);
    assert_ne!(translated.at(10, 7), WHITE);
    assert_ne!(translated.at(11, 7), WHITE);
    assert_eq!(translated.at(9, 7), WHITE);
    assert_eq!(translated.at(12, 7), WHITE);
}

#[test]
fn isolates_effect_subtrees_and_applies_filters_and_blend_in_order() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([97, 49], 1.0, PaintValues::default());
    let mut group = PaintValues::default();
    group.properties.opacity = 0.5;
    let parent = scene.add(ROOT, Rect::new(0.0, 0.0, 25.0, 22.0), group).id;
    scene.add(
        parent,
        Rect::new(1.0, 2.0, 14.0, 12.0),
        solid(color(1.0, 0.0, 0.0)),
    );
    scene.add(
        parent,
        Rect::new(9.0, 2.0, 14.0, 12.0),
        solid(color(1.0, 0.0, 0.0)),
    );
    let mut filter = solid(color(1.0, 0.0, 0.0));
    filter.properties.filters = Box::new([
        Filter::Invert(1.0),
        Filter::HueRotate(std::f32::consts::FRAC_PI_2),
    ]);
    scene.add(ROOT, Rect::new(28.0, 2.0, 20.0, 12.0), filter);

    scene.add(
        ROOT,
        Rect::new(55.0, 2.0, 18.0, 16.0),
        solid(color(1.0, 0.5, 0.0)),
    );
    let mut blend = solid(color(0.0, 1.0, 1.0));
    blend.properties.blend = BlendMode::Multiply;
    scene.add(ROOT, Rect::new(58.0, 3.0, 16.0, 11.0), blend);
    let mut blur = solid(color(0.0, 0.0, 0.0));
    blur.properties.filters = Box::new([Filter::Blur(2.0)]);
    scene.add(ROOT, Rect::new(5.0, 29.0, 15.0, 13.0), blur);
    scene.add(
        ROOT,
        Rect::new(40.0, 28.0, 20.0, 14.0),
        solid(color(0.0, 0.0, 1.0)),
    );
    let mut backdrop = PaintValues::default();
    backdrop.properties.backdrop_filters = Box::new([Filter::Invert(1.0)]);
    scene.add(ROOT, Rect::new(46.0, 30.0, 12.0, 8.0), backdrop);

    let mut projected = solid(color(1.0, 0.0, 0.0));
    projected.properties.transform_origin = position(0.0, 0.0);
    projected.properties.transform = Box::new([Transform::Matrix([
        [1.0, 0.0, 0.0, 0.02],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])]);
    scene.add(ROOT, Rect::new(73.0, 24.0, 20.0, 20.0), projected);
    let rgba = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
    rgba.near(4, 5, [255, 127, 127, 255], 1);
    assert_eq!(rgba.at(4, 5), rgba.at(10, 5));
    rgba.near(30, 5, [255, 164, 255, 255], 2);
    rgba.near(60, 8, [0, 128, 0, 255], 1);
    assert!(rgba.at(4, 34)[0] > 120 && rgba.at(4, 34)[0] < 220);
    assert!(rgba.at(12, 34)[0] < 4);
    assert_eq!(rgba.at(44, 34), BLUE);
    assert_eq!(rgba.at(50, 34), [255, 255, 0, 255]);
    assert_eq!(rgba.at(83, 33), RED);
    assert_eq!(rgba.at(90, 33), WHITE);

    let reference = include_bytes!("fixtures/effects.chromium.png");
    let decoder = png::Decoder::new(std::io::Cursor::new(reference));
    let mut reader = decoder.read_info().unwrap();
    let mut expected = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut expected).unwrap();
    assert_eq!((info.width, info.height), (97, 49));
    let expected_channels = info.color_type.samples();
    assert!(expected_channels >= 3);
    let different = rgba
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .zip(expected[..info.buffer_size()].chunks_exact(expected_channels))
        .filter(|(actual, expected)| {
            actual
                .iter()
                .zip(*expected)
                .any(|(a, b)| a.abs_diff(*b) > 12)
        })
        .count();
    assert!(
        different <= 95,
        "{different}/4753 pixels differ from Chromium by more than 12"
    );
    eprintln!("{different}/4753 effect pixels differ from Chromium by more than 12");
}

#[test]
fn paints_resource_gradients_background_tiles_and_preserved_depth() {
    use vellium_paint::{
        DisplayItem, GradientGeometry as ResolvedGeometry, ItemId, Primitive, PropertyRefs,
        RoundedRect,
    };
    use vellium_types::render::GradientKey;

    let Some(mut gpu) = gpu() else { return };
    let (sender, receiver) = resource_channel();
    let image = ImageKey(4);
    sender
        .send(ResourceUpdate::PutImage {
            key: image,
            bitmap: Bitmap {
                size: [1, 1],
                stride: 4,
                format: BitmapFormat::Rgba8SrgbPremultiplied,
                pixels: BLUE.into(),
            },
        })
        .unwrap();
    let ramp = GradientKey(9);
    let prefix = sender
        .send(ResourceUpdate::PutGradient {
            key: ramp,
            ramp: Bitmap {
                size: [2, 1],
                stride: 8,
                format: BitmapFormat::Rgba8SrgbPremultiplied,
                pixels: RED.into_iter().chain(BLUE).collect(),
            },
        })
        .unwrap();
    assert_eq!(gpu.drain_resources(&receiver).unwrap(), prefix);
    let mut scene = Scene::new([53, 31], 1.0, PaintValues::default());
    let mut repeat = PaintValues::default();
    repeat.box_paint.backgrounds = Box::new([BackgroundLayer {
        attachment: Default::default(),
        blend: Default::default(),
        image: BackgroundImage::Image(image),
        origin: GeometryBox::Border,
        clip: BackgroundClip::Border,
        size: ImageSize::Explicit([Some(length(4.0)), Some(length(6.0))]),
        position: position(0.0, 0.0),
        repeat: [Repeat::Space, Repeat::NoRepeat],
    }]);
    scene.add(ROOT, Rect::new(1.0, 3.0, 15.0, 8.0), repeat);
    let mut preserve = PaintValues::default();
    preserve.properties.preserve_3d = true;
    let group = scene
        .add(ROOT, Rect::new(20.0, 0.0, 25.0, 25.0), preserve)
        .id;
    let mut front = solid(color(1.0, 0.0, 0.0));
    front.properties.transform = Box::new([Transform::Translate {
        xy: Default::default(),
        z: 10.0,
    }]);
    scene.add(group, Rect::new(22.0, 6.0, 20.0, 10.0), front);
    let mut back = solid(color(0.0, 0.0, 1.0));
    back.properties.transform = Box::new([Transform::Translate {
        xy: Default::default(),
        z: -5.0,
    }]);
    scene.add(group, Rect::new(24.0, 4.0, 20.0, 10.0), back);
    let mut frame = scene.commit(prefix);
    let items = Arc::get_mut(&mut frame.frame.display_list).unwrap();
    let rect = Rect::new(0.0, 19.0, 20.0, 10.0);
    items.push(DisplayItem {
        document: vellium_types::DocumentId::ROOT,
        id: ItemId(ROOT, 0),
        bounds: rect,
        properties: PropertyRefs::default(),
        primitive: Primitive::GradientRamp {
            shape: RoundedRect::new(rect, Default::default()),
            key: ramp,
            geometry: ResolvedGeometry::Linear {
                start: point(0.0, 24.0),
                end: point(20.0, 24.0),
            },
            stop_range: [0.0, 1.0],
            repeating: false,
        },
    });
    let rgba = Pixels {
        width: 53,
        data: gpu.render_rgba(&frame).unwrap(),
    };
    assert_eq!(rgba.at(2, 5), BLUE);
    assert_eq!(rgba.at(5, 5), WHITE);
    assert_eq!(rgba.at(8, 5), BLUE);
    assert_eq!(rgba.at(15, 5), BLUE);
    assert_eq!(rgba.at(30, 8), RED);
    assert_eq!(rgba.at(42, 8), BLUE);
    rgba.near(10, 24, [121, 0, 134, 255], 2);
}

#[test]
fn retained_scroll_moves_sticky_content_and_the_classic_scrollbar() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([65, 118], 1.0, PaintValues::default());
    let mut scroller_style = PaintValues::default();
    scroller_style.box_paint.overflow = [Overflow::Hidden, Overflow::Auto];
    scroller_style.box_paint.scrollbars =
        Some(Arc::new(vellium_types::fragment::ScrollbarAppearance {
            theme: vellium_types::engine::ScrollbarTheme::Fluent,
            overlay: false,
            left: false,
            thin: false,
            thickness: [0., 15.],
            colors: None,
            custom: None,
        }));
    let scrollport = Rect::new(5.0, 5.0, 40.0, 105.0);
    let mut fixed = PaintValues::default();
    fixed.stacking.position = PositionKind::Fixed;
    fixed.properties.clip = Some(Clip {
        reference_box: GeometryBox::Border,
        shape: ClipShape::Box,
    });
    let ancestor = scene.add(ROOT, Rect::new(0., 0., 55., 100.), fixed).id;
    let scroller = scene.add(ancestor, Rect::new(5., 5., 55., 105.), scroller_style);
    let scroll_owner = scroller.owner;
    let parent = scroller.id;
    scroller.scroll = Some(Box::new(ScrollFrame {
        owner: scroll_owner,
        offset: Point::default(),
        generation: 0,
        moved: Default::default(),
        scrollport,
        content: Rect::new(5.0, 5.0, 40.0, 520.0),
        pixel: [0.0; 2],
        gutter: Edges {
            right: 15.0,
            ..Default::default()
        },
        scroll_x: true,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
    }));
    let mut header_style = solid(color(1.0, 0.0, 0.0));
    header_style.stacking.position = PositionKind::Sticky;
    let header = scene.add(parent, Rect::new(6.0, 15.0, 24.0, 8.0), header_style);
    header.sticky = Some(Box::new(StickyConstraints {
        scroll_owner,
        containing_rect: Rect::new(5.0, 5.0, 40.0, 58.0),
        insets: Edges {
            top: Some(2.0),
            ..Default::default()
        },
    }));

    let mut frame = scene.commit(ResourceSeq(0));
    let mut draw = |frame: &CommittedFrame| {
        assert_tiles_equal(&mut gpu, frame);
        let pixels = Pixels {
            width: 65,
            data: gpu.render_rgba(frame).unwrap(),
        };
        assert_eq!(pixels.at(57, 42), WHITE, "the fixed ancestor clips the bar");
        assert!(
            vellium_paint::HitSnapshot::new(frame)
                .scrollbar_at(point(57., 42.))
                .is_none()
        );
        pixels
    };
    let before = draw(&frame);
    assert_eq!(before.at(8, 8), WHITE);
    assert_eq!(before.at(8, 16), RED);
    assert_eq!(before.at(52, 29), [139, 139, 139, 255]);
    assert_eq!(before.at(52, 42), [252, 252, 252, 255]);

    frame.frame.property_trees.scrolls[1].initial_offset.y = 30.0;
    let scrolled = draw(&frame);
    assert_eq!(scrolled.at(8, 8), RED);
    assert_eq!(scrolled.at(8, 16), WHITE);
    assert_eq!(scrolled.at(52, 24), [252, 252, 252, 255]);
    assert_eq!(scrolled.at(52, 42), [139, 139, 139, 255]);

    frame.frame.property_trees.scrolls[1].initial_offset.y = 60.0;
    let past_container = draw(&frame);
    assert_eq!(past_container.at(8, 8), WHITE);
}

/// Where the retained scene and a full draw differ.
fn tile_differences(gpu: &mut StaticRenderer, frame: &CommittedFrame) -> Option<String> {
    tile_differences_over(gpu, frame, 0)
}

/// Where they differ by more than some steps of a channel.
fn tile_differences_over(
    gpu: &mut StaticRenderer,
    frame: &CommittedFrame,
    steps: u8,
) -> Option<String> {
    let cached = gpu.render_cached_rgba(frame).unwrap();
    let full = gpu.render_rgba(frame).unwrap();
    if cached == full {
        return None;
    }
    let width = frame.viewport.device[0] as usize;
    let differences = cached
        .as_chunks::<4>()
        .0
        .iter()
        .zip(full.as_chunks::<4>().0)
        .enumerate()
        .filter(|(_, (cached, full))| {
            let mut channels = cached.iter().zip(*full);
            channels.any(|(cached, full)| cached.abs_diff(*full) > steps)
        });
    differences.clone().next()?;
    let sample: Vec<_> = differences
        .clone()
        .take(8)
        .map(|(i, (a, b))| (i % width, i / width, a, b))
        .collect();
    let count = differences.count();
    Some(format!(
        "{count} different pixels (x, y, cached, full): {sample:?}"
    ))
}

#[track_caller]
fn assert_tiles_equal(gpu: &mut StaticRenderer, frame: &CommittedFrame) {
    if let Some(differences) = tile_differences(gpu, frame) {
        panic!("{differences}");
    }
}

fn canvas_stream(records: &[(u8, Vec<u8>)]) -> Arc<[u8]> {
    let mut bytes = vec![0; 12];
    for (opcode, payload) in records {
        bytes.extend([*opcode, 0, 0, 0]);
        bytes.extend((payload.len() as u32).to_le_bytes());
        bytes.extend(payload);
        bytes.resize(bytes.len() + (8 - payload.len() % 8) % 8, 0);
    }
    let len = bytes.len() as u32;
    bytes[..4].copy_from_slice(b"JCV1");
    bytes[4..8].copy_from_slice(&len.to_le_bytes());
    bytes[8..12].copy_from_slice(&(records.len() as u32).to_le_bytes());
    bytes.into()
}

fn canvas_rect(rect: [f64; 4]) -> Vec<u8> {
    rect.into_iter().flat_map(f64::to_le_bytes).collect()
}

fn canvas_paint(color: [u8; 4]) -> [(u8, Vec<u8>); 2] {
    let mut definition = 1u32.to_le_bytes().to_vec();
    definition.extend(0u32.to_le_bytes());
    definition.extend(color);
    [(20, definition), (18, 1u32.to_le_bytes().to_vec())]
}

fn canvas_draw_image(kind: u32, source: u32, src: [f64; 4], dst: [f64; 4]) -> (u8, Vec<u8>) {
    let bytes = kind
        .to_le_bytes()
        .into_iter()
        .chain(source.to_le_bytes())
        .chain(canvas_rect(src))
        .chain(canvas_rect(dst))
        .collect();
    (23, bytes)
}

fn canvas_fragment(scene: &mut Scene, id: NodeId, rect: Rect, bitmap_size: [u32; 2]) {
    let fragment = scene.add(ROOT, rect, PaintValues::default());
    fragment.content = FragmentContent::Canvas { id, bitmap_size };
    fragment.kind = FragmentKind::Replaced;
}

#[test]
fn canvas_readback_observes_the_requested_bitmap_version_and_pads_outside() {
    let Some(mut gpu) = gpu() else { return };
    let id = NodeId::new(2, 0).unwrap();
    let (send, messages) = vellium_types::render::resource_channel();
    send.send(ResourceUpdate::ResizeCanvas { id, size: [3, 2] })
        .unwrap();
    let mut records = canvas_paint([20, 50, 100, 128]).to_vec();
    records.push((14, canvas_rect([0., 0., 3., 2.])));
    let drawn = send
        .send(ResourceUpdate::SubmitCanvas {
            id,
            stream: canvas_stream(&records),
        })
        .unwrap();
    let reset = send
        .send(ResourceUpdate::ResizeCanvas { id, size: [3, 2] })
        .unwrap();
    assert_eq!(gpu.drain_resources(&messages).unwrap(), reset);

    let old = gpu.read_canvas(id, drawn, Some(([-1, 1], [5, 2]))).unwrap();
    assert_eq!(old.size, [5, 2]);
    let after_reset = gpu.read_canvas(id, reset, Some(([-1, 1], [5, 2]))).unwrap();
    assert_eq!(after_reset.rgba, [0; 40]);
    assert_eq!(
        old.rgba.as_chunks::<4>().0,
        &[
            [0, 0, 0, 0],
            [20, 50, 100, 128],
            [20, 50, 100, 128],
            [20, 50, 100, 128],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
            [0, 0, 0, 0],
        ]
    );
}

/// The part of a turn picks the color, also where the turn starts elsewhere.
#[test]
fn canvas_conic_gradients_go_around_their_center() {
    let Some(mut gpu) = gpu() else { return };
    let id = NodeId::new(2, 0).unwrap();
    let (send, messages) = vellium_types::render::resource_channel();
    send.send(ResourceUpdate::ResizeCanvas { id, size: [40, 40] })
        .unwrap();
    let mut definition = [1u32, 3].map(u32::to_le_bytes).concat();
    for number in [20.0, 20.0, std::f64::consts::FRAC_PI_2] {
        definition.extend(f64::to_le_bytes(number));
    }
    definition.extend(2u32.to_le_bytes());
    for (at, color) in [(0.0, [0, 0, 0, 255]), (1.0, [240, 240, 240, 255])] {
        definition.extend(f64::to_le_bytes(at));
        definition.extend(color);
    }
    let stream = canvas_stream(&[
        (20, definition),
        (18, 1u32.to_le_bytes().to_vec()),
        (14, canvas_rect([0., 0., 40., 40.])),
    ]);
    let drawn = send
        .send(ResourceUpdate::SubmitCanvas { id, stream })
        .unwrap();
    assert_eq!(gpu.drain_resources(&messages).unwrap(), drawn);
    let seen = gpu.read_canvas(id, drawn, None).unwrap();
    let gray = |x: usize, y: usize| seen.rgba[(y * 40 + x) * 4];
    // Right below the center it starts, and it goes to the left.
    let around = [(5, 34), (5, 5), (34, 5), (34, 34)].map(|(x, y)| gray(x, y));
    for (gray, expected) in around.into_iter().zip([30, 90, 150, 210]) {
        assert!(gray.abs_diff(expected) <= 4, "{around:?}");
    }
}

#[test]
fn a_new_renderer_takes_over_after_the_device_is_lost() {
    let (Some(mut lost), Some(mut gpu)) = (gpu(), gpu()) else {
        return;
    };
    let id = NodeId::new(2, 0).unwrap();
    let (send, messages) = vellium_types::render::resource_channel();
    let resize = ResourceUpdate::ResizeCanvas { id, size: [2, 1] };
    let paint = |color| {
        let mut records = canvas_paint(color).to_vec();
        records.push((14, canvas_rect([0., 0., 2., 1.])));
        let stream = canvas_stream(&records);
        ResourceUpdate::SubmitCanvas { id, stream }
    };
    send.send(resize.clone()).unwrap();
    let applied = send.send(paint([20, 50, 100, 255])).unwrap();
    assert_eq!(lost.drain_resources(&messages).unwrap(), applied);
    drop(lost);

    gpu.await_restart(applied);
    // The document has not heard of it yet.
    let missed = send.send(paint([1, 2, 3, 255])).unwrap();
    assert_eq!(gpu.drain_resources(&messages).unwrap(), missed);
    assert_eq!(gpu.first_resources(), None);
    for color in [[70, 80, 90, 255], [30, 20, 10, 255]] {
        let restart = send.send(ResourceUpdate::Restart).unwrap();
        send.send(resize.clone()).unwrap();
        let drawn = send.send(paint(color)).unwrap();
        assert_eq!(gpu.drain_resources(&messages).unwrap(), drawn);
        assert_eq!(gpu.first_resources(), Some(restart));
        assert!(gpu.read_canvas(id, missed, None).is_err());
        assert_eq!(
            gpu.read_canvas(id, drawn, None).unwrap().rgba,
            color.repeat(2)
        );
    }
}

#[test]
fn canvas_draws_ordered_sources_and_keeps_previous_prefixes() {
    let Some(mut gpu) = gpu() else { return };
    let id = NodeId::new(2, 0).unwrap();
    let copy = NodeId::new(3, 0).unwrap();
    let mut scene = Scene::new([40, 30], 1.0, solid(color(1.0, 0.0, 0.0)));
    canvas_fragment(&mut scene, id, Rect::new(5.0, 4.0, 10.0, 10.0), [10, 10]);
    canvas_fragment(&mut scene, copy, Rect::new(20.0, 4.0, 10.0, 10.0), [10, 10]);
    let (resources, inbox) = resource_channel();
    for id in [id, copy] {
        resources
            .send(ResourceUpdate::ResizeCanvas { id, size: [10, 10] })
            .unwrap();
    }
    let image = ImageKey(17);
    resources
        .send(ResourceUpdate::PutImage {
            key: image,
            bitmap: Bitmap {
                size: [2, 2],
                stride: 8,
                format: BitmapFormat::Rgba8SrgbPremultiplied,
                pixels: Arc::from([0, 0, 255, 255].repeat(4)),
            },
        })
        .unwrap();
    let old = resources
        .send(ResourceUpdate::SubmitCanvas {
            id,
            stream: canvas_stream(&[canvas_draw_image(
                0,
                image.0 as u32,
                [0.0, 0.0, 2.0, 2.0],
                [0.0, 0.0, 4.0, 10.0],
            )]),
        })
        .unwrap();
    let copied = resources
        .send(ResourceUpdate::SubmitCanvas {
            id: copy,
            stream: canvas_stream(&[canvas_draw_image(
                1,
                id.raw(),
                [0.0, 0.0, 10.0, 10.0],
                [0.0, 0.0, 10.0, 10.0],
            )]),
        })
        .unwrap();
    let [paint, set] = canvas_paint([0, 0, 255, 255]);
    let self_copy = resources
        .send(ResourceUpdate::SubmitCanvas {
            id,
            stream: canvas_stream(&[
                paint,
                set,
                (14, canvas_rect([4.0, 0.0, 1.0, 10.0])),
                canvas_draw_image(1, id.raw(), [0.0, 0.0, 5.0, 10.0], [3.0, 0.0, 5.0, 10.0]),
            ]),
        })
        .unwrap();
    let resized = resources
        .send(ResourceUpdate::ResizeCanvas { id, size: [10, 10] })
        .unwrap();
    let reset = resources
        .send(ResourceUpdate::SubmitCanvas {
            id,
            stream: canvas_stream(&[(14, canvas_rect([0.0, 0.0, 10.0, 10.0]))]),
        })
        .unwrap();
    let zero = resources
        .send(ResourceUpdate::ResizeCanvas { id, size: [0, 10] })
        .unwrap();
    let freed = resources
        .send(ResourceUpdate::Free {
            key: ResourceKey::Canvas(id),
        })
        .unwrap();
    assert_eq!(gpu.drain_resources(&inbox).unwrap(), freed);
    let black = [0, 0, 0, 255];
    for (prefix, original, right, copy) in [
        (ResourceSeq(0), RED, RED, RED),
        (old, BLUE, RED, RED),
        (copied, BLUE, RED, BLUE),
        (self_copy, BLUE, BLUE, BLUE),
        (resized, RED, RED, BLUE),
        (reset, black, black, BLUE),
        (zero, RED, RED, BLUE),
        (freed, RED, RED, BLUE),
    ] {
        let pixels = scene.render(&mut gpu, prefix).unwrap();
        assert_eq!(
            [pixels.at(6, 8), pixels.at(12, 8), pixels.at(21, 8)],
            [original, right, copy],
            "prefix {}",
            prefix.0
        );
    }
    gpu.retire_resources(freed).unwrap();
}

#[test]
fn retained_canvas_images_use_the_latest_ordered_bitmap_after_replacement() {
    let Some(mut gpu) = gpu() else { return };
    let source = NodeId::new(2, 0).unwrap();
    let destination = NodeId::new(3, 0).unwrap();
    let (send, updates) = resource_channel();
    for id in [source, destination] {
        send.send(ResourceUpdate::ResizeCanvas { id, size: [4, 4] })
            .unwrap();
    }
    let full = [0.0, 0.0, 4.0, 4.0];
    let paint = |color| {
        let [definition, select] = canvas_paint(color);
        send.send(ResourceUpdate::SubmitCanvas {
            id: source,
            stream: canvas_stream(&[definition, select, (14, canvas_rect(full))]),
        })
        .unwrap()
    };
    let copy = || {
        send.send(ResourceUpdate::SubmitCanvas {
            id: destination,
            stream: canvas_stream(&[
                (16, canvas_rect(full)),
                canvas_draw_image(1, source.raw(), full, full),
            ]),
        })
        .unwrap()
    };
    paint(RED);
    let first = copy();
    let retained = copy();
    paint(BLUE);
    let replaced = copy();
    send.send(ResourceUpdate::Free {
        key: ResourceKey::Canvas(source),
    })
    .unwrap();
    let freed = copy();
    assert_eq!(gpu.drain_resources(&updates).unwrap(), freed);
    for (prefix, color) in [
        (first, RED),
        (retained, RED),
        (replaced, BLUE),
        (freed, [0; 4]),
    ] {
        let pixels = gpu.read_canvas(destination, prefix, None).unwrap();
        assert_eq!(pixels.rgba, color.repeat(16), "prefix {prefix:?}");
    }
}

#[test]
fn retained_canvas_images_survive_intervening_patchless_canvas_renders() {
    let Some(mut gpu) = gpu() else { return };
    let source = NodeId::new(2, 0).unwrap();
    let other = NodeId::new(3, 0).unwrap();
    let destination = NodeId::new(4, 0).unwrap();
    let (send, updates) = resource_channel();
    for id in [source, other, destination] {
        send.send(ResourceUpdate::ResizeCanvas { id, size: [4, 4] })
            .unwrap();
    }
    let full = [0.0, 0.0, 4.0, 4.0];
    let paint = |id, color| {
        let [definition, select] = canvas_paint(color);
        send.send(ResourceUpdate::SubmitCanvas {
            id,
            stream: canvas_stream(&[definition, select, (14, canvas_rect(full))]),
        })
        .unwrap()
    };
    let copy = || {
        send.send(ResourceUpdate::SubmitCanvas {
            id: destination,
            stream: canvas_stream(&[
                (16, canvas_rect(full)),
                canvas_draw_image(1, source.raw(), full, full),
            ]),
        })
        .unwrap()
    };
    paint(source, RED);
    let first = copy();
    // A solid-path render on another canvas has no image patches and resets
    // Vello's persistent image atlas to 1x1. The cached source must still draw
    // when sampled again without being modified.
    paint(other, BLUE);
    let after_patchless = copy();
    assert_eq!(gpu.drain_resources(&updates).unwrap(), after_patchless);
    for (prefix, color) in [(first, RED), (after_patchless, RED)] {
        let pixels = gpu.read_canvas(destination, prefix, None).unwrap();
        assert_eq!(pixels.rgba, color.repeat(16), "prefix {prefix:?}");
    }
}

#[test]
fn documents_share_one_vello_renderer_and_a_patchless_draw_in_one_keeps_the_others_images() {
    let Some(mut gpu) = gpu() else { return };
    let (root, updates) = resource_channel();
    let first = root.child_document().unwrap();
    let second = root.child_document().unwrap();
    let source = NodeId::new(2, 0).unwrap();
    let other = NodeId::new(3, 0).unwrap();
    let destination = NodeId::new(4, 0).unwrap();
    for id in [source, destination] {
        first
            .send(ResourceUpdate::ResizeCanvas { id, size: [4, 4] })
            .unwrap();
    }
    second
        .send(ResourceUpdate::ResizeCanvas {
            id: other,
            size: [4, 4],
        })
        .unwrap();
    let full = [0.0, 0.0, 4.0, 4.0];
    let paint = |sender: &ResourceSender, id, color| {
        let [definition, select] = canvas_paint(color);
        sender
            .send(ResourceUpdate::SubmitCanvas {
                id,
                stream: canvas_stream(&[definition, select, (14, canvas_rect(full))]),
            })
            .unwrap()
    };
    let copy = || {
        first
            .send(ResourceUpdate::SubmitCanvas {
                id: destination,
                stream: canvas_stream(&[
                    (16, canvas_rect(full)),
                    canvas_draw_image(1, source.raw(), full, full),
                ]),
            })
            .unwrap()
    };
    paint(&first, source, RED);
    let registered = copy();
    // The second document's solid fill has no image patches and resets
    // Vello's image atlas, which both documents now share. The first
    // document's cached source must be copied back without being redrawn.
    paint(&second, other, BLUE);
    let retained = copy();
    assert_eq!(gpu.drain_resources(&updates).unwrap(), retained);
    assert!(gpu.has_vello());
    for prefix in [registered, retained] {
        let pixels = gpu
            .read_document_canvas(first.document(), destination, prefix, None)
            .unwrap();
        assert_eq!(pixels.rgba, RED.repeat(16), "prefix {prefix:?}");
    }
    let pixels = gpu
        .read_document_canvas(second.document(), other, retained, None)
        .unwrap();
    assert_eq!(pixels.rgba, BLUE.repeat(16));
}

#[test]
fn releasing_vello_keeps_canvas_pixels_and_the_next_draw_rebuilds_it() {
    let Some(mut gpu) = gpu() else { return };
    let source = NodeId::new(2, 0).unwrap();
    let destination = NodeId::new(3, 0).unwrap();
    let (send, updates) = resource_channel();
    for id in [source, destination] {
        send.send(ResourceUpdate::ResizeCanvas { id, size: [4, 4] })
            .unwrap();
    }
    let full = [0.0, 0.0, 4.0, 4.0];
    let paint = |color| {
        let [definition, select] = canvas_paint(color);
        send.send(ResourceUpdate::SubmitCanvas {
            id: source,
            stream: canvas_stream(&[definition, select, (14, canvas_rect(full))]),
        })
        .unwrap()
    };
    let copy = || {
        send.send(ResourceUpdate::SubmitCanvas {
            id: destination,
            stream: canvas_stream(&[
                (16, canvas_rect(full)),
                canvas_draw_image(1, source.raw(), full, full),
            ]),
        })
        .unwrap()
    };
    paint(RED);
    let before = copy();
    assert_eq!(gpu.drain_resources(&updates).unwrap(), before);
    assert!(gpu.has_vello());

    gpu.release_vello();
    assert!(!gpu.has_vello());
    // Bitmaps are plain textures, so releasing loses nothing.
    for id in [source, destination] {
        let pixels = gpu.read_canvas(id, before, None).unwrap();
        assert_eq!(pixels.rgba, RED.repeat(16));
    }

    // The next draw rebuilds Vello and re-registers the source image, which
    // the released renderer's cache had pointed at.
    paint(BLUE);
    let after = copy();
    assert_eq!(gpu.drain_resources(&updates).unwrap(), after);
    assert!(gpu.has_vello());
    let pixels = gpu.read_canvas(destination, after, None).unwrap();
    assert_eq!(pixels.rgba, BLUE.repeat(16));
}

#[test]
fn trimming_gives_memory_back_and_the_next_frame_draws_the_same() {
    let Some(mut gpu) = gpu() else { return };
    let id = NodeId::new(2, 0).unwrap();
    let mut scene = Scene::new([16, 16], 1.0, PaintValues::default());
    canvas_fragment(&mut scene, id, Rect::new(0.0, 0.0, 8.0, 8.0), [8, 8]);
    let (resources, inbox) = resource_channel();
    resources
        .send(ResourceUpdate::ResizeCanvas { id, size: [8, 8] })
        .unwrap();
    let [paint, select] = canvas_paint(RED);
    let drawn = resources
        .send(ResourceUpdate::SubmitCanvas {
            id,
            stream: canvas_stream(&[paint, select, (14, canvas_rect([0.0, 0.0, 8.0, 8.0]))]),
        })
        .unwrap();
    assert_eq!(gpu.drain_resources(&inbox).unwrap(), drawn);
    assert!(gpu.has_vello());
    let before = scene.render(&mut gpu, drawn).unwrap();
    assert_eq!(before.at(4, 4), RED);

    // Vello stays, and the frame after the trim is unchanged.
    gpu.trim(Trim::Tiles);
    assert!(gpu.has_vello());
    let after_tiles = scene.render(&mut gpu, drawn).unwrap();
    assert_eq!(after_tiles.at(4, 4), RED);
    assert_eq!(after_tiles.at(12, 12), before.at(12, 12));

    // Vello goes. The canvas bitmap is a plain texture, so it survives, and a
    // later draw builds Vello again.
    gpu.trim(Trim::Vello);
    assert!(!gpu.has_vello());
    let after_vello = scene.render(&mut gpu, drawn).unwrap();
    assert_eq!(after_vello.at(4, 4), RED);
    let [paint, select] = canvas_paint(BLUE);
    let redrawn = resources
        .send(ResourceUpdate::SubmitCanvas {
            id,
            stream: canvas_stream(&[paint, select, (14, canvas_rect([0.0, 0.0, 8.0, 8.0]))]),
        })
        .unwrap();
    assert_eq!(gpu.drain_resources(&inbox).unwrap(), redrawn);
    assert!(gpu.has_vello());

    // The memory itself comes back, with no later submission or poll to help:
    // an idle window makes neither. The draw above is still unobserved here.
    let allocated = |gpu: &StaticRenderer| {
        let report = gpu.device().generate_allocator_report()?;
        Some(report.total_allocated_bytes)
    };
    let held = allocated(&gpu);
    gpu.trim(Trim::Vello);
    if let (Some(held), Some(left)) = (held, allocated(&gpu)) {
        // Vello pools well over 64 MiB of fixed-size buffers.
        assert!(held - left > 64 << 20, "{held} -> {left}");
    }
    assert_eq!(scene.render(&mut gpu, redrawn).unwrap().at(4, 4), BLUE);
}

#[test]
fn effect_layers_share_their_textures() {
    let Some(mut gpu) = gpu() else { return };
    let mut draw = |layers: u16| {
        let mut scene = Scene::new([256, 256], 1.0, PaintValues::default());
        for layer in 0..layers {
            let mut style = solid(color(0.0, 0.0, 1.0));
            style.properties.opacity = 0.5;
            let rect = Rect::new(0.0, f32::from(layer) * 20.0, 256.0, 10.0);
            scene.add(ROOT, rect, style);
        }
        let pixels = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
        for layer in 0..usize::from(layers) {
            pixels.near(128, layer * 20 + 5, [128, 128, 255, 255], 1);
            assert_eq!(pixels.at(128, layer * 20 + 15), WHITE);
        }
        let targets = || {
            let report = gpu.device().generate_allocator_report()?;
            let target = |name: &str| name == "vellium static render target";
            Some(
                report
                    .allocations
                    .iter()
                    .filter(|a| target(&a.name))
                    .count(),
            )
        };
        (targets(), pixels)
    };
    let (one, _) = draw(1);
    let (many, first) = draw(8);
    assert_eq!(one, many);
    // The next frame draws into the same textures and shows none of the last.
    let (again, second) = draw(8);
    assert_eq!(again, many);
    assert!(first.data == second.data);
}

/// A layer of a mask with this alpha at the top, and another one below.
fn mask_layer(compose: MaskCompose, clip: BackgroundClip, alphas: [f32; 2]) -> MaskLayer {
    let stop = |alpha, position| GradientStop::Color {
        position: Some(vellium_types::fragment::StopPosition::Length(percent(
            position,
        ))),
        color: PaintColor::srgb(1.0, 0.0, 0.0, alpha),
    };
    let [top, bottom] = alphas;
    MaskLayer {
        clip: Some(clip),
        bounded: true,
        compose,
        image: Some(BackgroundLayer {
            image: BackgroundImage::Gradient(Arc::new(Gradient {
                geometry: GradientGeometry::LinearTo {
                    horizontal: 0,
                    vertical: 1,
                },
                space: vellium_types::fragment::ColorSpace::Srgb,
                hue: HueInterpolation::Shorter,
                stops: Box::new([
                    stop(top, 0.0),
                    stop(top, 0.5),
                    stop(bottom, 0.5),
                    stop(bottom, 1.0),
                ]),
                repeating: false,
            })),
            origin: GeometryBox::Border,
            clip,
            size: ImageSize::Explicit([None; 2]),
            position: Position2D::default(),
            repeat: [Repeat::Repeat; 2],
            attachment: Default::default(),
            blend: BlendMode::Normal,
        }),
    }
}

#[test]
fn a_mask_goes_over_the_filtered_group_layer_by_layer() {
    let Some(mut gpu) = gpu() else { return };
    use BackgroundClip::{Border, Content};
    use MaskCompose::{Cut, In, Out, Over, Plus, Xor};
    // What is left of the box at the top and the bottom of its content, and
    // beside that at the top, where the upper layer has no part.
    let cases = [
        (vec![(Over, Border, [1.0, 0.5])], [1.0, 0.5, 1.0]),
        (
            vec![(Over, Border, [0.5, 1.0]), (In, Content, [0.5, 0.0])],
            [0.25, 0.0, 0.5],
        ),
        (
            vec![(Over, Border, [0.5, 0.0]), (Out, Content, [1.0, 0.5])],
            [0.5, 0.5, 0.5],
        ),
        (
            vec![(Over, Border, [1.0, 0.5]), (Cut, Content, [0.25, 1.0])],
            [0.75, 0.0, 1.0],
        ),
        (
            vec![(Over, Border, [1.0, 1.0]), (Xor, Content, [1.0, 0.5])],
            [0.0, 0.5, 1.0],
        ),
        (
            vec![(Over, Border, [0.25, 0.5]), (Plus, Content, [0.5, 1.0])],
            [0.75, 1.0, 0.25],
        ),
        (vec![], [0.0; 3]),
    ];
    for (layers, left) in cases {
        for filtered in [false, true] {
            for angle in [0.0, std::f32::consts::PI] {
                let mut scene = Scene::new([100, 100], 1.0, PaintValues::default());
                let mut style = solid(color(0.0, 1.0, 1.0));
                let layers = layers.iter();
                let layers =
                    layers.map(|&(compose, clip, alphas)| mask_layer(compose, clip, alphas));
                style.properties.mask = Some(layers.collect());
                if filtered {
                    style.properties.filters = Box::new([Filter::Invert(1.0)]);
                }
                if angle != 0.0 {
                    // Off the grid of pixels, also with the corners elsewhere.
                    style.properties.transform = Box::new([turned(angle)]);
                }
                let parent = scene.add(ROOT, Rect::new(20.0, 20.0, 60.0, 60.0), style);
                let sides = Edges {
                    left: 20.0,
                    right: 20.0,
                    ..Default::default()
                };
                parent.padding = sides;
                let id = parent.id;
                // Out of the mask.
                scene.add(
                    id,
                    Rect::new(5.0, 40.0, 10.0, 20.0),
                    solid(color(0.0, 1.0, 1.0)),
                );
                let pixels = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
                let turn = |x: usize, y: usize| {
                    if angle == 0.0 {
                        (x, y)
                    } else {
                        (99 - x, 99 - y)
                    }
                };
                let own = if filtered { [255, 0, 0] } else { [0, 255, 255] };
                for ((x, y), left) in [(50, 30), (50, 70), (30, 30)].into_iter().zip(left) {
                    let mixed =
                        own.map(|c| (f32::from(c as u8) * left + 255.0 * (1.0 - left)) as u8);
                    let (x, y) = turn(x, y);
                    pixels.near(x, y, [mixed[0], mixed[1], mixed[2], 255], 2);
                }
                let (x, y) = turn(10, 50);
                assert_eq!(pixels.at(x, y), WHITE, "outside of the mask");
            }
        }
    }
}

#[test]
fn many_masked_boxes_share_their_textures() {
    let Some(mut gpu) = gpu() else { return };
    let mut draw = |boxes: u16| {
        let mut scene = Scene::new([256, 256], 1.0, PaintValues::default());
        for index in 0..boxes {
            let mut style = solid(color(0.0, 0.0, 1.0));
            let layer = mask_layer(MaskCompose::Over, BackgroundClip::Border, [1.0, 0.0]);
            style.properties.mask = Some([layer].into());
            let rect = Rect::new(0.0, f32::from(index) * 20.0, 256.0, 16.0);
            scene.add(ROOT, rect, style);
        }
        let pixels = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
        for index in 0..usize::from(boxes) {
            assert_eq!(pixels.at(128, index * 20 + 4), BLUE);
            assert_eq!(pixels.at(128, index * 20 + 12), WHITE);
        }
        let report = gpu.device().generate_allocator_report()?;
        let targets = report.allocations.iter();
        Some(
            targets
                .filter(|a| a.name == "vellium static render target")
                .count(),
        )
    };
    let one = draw(1);
    assert_eq!(draw(8), one);
}

#[test]
fn a_mask_also_cuts_the_backdrop() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([100, 100], 1.0, solid(color(1.0, 0.0, 0.0)));
    let mut style = PaintValues::default();
    style.properties.backdrop_filters = Box::new([Filter::Invert(1.0)]);
    let layer = mask_layer(MaskCompose::Over, BackgroundClip::Border, [1.0, 0.0]);
    style.properties.mask = Some([layer].into());
    scene.add(ROOT, Rect::new(10.0, 10.0, 80.0, 80.0), style);
    let pixels = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
    assert_eq!(pixels.at(50, 30), [0, 255, 255, 255]);
    assert_eq!(pixels.at(50, 70), RED);
}

#[test]
fn a_group_takes_no_texture_for_a_clip_on_whole_pixels() {
    let Some(mut gpu) = gpu() else { return };
    let mut draw = |port: Rect, radius: f32| {
        let mut scene = Scene::new([256, 256], 1.0, PaintValues::default());
        let mut style = PaintValues::default();
        style.box_paint.radii = [Position2D {
            x: length(radius),
            y: length(radius),
        }; 4];
        let parent = scene.add(ROOT, port, style);
        parent.scroll = Some(Box::new(ScrollFrame {
            owner: parent.owner,
            offset: Point::default(),
            generation: 0,
            pixel: [0.0; 2],
            moved: Default::default(),
            scrollport: port,
            content: port,
            gutter: Default::default(),
            scroll_x: false,
            scroll_y: false,
            clip_x: true,
            clip_y: true,
        }));
        let parent = parent.id;
        let mut style = solid(color(0.0, 0.0, 1.0));
        style.properties.opacity = 0.5;
        scene.add(parent, Rect::new(0.0, 0.0, 200.0, 200.0), style);
        let pixels = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
        pixels.near(100, 100, [128, 128, 255, 255], 1);
        pixels.near(100, 51, [128, 128, 255, 255], 1);
        assert_eq!(pixels.at(100, 48), WHITE);
        assert_eq!(pixels.at(48, 100), WHITE);
        assert_eq!(pixels.at(51, 51) == WHITE, radius > 0.0);
        let report = gpu.device().generate_allocator_report()?;
        let targets = report.allocations.iter();
        Some(
            targets
                .filter(|a| a.name == "vellium static render target")
                .count(),
        )
    };
    let square = Rect::new(50.0, 50.0, 180.0, 180.0);
    let on_pixels = draw(square, 0.0);
    // The soft edges of round corners take one more.
    assert_eq!(draw(square, 20.0), on_pixels.map(|targets| targets + 1));
    assert_eq!(draw(square, 0.0), on_pixels);
}

#[test]
fn a_small_effect_takes_small_textures() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([1600, 1200], 1.0, PaintValues::default());
    let mut style = solid(color(0.0, 0.0, 1.0));
    style.properties.filters = Box::new([Filter::Blur(4.0)]);
    style.properties.backdrop_filters = Box::new([Filter::Blur(4.0)]);
    scene.add(ROOT, Rect::new(900.0, 700.0, 100.0, 60.0), style);
    let mut targets = || {
        scene.render(&mut gpu, ResourceSeq(0)).unwrap();
        let report = gpu.device().generate_allocator_report()?;
        let targets = report.allocations.iter();
        let targets = targets.filter(|a| a.name == "vellium static render target");
        Some(targets.map(|a| a.size).sum::<u64>())
    };
    let Some(bytes) = targets() else { return };
    let window = 1600 * 1200 * 4;
    assert!(
        (window..window * 5 / 4).contains(&bytes),
        "{bytes} bytes for a window of {window}"
    );
}

#[test]
fn canvas_filters_are_per_draw_and_restore_across_submits() {
    let Some(mut gpu) = gpu() else { return };
    let id = NodeId::new(2, 0).unwrap();
    let mut scene = Scene::new([32, 16], 1.0, PaintValues::default());
    canvas_fragment(&mut scene, id, Rect::new(0.0, 0.0, 24.0, 12.0), [24, 12]);
    let (resources, inbox) = resource_channel();
    resources
        .send(ResourceUpdate::ResizeCanvas { id, size: [24, 12] })
        .unwrap();
    let [paint, set] = canvas_paint(RED);
    let invert = [1u32.to_le_bytes(), 6u32.to_le_bytes(), 1f32.to_le_bytes()].concat();
    resources
        .send(ResourceUpdate::SubmitCanvas {
            id,
            stream: canvas_stream(&[
                paint,
                set,
                (14, canvas_rect([0.0, 0.0, 24.0, 12.0])),
                (1, vec![]),
                (28, invert),
            ]),
        })
        .unwrap();
    let unsupported = [1u32.to_le_bytes(), 900u32.to_le_bytes(), 1f32.to_le_bytes()].concat();
    let [paint, set] = canvas_paint(BLUE);
    let seq = resources
        .send(ResourceUpdate::SubmitCanvas {
            id,
            stream: canvas_stream(&[
                (28, unsupported),
                paint,
                set,
                (14, canvas_rect([0.0, 0.0, 6.0, 8.0])),
                (1, vec![]),
                (3, vec![]),
                (
                    4,
                    [2.0f64, 2.0]
                        .into_iter()
                        .flat_map(f64::to_le_bytes)
                        .collect(),
                ),
                (
                    5,
                    [4.0f64, 2.0]
                        .into_iter()
                        .flat_map(f64::to_le_bytes)
                        .collect(),
                ),
                (
                    5,
                    [4.0f64, 4.0]
                        .into_iter()
                        .flat_map(f64::to_le_bytes)
                        .collect(),
                ),
                (
                    5,
                    [2.0f64, 4.0]
                        .into_iter()
                        .flat_map(f64::to_le_bytes)
                        .collect(),
                ),
                (8, vec![]),
                (13, vec![0; 8]),
                (16, canvas_rect([0.0, 0.0, 24.0, 12.0])),
                (2, vec![]),
                (2, vec![]),
                (14, canvas_rect([6.0, 0.0, 6.0, 8.0])),
            ]),
        })
        .unwrap();
    assert_eq!(gpu.drain_resources(&inbox).unwrap(), seq);
    let pixels = scene.render(&mut gpu, seq).unwrap();
    assert_eq!(pixels.at(1, 1), [255, 255, 0, 255]);
    assert_eq!(pixels.at(3, 3), WHITE);
    assert_eq!(pixels.at(7, 1), RED);
    assert_eq!(pixels.at(20, 1), RED);
}

#[test]
fn retained_tiles_rasterize_only_damage_and_match_full_rendering() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([1100, 650], 1.0, solid(color(0.9, 0.9, 0.9)));
    let changed = scene
        .add(
            ROOT,
            Rect::new(39.0, 63.0, 40.0, 80.0),
            solid(color(1.0, 0.0, 0.0)),
        )
        .id;
    // Projected rounded edges cross both tile axes. Their coverage must use
    // the same root coordinates and pixel footprint as the full scene.
    let mut rounded = solid(color(0.0, 0.0, 1.0));
    rounded.box_paint.radii = [position(0.1, 0.1); 4];
    let (sin, cos) = 0.14_f32.sin_cos();
    rounded.properties.transform = Box::new([Transform::Matrix([
        [cos, sin, 0.0, 0.0],
        [-sin, cos, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.25, 0.125, 0.0, 1.0],
    ])]);
    scene.add(ROOT, Rect::new(442.0, 440.0, 300.0, 170.0), rounded);
    let original = scene.commit(ResourceSeq(0));
    assert_tiles_equal(&mut gpu, &original);
    assert_eq!(
        gpu.tile_stats(),
        TileStats {
            rasterized: 6,
            shifted: 0,
            reused: 0
        }
    );
    gpu.render_cached(&original).unwrap();
    assert_eq!(gpu.tile_stats().reused, 6);

    Arc::make_mut(&mut scene.tree.nodes.get_mut(&changed).unwrap().style)
        .art
        .background_color = color(0.0, 1.0, 0.0);
    let mut next = scene.commit(ResourceSeq(0));
    next.id = FrameId(2);
    next.frame.damage = frame_damage(
        &original,
        next.viewport,
        &next.frame,
        next.frame.resource_updates,
    );
    assert_tiles_equal(&mut gpu, &next);
    assert_eq!(
        gpu.tile_stats(),
        TileStats {
            rasterized: 1,
            shifted: 0,
            reused: 5
        }
    );

    let mut skipped = original;
    skipped.id = FrameId(4);
    skipped.frame.damage = Damage::Rects {
        base: FrameId(3),
        rects: Box::new([]),
    };
    // The scene outlives a trim, so the first frame after it is as cheap.
    gpu.trim(Trim::Tiles);
    assert_tiles_equal(&mut gpu, &skipped);
    assert_eq!(gpu.tile_stats().rasterized, 1);
}

#[test]
fn a_new_size_of_an_image_is_drawn_over_the_last_frame() {
    let Some(mut gpu) = gpu() else { return };
    let (sender, inbox) = resource_channel();
    let [image, sized] = [ImageKey(1), ImageKey(2)];
    let put = |key, side: u32, color: [u8; 4]| ResourceUpdate::PutImage {
        key,
        bitmap: Bitmap {
            size: [side; 2],
            stride: side * 4,
            format: BitmapFormat::Rgba8SrgbPremultiplied,
            pixels: color.repeat((side * side) as usize).into(),
        },
    };
    let mut scene = Scene::new([64, 64], 1.0, PaintValues::default());
    let place = Rect::new(8.0, 8.0, 16.0, 16.0);
    scene.add(ROOT, place, PaintValues::default()).content = FragmentContent::Image {
        key: image,
        intrinsic_size: Size {
            width: 4.0,
            height: 4.0,
        },
    };
    let mut shows = |frame: &CommittedFrame, color| {
        assert_eq!(
            gpu.drain_resources(&inbox).unwrap(),
            frame.frame.resource_updates
        );
        let data = gpu.render_cached_rgba(frame).unwrap();
        assert_eq!(Pixels { width: 64, data }.at(16, 16), color);
    };
    let first = scene.commit(sender.send(put(image, 4, RED)).unwrap());
    shows(&first, RED);

    let blue = [0, 0, 255, 255];
    sender.send(put(sized, 16, blue)).unwrap();
    let seq = sender.send(ResourceUpdate::SizeImage { key: image, sized });
    let mut next = scene.commit(seq.unwrap());
    next.id = FrameId(2);
    next.frame.damage = frame_damage(&first, next.viewport, &next.frame, sender.changed());
    shows(&next, blue);
}

#[test]
fn effects_that_show_nothing_leave_the_tiles_alone() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([1100, 650], 1.0, solid(color(0.9, 0.9, 0.9)));
    let mut hidden = solid(color(1.0, 0.0, 0.0));
    hidden.properties.opacity = 0.0;
    scene.add(ROOT, Rect::new(40.0, 40.0, 50.0, 50.0), hidden);
    let mut faded = solid(color(0.0, 0.0, 1.0));
    faded.properties.opacity = 0.5;
    let away = scene
        .add(ROOT, Rect::new(40.0, 800.0, 50.0, 50.0), faded)
        .id;
    let frame = scene.commit(ResourceSeq(0));
    assert_tiles_equal(&mut gpu, &frame);
    gpu.render_cached(&frame).unwrap();
    assert_eq!(gpu.tile_stats().reused, 6);

    scene.tree.nodes.get_mut(&away).unwrap().border_box.origin.y = 500.0;
    let mut shown = scene.commit(ResourceSeq(0));
    shown.id = FrameId(2);
    assert_tiles_equal(&mut gpu, &shown);
    let pixels = Pixels {
        width: 1100,
        data: gpu.render_cached_rgba(&shown).unwrap(),
    };
    pixels.near(60, 520, [115, 115, 242, 255], 1);
    // A still effect is kept like everything else.
    assert_eq!(gpu.tile_stats().reused, 6);

    scene.tree.nodes.get_mut(&away).unwrap().border_box.origin.y = 800.0;
    let mut gone = scene.commit(ResourceSeq(0));
    gone.id = FrameId(3);
    assert_tiles_equal(&mut gpu, &gone);
    assert_eq!(gpu.tile_stats().rasterized, 2);
}

#[test]
fn a_change_beside_a_faded_box_draws_only_its_own_tiles() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([1100, 650], 1.0, solid(color(0.9, 0.9, 0.9)));
    let changed = Rect::new(39.0, 63.0, 40.0, 80.0);
    let changed = scene.add(ROOT, changed, solid(color(1.0, 0.0, 0.0))).id;
    let mut faded = solid(color(0.0, 0.0, 1.0));
    faded.properties.opacity = 0.5;
    let faded = scene
        .add(ROOT, Rect::new(700.0, 200.0, 50.0, 50.0), faded)
        .id;
    let mut previous = scene.commit(ResourceSeq(0));
    let mut update = |scene: &Scene, gpu: &mut StaticRenderer| {
        let mut next = scene.commit(ResourceSeq(0));
        next.id = FrameId(previous.id.0 + 1);
        next.frame.damage = frame_damage(&previous, next.viewport, &next.frame, ResourceSeq(0));
        assert_tiles_equal(gpu, &previous);
        assert_tiles_equal(gpu, &next);
        previous = next;
        gpu.tile_stats().rasterized
    };
    let style = |scene: &mut Scene, id, change: &dyn Fn(&mut PaintValues)| {
        change(Arc::make_mut(
            &mut scene.tree.nodes.get_mut(&id).unwrap().style,
        ));
    };
    let green = |values: &mut PaintValues| values.art.background_color = color(0.0, 1.0, 0.0);
    style(&mut scene, changed, &green);
    assert_eq!(update(&scene, &mut gpu), 1);
    style(&mut scene, faded, &green);
    assert_eq!(update(&scene, &mut gpu), 1);

    // A filter brings a change as far as it reaches.
    style(&mut scene, faded, &|values| {
        values.properties.filters = Box::new([Filter::Blur(4.0)])
    });
    assert_eq!(update(&scene, &mut gpu), 1);
    style(&mut scene, changed, &|values| {
        values.art.background_color = color(0.0, 0.0, 0.0)
    });
    assert_eq!(update(&scene, &mut gpu), 1);
    style(&mut scene, faded, &|values| {
        values.properties.filters = Box::new([Filter::Blur(70.0)])
    });
    assert_eq!(update(&scene, &mut gpu), 2);
}

/// `VELLIUM_GPU_SEEDS=100..200` runs other seeds than the usual few.
fn faded_seeds() -> std::ops::Range<u32> {
    let seeds = std::env::var("VELLIUM_GPU_SEEDS").unwrap_or_else(|_| "0..60".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    from.parse().unwrap()..to.parse().unwrap()
}

fn turned(angle: f32) -> Transform {
    let (sin, cos) = angle.sin_cos();
    Transform::Matrix([
        [cos, sin, 0.0, 0.0],
        [-sin, cos, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [10.0 * cos, 5.0, 0.0, 1.0],
    ])
}

#[test]
fn random_changes_among_faded_boxes_match_a_full_draw() {
    let Some(mut gpu) = gpu() else { return };
    let mut partial = 0;
    for seed in faded_seeds() {
        let mut state = 0x9e37_79b9_u32.wrapping_mul(seed + 1);
        let mut random = move |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state % below) as f32
        };
        let scale = [1.0, 1.25, 1.5][seed as usize % 3];
        let mut scene = Scene::new([1100, 650], scale, solid(color(0.9, 0.9, 0.9)));
        let mut ids = vec![ROOT];
        for _ in 0..30 {
            let mut style = solid(color(random(255) / 255.0, random(255) / 255.0, 0.3));
            style.box_paint.radii = [position(random(6) / 10.0, random(6) / 10.0); 4];
            if random(2) == 0.0 {
                style.properties.opacity = 0.25 + random(2) / 4.0;
            }
            if random(3) == 0.0 {
                style.properties.transform = Box::new([turned(random(628) / 100.0)]);
            }
            if random(4) == 0.0 {
                let inset = length(random(20));
                style.properties.clip = Some(Clip {
                    reference_box: GeometryBox::Border,
                    shape: ClipShape::Inset {
                        edges: Edges {
                            left: inset,
                            top: inset,
                            right: inset,
                            bottom: length(0.0),
                        },
                        radii: [position(0.2, 0.2); 4],
                    },
                });
            }
            let rect = Rect::new(
                random(900) + random(4) / 4.0,
                random(500) + random(4) / 4.0,
                random(200) + 1.0,
                random(120) + 1.0,
            );
            let parent = ids[random(ids.len() as u32) as usize];
            ids.push(scene.add(parent, rect, style).id);
        }
        let mut previous = scene.commit(ResourceSeq(0));
        assert_tiles_equal(&mut gpu, &previous);
        for step in 2..6 {
            let id = ids[random(ids.len() as u32 - 1) as usize + 1];
            let node = scene.tree.nodes.get_mut(&id).unwrap();
            let style = Arc::make_mut(&mut node.style);
            if style.properties.opacity != 1.0 && random(2) == 0.0 {
                style.properties.opacity = 0.2 + random(6) / 10.0;
            } else if !style.properties.transform.is_empty() && random(2) == 0.0 {
                style.properties.transform = Box::new([turned(random(628) / 100.0)]);
            } else {
                style.art.background_color = color(random(255) / 255.0, 0.5, random(255) / 255.0);
            }
            let mut next = scene.commit(ResourceSeq(0));
            next.id = FrameId(step);
            next.frame.damage = frame_damage(&previous, next.viewport, &next.frame, ResourceSeq(0));
            assert_tiles_equal(&mut gpu, &next);
            partial += usize::from(gpu.tile_stats().reused > 0);
            previous = next;
        }
    }
    let drawn = faded_seeds().len() * 4;
    assert!(partial > drawn / 2, "{partial} of {drawn} drawn in part");
}

fn random_filters(random: &mut impl FnMut(u32) -> f32) -> Box<[Filter]> {
    let filter = |random: &mut dyn FnMut(u32) -> f32| match random(7) as u32 {
        0..3 => Filter::Blur(random(40) / 4.0),
        3 | 4 => Filter::DropShadow(Shadow {
            offset: point(random(200) / 4.0 - 25.0, random(200) / 4.0 - 25.0),
            blur: random(20) / 4.0,
            spread: 0.0,
            color: color(random(2), 0.0, random(2)),
            inset: false,
        }),
        5 => Filter::Invert(random(5) / 4.0),
        _ => Filter::Saturate(random(8) / 4.0),
    };
    (0..=random(5) as u32 / 3).map(|_| filter(random)).collect()
}

const BLENDS: [BlendMode; 6] = [
    BlendMode::Normal,
    BlendMode::Multiply,
    BlendMode::Difference,
    BlendMode::ColorDodge,
    BlendMode::Luminosity,
    BlendMode::PlusLighter,
];

/// Blurs, shadows, backdrops and blend modes in each other and over each other,
/// with clips. A frame that draws a part of them has to show what they show
/// when all is drawn.
#[test]
fn random_changes_among_effects_match_a_full_draw() {
    let Some(mut gpu) = gpu() else { return };
    let (mut partial, mut drawn) = (0, 0);
    for seed in faded_seeds() {
        let mut state = 0x9e37_79b9_u32.wrapping_mul(seed + 1);
        let mut random = move |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state % below) as f32
        };
        let scale = [1.0, 1.25, 1.5, 2.0][seed as usize % 4];
        let mut scene = Scene::new([700, 300], scale, solid(color(0.9, 0.9, 0.9)));
        let [width, height] = [700.0 / scale as f32, 300.0 / scale as f32];
        let mut ids = vec![ROOT];
        // In every third scene the later boxes are over a blurred page, and
        // most changes are to them.
        let covered = seed % 3 == 0;
        let mut first = 1;
        for index in 0..8 + random(16) as usize {
            if covered && index == 6 {
                let mut style = solid(PaintColor::srgb(0.2, 0.3, 0.4, 0.3));
                style.properties.backdrop_filters = random_filters(&mut random);
                first = ids.len();
                let window = Rect::new(0.0, 0.0, width, height);
                ids.push(scene.add(ROOT, window, style).id);
            }
            let mut style = solid(color(random(255) / 255.0, random(255) / 255.0, 0.3));
            style.art.background_color.alpha = [1.0, 1.0, 0.5, 0.0][random(4) as usize];
            style.box_paint.radii = [position(random(6) / 10.0, random(6) / 10.0); 4];
            if random(4) == 0.0 {
                style.properties.opacity = 0.25 + random(2) / 4.0;
            }
            if random(4) == 0.0 {
                style.properties.filters = random_filters(&mut random);
            }
            if random(4) == 0.0 {
                style.properties.backdrop_filters = random_filters(&mut random);
            }
            if random(6) == 0.0 {
                style.properties.blend = BLENDS[random(6) as usize];
            }
            if random(5) == 0.0 {
                style.properties.transform = Box::new([turned(random(628) / 100.0)]);
            }
            if random(6) == 0.0 {
                let points = [[0.0, 0.1], [0.9, 0.0], [1.0, 0.8], [0.3, 1.0]];
                style.properties.clip = Some(Clip {
                    reference_box: GeometryBox::Border,
                    shape: ClipShape::Polygon {
                        points: points.map(|[x, y]| position(x, y)).into(),
                        fill_rule: FillRule::NonZero,
                    },
                });
            } else if random(6) == 0.0 {
                let inset = length(random(20));
                style.properties.clip = Some(Clip {
                    reference_box: GeometryBox::Border,
                    shape: ClipShape::Inset {
                        edges: Edges {
                            left: inset,
                            top: inset,
                            right: inset,
                            bottom: length(0.0),
                        },
                        radii: [position(0.2, 0.2); 4],
                    },
                });
            }
            let most = if random(5) == 0.0 { 1.0 } else { 0.25 };
            let rect = Rect::new(
                random(width as u32) - 20.0 + random(4) / 4.0,
                random(height as u32) - 20.0 + random(4) / 4.0,
                random((width * most) as u32) + 1.0,
                random((height * most) as u32) + 1.0,
            );
            let parents = if covered && index >= 6 {
                &ids[first..]
            } else {
                &ids
            };
            let parent = parents[random(parents.len() as u32) as usize];
            let id = if random(5) == 0.0 {
                clip_box(&mut scene, parent, rect, style)
            } else {
                scene.add(parent, rect, style).id
            };
            ids.push(id);
        }
        let mut previous = scene.commit(ResourceSeq(0));
        if let Some(differences) = tile_differences(&mut gpu, &previous) {
            panic!("seed {seed}: {differences}");
        }
        let mut id = ids[ids.len() - 1];
        for step in 2..8 {
            if random(2) == 0.0 {
                let first = if random(4) == 0.0 { 1 } else { first };
                id = ids[first + random((ids.len() - first) as u32) as usize];
            }
            let node = scene.tree.nodes.get_mut(&id).unwrap();
            let style = Arc::make_mut(&mut node.style);
            match random(8) as u32 {
                0 if style.properties.opacity != 1.0 => {
                    style.properties.opacity = 0.2 + random(6) / 10.0;
                }
                1 if !style.properties.transform.is_empty() => {
                    style.properties.transform = Box::new([turned(random(628) / 100.0)]);
                }
                2 if !style.properties.filters.is_empty() => {
                    style.properties.filters = random_filters(&mut random);
                }
                3 if !style.properties.backdrop_filters.is_empty() => {
                    style.properties.backdrop_filters = random_filters(&mut random);
                }
                4 if style.properties.blend != BlendMode::Normal => {
                    style.properties.blend = BLENDS[1 + random(5) as usize];
                }
                5 => node.border_box.origin.x += random(60) - 30.0,
                6 => style.art.background_color.alpha = random(3) / 2.0,
                _ => {
                    let [red, blue] = [random(255) / 255.0, random(255) / 255.0];
                    style.art.background_color = color(red, 0.5, blue);
                }
            }
            let mut next = scene.commit(ResourceSeq(0));
            next.id = FrameId(step);
            next.frame.damage = frame_damage(&previous, next.viewport, &next.frame, ResourceSeq(0));
            if let Some(differences) = tile_differences(&mut gpu, &next) {
                panic!("seed {seed}, frame {step}: {differences}");
            }
            partial += usize::from(gpu.tile_stats().reused > 0);
            drawn += 1;
            previous = next;
        }
    }
    assert!(partial > drawn / 3, "{partial} of {drawn} drawn in part");
}

/// A change in a dialog takes the blurred page from the frame before, so every
/// change to that page has to show under the same place of the dialog.
#[test]
fn a_dialog_over_a_blurred_page_shows_what_changes_under_it() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([1100, 650], 1.0, solid(color(0.9, 0.9, 0.9)));
    let place = Rect::new(500.0, 300.0, 60.0, 40.0);
    let under = scene.add(ROOT, place, solid(color(1.0, 0.0, 0.0))).id;
    let mut style = solid(color(0.0, 0.0, 1.0));
    style.properties.opacity = 0.5;
    let faded = scene.add(ROOT, place, style).id;
    let mut style = solid(PaintColor::srgb(1.0, 1.0, 1.0, 0.2));
    style.properties.backdrop_filters = Box::new([Filter::Blur(6.0)]);
    let cover = scene
        .add(ROOT, Rect::new(0.0, 0.0, 1100.0, 650.0), style)
        .id;
    let mut style = solid(color(0.0, 0.0, 0.0));
    style.properties.opacity = 0.5;
    let button = scene.add(cover, place, style).id;
    let mut previous = scene.commit(ResourceSeq(0));
    assert_tiles_equal(&mut gpu, &previous);
    let shade = |values: &mut PaintValues, step: u32| {
        values.art.background_color = color(step as f32 / 20.0, 1.0, 0.0);
    };
    let fade = |values: &mut PaintValues, step: u32| {
        values.properties.opacity = step as f32 / 20.0;
    };
    let blur = |values: &mut PaintValues, step: u32| {
        values.properties.backdrop_filters = Box::new([Filter::Blur(step as f32)]);
    };
    type Change<'a> = &'a dyn Fn(&mut PaintValues, u32);
    let changes: [(_, Change<'_>); 17] = [
        (button, &shade),
        (button, &shade),
        (under, &shade),
        (under, &shade),
        (button, &fade),
        (button, &shade),
        (faded, &fade),
        (faded, &fade),
        (button, &shade),
        (button, &fade),
        (cover, &blur),
        (cover, &blur),
        (button, &shade),
        (button, &shade),
        (cover, &shade),
        (button, &shade),
        (button, &shade),
    ];
    for (step, (id, change)) in (2..).zip(changes) {
        let style = &mut scene.tree.nodes.get_mut(&id).unwrap().style;
        change(Arc::make_mut(style), step);
        let mut next = scene.commit(ResourceSeq(0));
        next.id = FrameId(step.into());
        next.frame.damage = frame_damage(&previous, next.viewport, &next.frame, ResourceSeq(0));
        if let Some(differences) = tile_differences(&mut gpu, &next) {
            panic!("frame {step}: {differences}");
        }
        previous = next;
    }
}

/// The thumb is in a box with a shadow filter and under a blurred bar, and
/// changes its color under the pointer.
#[test]
fn a_hovered_scrollbar_shows_through_the_effects_around_it() {
    use vellium_types::fragment::{
        ScrollbarAppearance, ScrollbarPart, ScrollbarPartState as State,
    };
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([1100, 650], 1.0, solid(color(0.9, 0.9, 0.9)));
    let mut style = solid(color(1.0, 1.0, 1.0));
    style.properties.filters = Box::new([Filter::DropShadow(Shadow {
        offset: point(60.0, 0.0),
        blur: 3.0,
        spread: 0.0,
        color: color(1.0, 0.0, 0.0),
        inset: false,
    })]);
    let around = scene
        .add(ROOT, Rect::new(20.0, 20.0, 80.0, 200.0), style)
        .id;
    let mut style = PaintValues::default();
    style.box_paint.scrollbars = Some(Arc::new(ScrollbarAppearance {
        theme: vellium_types::engine::ScrollbarTheme::Fluent,
        overlay: false,
        left: false,
        thin: false,
        thickness: [0.0, 15.0],
        colors: Some([color(0.2, 0.2, 0.8), color(0.8, 0.8, 0.8)]),
        custom: None,
    }));
    let rect = Rect::new(110.0, 20.0, 60.0, 200.0);
    let scroller = scene.add(around, rect, style);
    scroller.scroll = Some(Box::new(ScrollFrame {
        owner: scroller.owner,
        offset: Point::default(),
        generation: 0,
        moved: Default::default(),
        scrollport: Rect::new(110.0, 20.0, 45.0, 200.0),
        content: Rect::new(110.0, 20.0, 45.0, 400.0),
        pixel: [0.0; 2],
        gutter: Edges {
            right: 15.0,
            ..Default::default()
        },
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
    }));
    let mut style = solid(PaintColor::srgb(1.0, 1.0, 1.0, 0.3));
    style.properties.backdrop_filters = Box::new([Filter::Blur(5.0)]);
    scene.add(ROOT, Rect::new(0.0, 60.0, 1100.0, 40.0), style);
    let mut frame = scene.commit(ResourceSeq(0));
    let mut last = Vec::new();
    for state in [State::Rest, State::Hover, State::Rest] {
        let interaction = &mut frame.frame.property_trees.scrolls[1].scrollbar_interaction[1];
        interaction.part = Some(ScrollbarPart::Thumb);
        interaction.state = state;
        assert_tiles_equal(&mut gpu, &frame);
        assert!(last.is_empty() || gpu.tile_stats().rasterized == 1);
        let shown = gpu.render_cached_rgba(&frame).unwrap();
        assert!(shown != last, "{state:?} shows");
        last = shown;
    }
    // The thumb goes on while the content waits for its document.
    for y in [60.0, 150.0] {
        frame.frame.property_trees.scrolls[1].waits = Some(vellium_paint::Wait {
            drawn: Point::default(),
            target: Point { x: 0.0, y },
        });
        assert_tiles_equal(&mut gpu, &frame);
        assert_eq!(gpu.tile_stats().rasterized, 1);
        let shown = gpu.render_cached_rgba(&frame).unwrap();
        assert!(shown != last, "the thumb at {y} shows");
        last = shown;
    }
}

/// Boxes that turn and move in depth, in contexts of their own and in each
/// other's. A box that moves can bring others to the front.
#[test]
fn random_moves_in_a_3d_space_match_a_full_draw() {
    let Some(mut gpu) = gpu() else { return };
    let (mut partial, mut drawn) = (0, 0);
    for seed in faded_seeds() {
        let mut state = 0x9e37_79b9_u32.wrapping_mul(seed + 1);
        let mut random = move |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state % below) as f32
        };
        let place = |random: &mut dyn FnMut(u32) -> f32| -> Box<[Transform]> {
            let (sin, cos) = (random(5) / 5.0).sin_cos();
            let [x, y, z] = [
                random(40) - 20.0,
                random(40) - 20.0,
                random(9) * 10.0 - 40.0,
            ];
            Box::new([Transform::Matrix(if random(2) == 0.0 {
                [
                    [cos, 0.0, -sin, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [sin, 0.0, cos, 0.0],
                    [x, y, z, 1.0],
                ]
            } else {
                [
                    [1.0, 0.0, 0.0, 0.0],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [x, y, z, 1.0],
                ]
            })])
        };
        let mut scene = Scene::new([1100, 300], 1.0, solid(color(0.9, 0.9, 0.9)));
        let mut ids = Vec::new();
        for _ in 0..4 {
            let mut style = PaintValues::default();
            style.properties.preserve_3d = random(4) != 0.0;
            if random(2) == 0.0 {
                style.properties.perspective = Some(300.0 + random(300));
            }
            let mut parents = vec![
                scene
                    .add(
                        ROOT,
                        Rect::new(random(900), random(200), 150.0, 100.0),
                        style,
                    )
                    .id,
            ];
            for _ in 0..2 + random(5) as u32 {
                let parent = parents[random(parents.len() as u32) as usize];
                let at = scene.tree.nodes[&parent].border_box.origin;
                let rect = Rect::new(
                    at.x + random(60),
                    at.y + random(60),
                    20.0 + random(80),
                    20.0 + random(60),
                );
                let mut style = solid(color(random(255) / 255.0, random(255) / 255.0, 0.3));
                style.properties.transform = place(&mut random);
                style.properties.preserve_3d = random(3) == 0.0;
                if random(6) == 0.0 {
                    style.properties.opacity = 0.5;
                }
                let id = scene.add(parent, rect, style).id;
                parents.push(id);
                ids.push(id);
            }
        }
        let mut previous = scene.commit(ResourceSeq(0));
        for step in 2..9 {
            let id = ids[random(ids.len() as u32) as usize];
            let node = scene.tree.nodes.get_mut(&id).unwrap();
            let style = Arc::make_mut(&mut node.style);
            match random(5) as u32 {
                0 => node.border_box.size.width = 20.0 + random(80),
                2 => style.properties.preserve_3d ^= true,
                1 => style.art.background_color = color(random(255) / 255.0, 0.5, 0.5),
                _ => style.properties.transform = place(&mut random),
            }
            let mut next = scene.commit(ResourceSeq(0));
            next.id = FrameId(step);
            next.frame.damage = frame_damage(&previous, next.viewport, &next.frame, ResourceSeq(0));
            if let Some(differences) = tile_differences(&mut gpu, &next) {
                panic!("seed {seed}, frame {step}: {differences}");
            }
            partial += usize::from(gpu.tile_stats().reused > 0);
            drawn += 1;
            previous = next;
        }
    }
    assert!(partial > drawn / 2, "{partial} of {drawn} drawn in part");
}

/// What is outside the viewport is left out before anything is prepared, so a
/// larger viewport has to show the same pixels where the two overlap.
#[test]
fn leaving_out_what_is_out_of_view_changes_no_pixel_in_view() {
    let Some(mut gpu) = gpu() else { return };
    for seed in 0..24_u32 {
        let mut random = {
            let mut state = 0x9e37_79b9_u32.wrapping_mul(seed + 1);
            move |below: u32| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state % below) as f32
            }
        };
        let mut scene = Scene::new([300, 200], 1.0, solid(color(0.9, 0.9, 0.9)));
        for _ in 0..60 {
            let mut style = solid(color(random(255) / 255.0, random(255) / 255.0, 0.3));
            style.box_paint.radii = [position(random(6) / 10.0, random(6) / 10.0); 4];
            if random(3) == 0.0 {
                style.art.box_shadows = Box::new([Shadow {
                    offset: point(random(60) - 30.0, random(60) - 30.0),
                    blur: random(30),
                    spread: random(12),
                    color: color(0.0, 0.0, 0.0),
                    inset: random(4) == 0.0,
                }]);
            }
            if random(3) == 0.0 {
                let (sin, cos) = (random(628) / 100.0).sin_cos();
                style.properties.transform = Box::new([Transform::Matrix([
                    [cos, sin, 0.0, 0.0],
                    [-sin, cos, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [random(80) - 40.0, random(80) - 40.0, 0.0, 1.0],
                ])]);
            }
            if random(8) == 0.0 {
                style.properties.opacity = 0.5;
            }
            let rect = Rect::new(
                random(500) - 100.0 + random(4) / 4.0,
                random(400) - 100.0 + random(4) / 4.0,
                random(90) + 1.0,
                random(90) + 1.0,
            );
            scene.add(ROOT, rect, style);
        }
        let seen = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
        scene.viewport.device = [900, 800];
        scene.viewport.css = Size {
            width: 900.0,
            height: 800.0,
        };
        let larger = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
        let different = (0..200)
            .flat_map(|y| (0..300).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let (a, b) = (seen.at(x, y), larger.at(x, y));
                a.iter().zip(b).any(|(a, b)| a.abs_diff(b) > 1)
            })
            .collect::<Vec<_>>();
        assert!(different.is_empty(), "seed {seed}: {different:?}");
    }
}

#[test]
fn rectangular_static_scroll_reuses_tiles_above_the_exposed_strip() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([1100, 650], 1.0, solid(color(0.9, 0.9, 0.9)));
    let root = scene.tree.nodes.get_mut(&ROOT).unwrap();
    root.scroll = Some(Box::new(ScrollFrame {
        owner: root.owner,
        offset: Point::default(),
        generation: 0,
        moved: Default::default(),
        scrollport: root.border_box,
        content: Rect::new(0.0, 0.0, 1100.0, 800.0),
        pixel: [0.0; 2],
        gutter: Default::default(),
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
    }));
    for y in [10.0, 500.0, 538.0, 643.0, 667.0] {
        scene.add(
            ROOT,
            Rect::new(47.0, y, 1050.0, 18.0),
            solid(color(0.8, 0.1, 0.3)),
        );
    }
    let mut frame = scene.commit(ResourceSeq(0));
    gpu.render_cached(&frame).unwrap();
    frame.frame.property_trees.scrolls[1].initial_offset.y = 40.0;
    frame.frame.property_trees.scrolls[1].generation = 1;
    frame.frame.property_trees.scrolls[1].moved.y = 40.0;
    assert_tiles_equal(&mut gpu, &frame);
    assert_eq!(
        gpu.tile_stats(),
        TileStats {
            rasterized: 3,
            shifted: 6,
            reused: 0
        }
    );

    frame.frame.property_trees.scrolls[1].initial_offset.y = 40.5;
    frame.frame.property_trees.scrolls[1].generation = 2;
    assert_tiles_equal(&mut gpu, &frame);
    assert_eq!(gpu.tile_stats().rasterized, 6);

    // A diagonal scroll can copy an overlay out of the rightmost column
    // into the middle tile. The left tile's source and destination are clear.
    let root = scene.tree.nodes.get_mut(&ROOT).unwrap();
    Arc::make_mut(&mut root.style).box_paint.scrollbars =
        Some(Arc::new(vellium_types::fragment::ScrollbarAppearance {
            theme: vellium_types::engine::ScrollbarTheme::MacOverlay,
            overlay: true,
            left: false,
            thin: false,
            thickness: [0., 15.],
            colors: None,
            custom: None,
        }));
    let port = root.scroll.as_mut().unwrap();
    port.scroll_x = true;
    port.content.size.width = 1500.;
    let mut frame = scene.commit(ResourceSeq(0));
    let scroll = &mut frame.frame.property_trees.scrolls[1];
    scroll.scrollbar_interaction[1].overlay_opacity = 1.;
    gpu.render_cached(&frame).unwrap();
    frame.frame.property_trees.scrolls[1].initial_offset = Point { x: 64., y: 40. };
    assert_tiles_equal(&mut gpu, &frame);
    assert_eq!(
        gpu.tile_stats(),
        TileStats {
            rasterized: 5,
            shifted: 6,
            reused: 0
        }
    );
}

#[test]
fn a_long_page_scrolled_by_device_pixels_shifts_its_tiles_at_a_fractional_scale() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([1100, 650], 1.25, solid(color(0.9, 0.9, 0.9)));
    let root = scene.tree.nodes.get_mut(&ROOT).unwrap();
    let port = root.border_box;
    root.scroll = Some(Box::new(ScrollFrame {
        owner: root.owner,
        offset: Point::default(),
        generation: 0,
        moved: Default::default(),
        scrollport: port,
        content: Rect::new(0.0, 0.0, port.size.width, 60000.0),
        pixel: [0.0; 2],
        gutter: Default::default(),
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
    }));
    scene.add(
        ROOT,
        Rect::new(40.0, 50100.0, 600.0, 20.0),
        solid(color(0.8, 0.1, 0.3)),
    );
    let mut frame = scene.commit(ResourceSeq(0));
    for step in 0..4 {
        let scroll = &mut frame.frame.property_trees.scrolls[1];
        scroll.initial_offset.y = (62500.0 + 7.0 * step as f32) / 1.25;
        scroll.generation = step;
        gpu.render_cached(&frame).unwrap();
        assert!(step == 0 || gpu.tile_stats().shifted > 0, "step {step}");
        assert_tiles_equal(&mut gpu, &frame);
    }
}

#[test]
fn filter_composition_applies_the_effect_clip_after_blur() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([37, 29], 1.0, PaintValues::default());
    let mut filtered = solid(PaintColor::BLACK);
    filtered.properties.filters = Box::new([Filter::Blur(2.0)]);
    filtered.properties.clip = Some(Clip {
        reference_box: GeometryBox::Border,
        shape: ClipShape::Inset {
            edges: Edges {
                left: length(10.0),
                ..Default::default()
            },
            radii: Default::default(),
        },
    });
    scene.add(ROOT, Rect::new(3.0, 4.0, 26.0, 21.0), filtered);
    let rgba = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
    assert_eq!(rgba.at(12, 13), WHITE);
    assert_eq!(rgba.at(13, 13), [0, 0, 0, 255]);
    assert_ne!(rgba.at(28, 13), [0, 0, 0, 255]);
    assert_eq!(rgba.at(29, 13), WHITE);
}

#[test]
fn a_context_in_a_flat_box_sorts_on_its_own_and_moves_as_one_plane() {
    let Some(mut gpu) = gpu() else { return };
    let near = |z: f32, style: PaintValues| {
        let mut style = style;
        style.properties.transform = Box::new([Transform::Translate {
            xy: Default::default(),
            z,
        }]);
        style
    };
    let deep = || {
        let mut style = PaintValues::default();
        style.properties.preserve_3d = true;
        style
    };
    let mut scene = Scene::new([40, 20], 1.0, PaintValues::default());
    let area = Rect::new(0.0, 0.0, 40.0, 20.0);
    let outer = scene.add(ROOT, area, deep()).id;
    // A flat box with a context in it, before a box that is nearer than the
    // flat box and further than what is in it.
    let flat = scene.add(outer, area, near(5.0, PaintValues::default())).id;
    let inner = scene.add(flat, area, deep()).id;
    let red = solid(color(1.0, 0.0, 0.0));
    let blue = solid(color(0.0, 0.0, 1.0));
    scene.add(inner, Rect::new(0.0, 0.0, 20.0, 20.0), near(50.0, red));
    scene.add(inner, Rect::new(10.0, 0.0, 20.0, 20.0), near(40.0, blue));
    let black = solid(color(0.0, 0.0, 0.0));
    scene.add(outer, Rect::new(0.0, 10.0, 40.0, 10.0), near(10.0, black));
    let rgba = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
    assert_eq!(rgba.at(5, 5), RED);
    assert_eq!(rgba.at(15, 5), RED);
    assert_eq!(rgba.at(25, 5), BLUE);
    assert_eq!(rgba.at(15, 15), [0, 0, 0, 255]);
}

#[test]
fn boxes_in_one_tilted_plane_keep_their_paint_order() {
    let Some(mut gpu) = gpu() else { return };
    let (sin, cos) = 0.7_f32.sin_cos();
    let mut card = solid(color(1.0, 0.0, 0.0));
    card.properties.preserve_3d = true;
    card.properties.transform = Box::new([Transform::Matrix([
        [cos, 0.0, -sin, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [sin, 0.0, cos, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ])]);
    let mut scene = Scene::new([80, 40], 1.0, PaintValues::default());
    let card = scene.add(ROOT, Rect::new(0.0, 0.0, 80.0, 40.0), card).id;
    // One on each side of the axis, so that the middle of one is behind the
    // middle of the card.
    for (x, fill) in [(10.0, [0.0, 0.0, 1.0]), (50.0, [0.0, 0.0, 0.0])] {
        let mut label = solid(color(fill[0], fill[1], fill[2]));
        label.properties.transform = Box::new([scale(1.1, 1.1)]);
        scene.add(card, Rect::new(x, 10.0, 20.0, 20.0), label);
    }
    let rgba = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
    let across = |x: f32| (40.0 + (x - 40.0) * cos) as usize;
    assert_eq!(rgba.at(across(20.0), 20), BLUE);
    assert_eq!(rgba.at(across(40.0), 20), RED);
    assert_eq!(rgba.at(across(60.0), 20), [0, 0, 0, 255]);
}

#[test]
fn crossing_preserved_planes_draw_in_css_paint_order() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([43, 35], 1.0, PaintValues::default());
    let mut preserve = PaintValues::default();
    preserve.properties.preserve_3d = true;
    let group = scene
        .add(ROOT, Rect::new(0.0, 0.0, 35.0, 25.0), preserve)
        .id;
    let mut flat = solid(color(1.0, 0.0, 0.0));
    flat.properties.transform = Box::new([scale(1.0, 1.0)]);
    scene.add(group, Rect::new(2.0, 4.0, 20.0, 10.0), flat);
    let mut crossing = solid(color(0.0, 0.0, 1.0));
    crossing.properties.transform_origin = position(0.0, 0.0);
    crossing.properties.transform = Box::new([Transform::Matrix([
        [1.0, 0.0, 1.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, -12.0, 1.0],
    ])]);
    scene.add(group, Rect::new(5.0, 5.0, 20.0, 10.0), crossing);
    assert_eq!(
        scene.render(&mut gpu, ResourceSeq(0)).unwrap().at(6, 6),
        BLUE
    );
    assert_eq!(
        scene.render(&mut gpu, ResourceSeq(0)).unwrap().at(6, 6),
        BLUE
    );
}

#[test]
fn shared_fractional_box_edges_snap_to_physical_pixels() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([37, 30], 1.5, PaintValues::default());
    let a = Rect::new(2.0, 2.0, 5.2, 7.2);
    let b = Rect::new(a.max_x(), 2.0, 6.0, 7.2);
    scene.add(ROOT, a, solid(color(1.0, 0.0, 0.0)));
    let mut bordered = solid(color(0.0, 0.0, 1.0));
    bordered.box_paint.border.bottom = BorderSide {
        style: BorderStyle::Solid,
        color: color(1.0, 0.0, 0.0),
    };
    scene.add(ROOT, b, bordered).border.bottom = 2.0 / 1.5;
    let mut rounded = solid(color(1.0, 0.0, 0.0));
    rounded.box_paint.radii = [position(0.25, 0.25); 4];
    scene.add(ROOT, Rect::new(2.3, 11.0, 6.0, 7.0), rounded);
    let rgba = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
    assert_eq!(rgba.at(10, 6), RED);
    assert_eq!(rgba.at(11, 6), BLUE);
    assert_eq!(rgba.at(15, 11), BLUE);
    assert_eq!(rgba.at(15, 12), RED);
    assert_eq!(rgba.at(15, 13), RED);
    assert_eq!(rgba.at(15, 14), WHITE);
    assert_eq!(rgba.at(2, 21), WHITE);
    assert_eq!(rgba.at(3, 21), RED);
}

#[test]
fn square_borders_fit_dashes_and_share_corner_dots() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([110, 83], 1.0, PaintValues::default());
    for (y, style, width) in [
        (2.0, BorderStyle::Dashed, 10.0),
        (44.0, BorderStyle::Dotted, 6.0),
    ] {
        let side = BorderSide {
            style,
            color: color(1.0, 0.0, 0.0),
        };
        let mut paint = PaintValues::default();
        paint.box_paint.border = Edges {
            top: side,
            right: side,
            bottom: side,
            left: side,
        };
        scene
            .add(ROOT, Rect::new(2.0, y, 104.0, 36.0), paint)
            .border = Edges {
            top: width,
            right: width,
            bottom: width,
            left: width,
        };
    }

    let rgba = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
    assert_eq!(rgba.at(21, 6), RED);
    assert_eq!(rgba.at(22, 6), WHITE);
    assert_eq!(rgba.at(29, 6), WHITE);
    assert_eq!(rgba.at(30, 6), RED);
    assert_eq!(rgba.at(4, 46), RED);
    assert_eq!(rgba.at(9, 46), WHITE);
    assert_eq!(rgba.at(17, 46), RED);
}

#[test]
fn fractional_rounded_borders_snap_to_single_device_rows() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([68, 52], 1.0, PaintValues::default());
    let mut button = solid(color(1.0, 0.0, 0.0));
    button.box_paint.radii = [Position2D {
        x: length(8.0),
        y: length(8.0),
    }; 4];
    let side = BorderSide {
        style: BorderStyle::Solid,
        color: color(0.0, 0.0, 1.0),
    };
    button.box_paint.border = Edges {
        top: side,
        right: side,
        bottom: side,
        left: side,
    };
    let bounds = Rect::new(9.2, 4.4, 48.0, 29.0);
    let fragment = scene.add(ROOT, bounds, button);
    fragment.border = Edges {
        top: 1.0,
        right: 1.0,
        bottom: 1.0,
        left: 1.0,
    };
    let visible = scene.commit(ResourceSeq(0));
    let hit = vellium_paint::HitSnapshot::new(&visible);
    // As in Chromium, a hit takes the pixel from the point on.
    assert!(vellium_paint::hit_test(&hit, point(31.0, 3.3)).is_none());
    assert!(vellium_paint::hit_test(&hit, point(31.0, 4.5)).is_some());
    let image = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
    assert_eq!(image.at(31, 3), WHITE);
    assert_eq!(image.at(31, 4), BLUE);
    assert_eq!(image.at(31, 5), RED);
    assert_eq!(image.at(31, 31), RED);
    assert_eq!(image.at(31, 32), BLUE);
    assert_eq!(image.at(31, 33), WHITE);
}

#[test]
fn box_edges_and_clips_round_half_pixels_up_without_moving_hits() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([68, 52], 1.0, PaintValues::default());
    let side = BorderSide {
        style: BorderStyle::Solid,
        color: color(0.0, 0.0, 1.0),
    };
    let mut paint = solid(color(1.0, 0.0, 0.0));
    paint.box_paint.radii = [Position2D {
        x: length(6.0),
        y: length(6.0),
    }; 4];
    paint.box_paint.border.left = side;
    paint.box_paint.border.right = side;
    let fragment = scene.add(ROOT, Rect::new(9.5, 4.0, 48.0, 24.0), paint);
    fragment.border.left = 1.0;
    fragment.border.right = 1.0;
    let mut clipped = solid(color(1.0, 0.0, 0.0));
    clipped.properties.clip = Some(Clip {
        reference_box: GeometryBox::Border,
        shape: ClipShape::Inset {
            edges: Edges {
                left: length(0.5),
                right: length(0.5),
                ..Default::default()
            },
            radii: Default::default(),
        },
    });
    scene.add(ROOT, Rect::new(9.0, 30.0, 49.0, 15.0), clipped);
    let frame = scene.commit(ResourceSeq(0));
    let hit = vellium_paint::HitSnapshot::new(&frame);
    // As in Chromium, a box takes the pixels it touches and a clip path does not.
    for (y, outside) in [(17.0, 8.4), (37.0, 9.25)] {
        assert!(vellium_paint::hit_test(&hit, point(outside, y)).is_none());
        assert!(vellium_paint::hit_test(&hit, point(9.75, y)).is_some());
    }
    let pixels = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
    assert_eq!(
        [9, 10, 11, 56, 57, 58].map(|x| pixels.at(x, 17)),
        [WHITE, BLUE, RED, RED, BLUE, WHITE,]
    );
    assert_eq!(
        [9, 10, 57, 58].map(|x| pixels.at(x, 37)),
        [WHITE, RED, RED, WHITE]
    );
}

#[test]
fn scaled_replaced_images_match_software_bilinear_weights() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([20, 28], 1.0, PaintValues::default());
    let key = ImageKey(1);
    for (i, image_rendering) in [
        ImageRendering::Auto,
        ImageRendering::Smooth,
        ImageRendering::HighQuality,
        ImageRendering::Pixelated,
        ImageRendering::CrispEdges,
    ]
    .into_iter()
    .enumerate()
    {
        let paint = PaintValues {
            image_rendering,
            ..PaintValues::default()
        };
        scene
            .add(ROOT, Rect::new(2.0, (i * 5 + 2) as f32, 13.0, 3.0), paint)
            .content = FragmentContent::Image {
            key,
            intrinsic_size: Size {
                width: 2.0,
                height: 1.0,
            },
        };
    }
    let (sender, receiver) = resource_channel();
    let prefix = sender
        .send(ResourceUpdate::PutImage {
            key,
            bitmap: Bitmap {
                size: [2, 1],
                stride: 8,
                format: BitmapFormat::Rgba8SrgbPremultiplied,
                pixels: [255, 0, 0, 255, 0, 0, 255, 255].into(),
            },
        })
        .unwrap();

    gpu.drain_resources(&receiver).unwrap();
    let rgba = scene.render(&mut gpu, prefix).unwrap();
    for y in [3, 8, 13] {
        rgba.near(7, y, [175, 0, 80, 255], 1);
    }
    for y in [18, 23] {
        assert_eq!(rgba.at(7, y), RED);
        assert_eq!(rgba.at(9, y), BLUE);
    }
}

#[test]
fn text_shadows_use_glyph_coverage_and_draw_the_first_shadow_on_top() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([35, 22], 1.0, PaintValues::default());
    let mut style = PaintValues::default();
    style.art.color = PaintColor::TRANSPARENT;
    let shadow = Shadow {
        offset: point(9.0, 4.0),
        blur: 0.0,
        spread: 0.0,
        color: color(1.0, 0.0, 0.0),
        inset: false,
    };
    style.art.text_shadows = Box::new([
        shadow,
        Shadow {
            color: color(0.0, 0.0, 1.0),
            ..shadow
        },
    ]);
    let fragment = scene.add(ROOT, Rect::new(2.0, 2.0, 10.0, 10.0), style);
    fragment.kind = FragmentKind::Text;
    let position = point(4.0, 8.0);
    let font = FontInstanceId(1);
    fragment.content = FragmentContent::Text(Box::new([PositionedRun {
        outlines: None,
        filled: false,
        font,
        scale: 1.0,
        baseline: 8.0,
        bidi_level: 0,
        source_ranges: Default::default(),
        decoration_spans: Box::new([]),
        glyphs: Box::new([PositionedGlyph {
            glyph_id: 1,
            position,
            cluster: 0,
        }]),
    }]));
    let (sender, receiver) = resource_channel();
    let prefix = sender
        .send(ResourceUpdate::PutGlyph {
            key: GlyphKey::for_position(font, 1, position, 1.0),
            bitmap: Bitmap {
                size: [3, 3],
                stride: 3,
                format: BitmapFormat::R8Coverage,
                pixels: [255; 9].into(),
            },
            bearing: [0, 3],
            enlarged: 1.0,
        })
        .unwrap();
    gpu.drain_resources(&receiver).unwrap();
    let rgba = scene.render(&mut gpu, prefix).unwrap();
    assert_eq!(rgba.at(5, 6), WHITE);
    assert_eq!(rgba.at(14, 10), RED);
    assert_eq!(rgba.at(16, 10), WHITE);
}

#[test]
fn glyphs_made_for_a_transform_land_on_whole_pixels_and_can_be_sent_again() {
    let Some(mut gpu) = gpu() else { return };
    let font = FontInstanceId(1);
    let at = point(6.1, 7.0);
    // A checkerboard shows any blending between texels.
    let texels = [255, 0, 255, 0, 255, 0, 255, 0, 255];
    let scene = |dpr: f64, scale: f32, transform: Transform| {
        let mut scene = Scene::new([60, 60], dpr, PaintValues::default());
        let mut style = PaintValues::default();
        style.properties.transform = Box::new([transform]);
        let rect = Rect::new(2.3, 1.7, 14.0, 14.0);
        let parent = scene.add(ROOT, rect, style).id;
        let text = scene.add(parent, rect, PaintValues::default());
        text.kind = FragmentKind::Text;
        text.content = FragmentContent::Text(Box::new([PositionedRun {
            outlines: None,
            filled: false,
            font,
            scale,
            baseline: at.y,
            bidi_level: 0,
            source_ranges: Default::default(),
            decoration_spans: Box::new([]),
            glyphs: Box::new([PositionedGlyph {
                glyph_id: 1,
                position: at,
                cluster: 0,
            }]),
        }]));
        scene
    };
    let (sender, receiver) = resource_channel();
    let put = |dpr: f64| {
        let position = GlyphKey::snap(at, dpr);
        let key = GlyphKey::for_position(font, 1, position, dpr);
        let bitmap = Bitmap {
            size: [3, 3],
            stride: 3,
            format: BitmapFormat::R8Coverage,
            pixels: texels.into(),
        };
        let bearing = [0, 3];
        let update = ResourceUpdate::PutGlyph {
            key,
            bitmap,
            bearing,
            enlarged: 1.0,
        };
        (key, sender.send(update).unwrap())
    };
    for (dpr, scale) in [(1.0, 2.0), (1.5, 2.0), (1.25, 1.3), (1.0, 0.7)] {
        let scaled = Transform::Scale {
            x: scale,
            y: scale,
            z: 1.0,
        };
        let (_, prefix) = put(dpr * f64::from(scale));
        gpu.drain_resources(&receiver).unwrap();
        let rgba = scene(dpr, scale, scaled).render(&mut gpu, prefix).unwrap();
        let ink: Vec<_> = (0..60)
            .flat_map(|y| (0..60).map(move |x| (x, y)))
            .filter(|&(x, y)| rgba.at(x, y) != WHITE)
            .collect();
        let (left, top) = ink[0];
        let expected = [(0, 0), (2, 0), (1, 1), (0, 2), (2, 2)];
        assert_eq!(
            ink,
            expected.map(|(x, y)| (left + x, top + y)),
            "{dpr} {scale}"
        );
        for (x, y) in ink {
            assert_eq!(rgba.at(x, y), [0, 0, 0, 255], "{dpr} {scale}");
        }
    }

    // A turned bitmap has no pixels to land on, so it is blended.
    let turned = Transform::Matrix([
        [1.6, 1.2, 0.0, 0.0],
        [-1.2, 1.6, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);
    let turned = scene(1.0, 2.0, turned);
    let prefix = sender.watermark();
    let before = turned.render(&mut gpu, prefix).unwrap();
    let grey = |rgba: &Pixels| {
        (0..60 * 60)
            .filter(|i| (1..255).contains(&rgba.at(i % 60, i / 60)[0]))
            .count()
    };
    assert!(grey(&before) > 4);

    // A zoom back can want a bitmap that was freed but is still there.
    let key = ResourceKey::Glyph(GlyphKey::for_position(
        font,
        1,
        GlyphKey::snap(at, 2.0),
        2.0,
    ));
    sender.send(ResourceUpdate::Free { key }).unwrap();
    let (_, again) = put(2.0);
    gpu.drain_resources(&receiver).unwrap();
    gpu.retire_resources(again).unwrap();
    let after = turned.render(&mut gpu, again).unwrap();
    assert_eq!(after.data, before.data);
    let freed = sender.send(ResourceUpdate::Free { key }).unwrap();
    gpu.drain_resources(&receiver).unwrap();
    gpu.retire_resources(freed).unwrap();
    assert!(turned.render(&mut gpu, freed).is_err());
}

#[test]
fn letters_of_scaled_text_keep_their_places_to_each_other_while_it_pans() {
    let Some(mut gpu) = gpu() else { return };
    let font = FontInstanceId(1);
    let scale = 1.37;
    let places = [4.1, 9.37, 15.9, 21.2, 26.55].map(|x| point(x, 7.0));
    let (sender, receiver) = resource_channel();
    let mut sent = std::collections::HashSet::new();
    for at in places {
        let dpr = f64::from(scale);
        let key = GlyphKey::for_position(font, 1, GlyphKey::snap(at, dpr), dpr);
        if sent.insert(key) {
            let bitmap = Bitmap {
                size: [1, 1],
                stride: 1,
                format: BitmapFormat::R8Coverage,
                pixels: [255].into(),
            };
            let bearing = [0, 0];
            let update = ResourceUpdate::PutGlyph {
                key,
                bitmap,
                bearing,
                enlarged: 1.0,
            };
            sender.send(update).unwrap();
        }
    }
    gpu.drain_resources(&receiver).unwrap();
    let mut word = Vec::new();
    for pan in 0..20 {
        let mut scene = Scene::new([60, 60], 1.0, PaintValues::default());
        let mut style = PaintValues::default();
        let mut matrix = [[0.0; 4]; 4];
        for (axis, row) in matrix.iter_mut().enumerate() {
            row[axis] = if axis < 2 { scale } else { 1.0 };
        }
        matrix[3][0] = 10.0 + pan as f32 / 10.0;
        style.properties.transform = Box::new([Transform::Matrix(matrix)]);
        let rect = Rect::new(0.0, 0.0, 40.0, 14.0);
        let parent = scene.add(ROOT, rect, style).id;
        let text = scene.add(parent, rect, PaintValues::default());
        text.kind = FragmentKind::Text;
        text.content = FragmentContent::Text(Box::new([PositionedRun {
            outlines: None,
            filled: false,
            font,
            scale,
            baseline: 7.0,
            bidi_level: 0,
            source_ranges: Default::default(),
            decoration_spans: Box::new([]),
            glyphs: places
                .map(|position| PositionedGlyph {
                    glyph_id: 1,
                    position,
                    cluster: 0,
                })
                .into(),
        }]));
        let rgba = scene.render(&mut gpu, sender.watermark()).unwrap();
        let ink: Vec<_> = (0..60)
            .flat_map(|y| (0..60).map(move |x| (x, y)))
            .filter(|&(x, y)| rgba.at(x, y) != WHITE)
            .collect();
        assert_eq!(ink.len(), places.len(), "{pan}");
        let shape: Vec<_> = ink.iter().map(|&(x, y)| (x - ink[0].0, y)).collect();
        if pan == 0 {
            word = shape;
        } else {
            assert_eq!(shape, word, "moved by {pan} tenths");
        }
    }
}

/// Chromium rounds a baseline between two device pixels down the page.
#[test]
fn scaled_text_between_two_pixels_goes_to_the_lower_one() {
    let Some(mut gpu) = gpu() else { return };
    let font = FontInstanceId(1);
    let (sender, receiver) = resource_channel();
    for scale in [0.5_f32, 1.5, 2.5] {
        let units = GlyphKey::units(f64::from(scale));
        let key = GlyphKey::at_unsnapped(font, 1, Point::default(), units);
        sender
            .send(ResourceUpdate::PutGlyph {
                key,
                bitmap: Bitmap {
                    size: [1, 1],
                    stride: 1,
                    format: BitmapFormat::R8Coverage,
                    pixels: [255].into(),
                },
                bearing: [0, 0],
                enlarged: 1.0,
            })
            .unwrap();
        let mut scene = Scene::new([8, 130], 1.0, PaintValues::default());
        let mut style = PaintValues::default();
        style.properties.transform = Box::new([crate::scale(scale, scale)]);
        style.properties.transform_origin = position(0.0, 0.0);
        let rect = Rect::new(0.0, 0.0, 8.0, 50.0);
        let parent = scene.add(ROOT, rect, style).id;
        let baselines: Vec<_> = (1..50).step_by(4).map(|y| y as f32).collect();
        for &baseline in &baselines {
            let text = scene.add(parent, rect, PaintValues::default());
            text.kind = FragmentKind::Text;
            text.content = FragmentContent::Text(Box::new([PositionedRun {
                outlines: None,
                filled: false,
                font,
                scale,
                baseline,
                bidi_level: 0,
                source_ranges: Default::default(),
                decoration_spans: Box::new([]),
                glyphs: Box::new([PositionedGlyph {
                    glyph_id: 1,
                    position: point(0.0, baseline),
                    cluster: 0,
                }]),
            }]));
        }
        gpu.drain_resources(&receiver).unwrap();
        let rgba = scene.render(&mut gpu, sender.watermark()).unwrap();
        let ink: Vec<_> = (0..130).filter(|&y| rgba.at(0, y) != WHITE).collect();
        let expected: Vec<_> = baselines
            .iter()
            .map(|y| (y * scale + 0.5).floor() as usize)
            .collect();
        assert_eq!(ink, expected, "{scale}");
    }
}

#[test]
fn a_frame_is_submitted_only_after_the_previous_frame_finishes_on_the_gpu() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([64, 48], 1.0, solid(color(1.0, 1.0, 1.0)));
    let mut group = PaintValues::default();
    group.properties.opacity = 0.5;
    let parent = scene.add(ROOT, Rect::new(4.0, 4.0, 40.0, 30.0), group).id;
    scene.add(
        parent,
        Rect::new(8.0, 8.0, 20.0, 16.0),
        solid(color(1.0, 0.0, 0.0)),
    );
    let effects = scene.commit(ResourceSeq(0));
    let tiled = Scene::new([64, 48], 1.0, solid(color(1.0, 0.0, 0.0))).commit(ResourceSeq(0));
    // Isolated effects take the full scene pass; a plain scene takes the tiles.
    for frame in [&effects, &tiled] {
        gpu.render_cached(frame).unwrap();
        let finished = Arc::new(AtomicBool::new(false));
        let flag = finished.clone();
        gpu.queue()
            .on_submitted_work_done(move || flag.store(true, Ordering::SeqCst));
        let mut next = frame.clone();
        next.viewport.epoch += 1;
        gpu.render_cached(&next).unwrap();
        assert!(
            finished.load(Ordering::SeqCst),
            "the previous frame was still on the GPU when the next was submitted"
        );
    }
}

/// Add an `overflow: hidden` box, whose rectangular clip gives the batches
/// inside it a scissor smaller than the viewport.
#[test]
fn sibling_opacity_groups_keep_their_order_and_their_own_clips() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([64, 64], 1.0, PaintValues::default());
    let faded = |r, g, b, opacity| {
        let mut style = solid(color(r, g, b));
        style.properties.opacity = opacity;
        style
    };
    // Two groups that touch, a plain box over the second, then a group over
    // all three.
    let boxed = Rect::new(4.0, 4.0, 10.0, 20.0);
    scene.add(ROOT, boxed, faded(1.0, 0.0, 0.0, 0.5));
    let boxed = Rect::new(14.0, 4.0, 10.0, 20.0);
    scene.add(ROOT, boxed, faded(0.0, 1.0, 0.0, 0.25));
    let boxed = Rect::new(18.0, 4.0, 10.0, 20.0);
    let mut plain = solid(PaintColor::BLACK);
    plain.stacking.position = PositionKind::Relative;
    scene.add(ROOT, boxed, plain);
    let boxed = Rect::new(4.0, 14.0, 30.0, 4.0);
    scene.add(ROOT, boxed, faded(0.0, 0.0, 1.0, 0.5));
    // Groups cut by clips outside them, far from the others.
    for (x, r) in [(4.0, 1.0), (34.0, 0.0)] {
        let clip = Rect::new(x, 40.0, 10.0, 10.0);
        let clip = clip_box(&mut scene, ROOT, clip, PaintValues::default());
        let wide = Rect::new(x - 4.0, 36.0, 20.0, 20.0);
        scene.add(clip, wide, faded(r, 0.0, 0.0, 0.5));
    }
    let rgba = scene.render(&mut gpu, ResourceSeq(0)).unwrap();

    for (x, y, pixel) in [
        (13, 8, [255, 128, 128, 255]),
        (14, 8, [191, 255, 191, 255]),
        (17, 8, [191, 255, 191, 255]),
        (20, 8, [0, 0, 0, 255]),
        (13, 16, [128, 64, 191, 255]),
        (14, 16, [96, 128, 223, 255]),
        (20, 16, [0, 0, 128, 255]),
        (30, 16, [128, 128, 255, 255]),
        (4, 40, [255, 128, 128, 255]),
        (13, 49, [255, 128, 128, 255]),
        (34, 40, [128, 128, 128, 255]),
        (43, 49, [128, 128, 128, 255]),
    ] {
        rgba.near(x, y, pixel, 1);
    }
    for (x, y) in [
        (3, 8),
        (28, 8),
        (34, 16),
        (3, 45),
        (14, 45),
        (33, 45),
        (44, 45),
        (8, 39),
    ] {
        assert_eq!(rgba.at(x, y), WHITE, "({x}, {y})");
    }
}

fn clip_box(scene: &mut Scene, parent: FragmentId, rect: Rect, style: PaintValues) -> FragmentId {
    let mut style = style;
    style.box_paint.overflow = [Overflow::Hidden, Overflow::Hidden];
    let clipper = scene.add(parent, rect, style);
    clipper.scroll = Some(Box::new(ScrollFrame {
        owner: clipper.owner,
        offset: Point::default(),
        generation: 0,
        moved: Default::default(),
        scrollport: rect,
        content: rect,
        pixel: [0.0; 2],
        gutter: Edges::default(),
        scroll_x: false,
        scroll_y: false,
        clip_x: true,
        clip_y: true,
    }));
    clipper.id
}

#[test]
fn clipped_opacity_groups_composite_inside_their_clip_and_keep_nested_blur() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([64, 48], 1.0, PaintValues::default());
    // A plain opacity group whose content sits under a clip inside it: its
    // batches' scissor is that clip, so the group composites inside that
    // smaller area, right up to the clip edge.
    let mut half = PaintValues::default();
    half.properties.opacity = 0.5;
    let group = scene
        .add(ROOT, Rect::new(2.0, 2.0, 26.0, 24.0), half.clone())
        .id;
    let clip = clip_box(
        &mut scene,
        group,
        Rect::new(4.0, 4.0, 20.0, 16.0),
        PaintValues::default(),
    );
    scene.add(
        clip,
        Rect::new(6.0, 6.0, 40.0, 30.0),
        solid(PaintColor::BLACK),
    );
    // An opacity group holding a blurred box whose only content sits under
    // the box's own clip. The blur spreads past that clip, which is the only
    // scissor the group's batches have.
    let group = scene.add(ROOT, Rect::new(30.0, 4.0, 30.0, 40.0), half).id;
    let mut blurred = PaintValues::default();
    blurred.properties.filters = Box::new([Filter::Blur(2.0)]);
    let blurred = clip_box(
        &mut scene,
        group,
        Rect::new(38.0, 16.0, 12.0, 12.0),
        blurred,
    );
    scene.add(
        blurred,
        Rect::new(38.0, 16.0, 12.0, 12.0),
        solid(PaintColor::BLACK),
    );
    let rgba = scene.render(&mut gpu, ResourceSeq(0)).unwrap();

    assert_eq!(rgba.at(5, 5), WHITE);
    rgba.near(6, 6, [127, 127, 127, 255], 1);
    rgba.near(23, 19, [127, 127, 127, 255], 1);
    assert_eq!(rgba.at(24, 19), WHITE);
    assert_eq!(rgba.at(23, 20), WHITE);

    rgba.near(44, 22, [127, 127, 127, 255], 2);
    assert_ne!(rgba.at(36, 22), WHITE, "the blur is cut at the box's clip");
    assert_ne!(rgba.at(44, 14), WHITE, "the blur is cut at the box's clip");
    assert_eq!(rgba.at(31, 5), WHITE);
}

#[test]
fn custom_scrollbar_thumb_paints_the_chromium_interaction_colors() {
    use vellium_types::fragment::{
        ScrollbarAppearance, ScrollbarPart as Part, ScrollbarPartState as State, ScrollbarPartStyle,
    };
    let Some(mut gpu) = gpu() else {
        return;
    };
    let mut style = PaintValues::default();
    let mut parts = Box::new(std::array::from_fn(|_| {
        std::array::from_fn(|_| [None, None, None])
    }));
    parts[1][Part::Thumb as usize] =
        [color(1., 0., 0.), color(0., 1., 0.), color(1., 1., 0.)].map(|background| {
            Some(ScrollbarPartStyle {
                background,
                radii: Default::default(),
                border: Default::default(),
                widths: [0.; 4],
                length: 17.,
            })
        });
    style.box_paint.scrollbars = Some(Arc::new(ScrollbarAppearance {
        theme: vellium_types::engine::ScrollbarTheme::Fluent,
        overlay: false,
        left: false,
        thin: false,
        thickness: [0., 23.],
        colors: None,
        custom: Some(parts),
    }));
    let mut scene = Scene::new([120, 120], 1., style);
    let root = scene.tree.nodes.get_mut(&ROOT).unwrap();
    root.scroll = Some(Box::new(ScrollFrame {
        owner: root.owner,
        offset: Point::default(),
        generation: 0,
        moved: Default::default(),
        scrollport: Rect::new(0., 0., 97., 120.),
        content: Rect::new(0., 0., 97., 520.),
        pixel: [0.0; 2],
        gutter: Edges {
            right: 23.,
            ..Default::default()
        },
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
    }));
    let mut frame = scene.commit(ResourceSeq(0));
    for (state, rgba) in [
        (State::Rest, RED),
        (State::Hover, [0, 255, 0, 255]),
        (State::Pressed, [255, 255, 0, 255]),
    ] {
        let interaction = &mut frame.frame.property_trees.scrolls[1].scrollbar_interaction[1];
        interaction.part = Some(Part::Thumb);
        interaction.state = state;
        assert_tiles_equal(&mut gpu, &frame);
        let pixels = Pixels {
            width: 120,
            data: gpu.render_rgba(&frame).unwrap(),
        };
        assert_eq!(pixels.at(110, 8), rgba);
    }
    frame.frame.property_trees.scrolls[1].initial_offset.y = 400.;
    assert_tiles_equal(&mut gpu, &frame);
    let pixels = Pixels {
        width: 120,
        data: gpu.render_rgba(&frame).unwrap(),
    };
    assert_ne!(pixels.at(110, 8), [255, 255, 0, 255]);
    assert_eq!(pixels.at(110, 115), [255, 255, 0, 255]);
}

#[test]
fn mac_legacy_scrollbars_inset_the_knob_and_respect_authored_track_colors() {
    use vellium_types::{engine::ScrollbarTheme, fragment::ScrollbarAppearance};
    let Some(mut gpu) = gpu() else {
        return;
    };
    for colors in [None, Some([color(1., 0., 0.), color(0., 0., 1.)])] {
        let mut style = PaintValues::default();
        style.box_paint.scrollbars = Some(Arc::new(ScrollbarAppearance {
            theme: ScrollbarTheme::MacLegacy,
            overlay: false,
            thin: false,
            left: false,
            thickness: [0., 15.],
            colors,
            custom: None,
        }));
        let mut scene = Scene::new([120, 105], 1., style);
        let root = scene.tree.nodes.get_mut(&ROOT).unwrap();
        root.scroll = Some(Box::new(ScrollFrame {
            owner: root.owner,
            offset: Point::default(),
            generation: 0,
            moved: Default::default(),
            scrollport: Rect::new(0., 0., 105., 105.),
            content: Rect::new(0., 0., 105., 520.),
            pixel: [0.0; 2],
            gutter: Edges {
                right: 15.,
                ..Default::default()
            },
            scroll_x: false,
            scroll_y: true,
            clip_x: true,
            clip_y: true,
        }));
        let pixels = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
        let (thumb, track, edge) = if colors.is_some() {
            (RED, BLUE, BLUE)
        } else {
            (
                [193, 193, 193, 255],
                [250, 250, 250, 255],
                [232, 232, 232, 255],
            )
        };
        assert_eq!(pixels.at(105, 10), edge);
        assert_eq!(pixels.at(109, 10), thumb);
        assert_eq!(pixels.at(116, 10), thumb);
        pixels.near(117, 10, track, 1);
        pixels.near(112, 20, track, 1);
    }
}

#[test]
fn sibling_documents_draw_and_retire_their_own_image_and_canvas_versions() {
    let Some(mut gpu) = gpu() else { return };
    let (root, queue) = resource_channel();
    let left = root.child_document().unwrap();
    let right = root.child_document().unwrap();
    let left_id = left.document();
    let right_id = right.document();
    let canvas = NodeId::new(2, 0).unwrap();
    let image = ImageKey(1);
    let rect = [0., 0., 2., 2.];
    for (document, color) in [(&left, RED), (&right, BLUE)] {
        document
            .send(ResourceUpdate::PutImage {
                key: image,
                bitmap: Bitmap {
                    size: [2, 2],
                    stride: 8,
                    format: BitmapFormat::Rgba8SrgbPremultiplied,
                    pixels: color.repeat(4).into(),
                },
            })
            .unwrap();
        document
            .send(ResourceUpdate::ResizeCanvas {
                id: canvas,
                size: [2, 2],
            })
            .unwrap();
        document
            .send(ResourceUpdate::SubmitCanvas {
                id: canvas,
                stream: canvas_stream(&[canvas_draw_image(0, image.0 as u32, rect, rect)]),
            })
            .unwrap();
    }
    let visible = root.watermark();
    let mut scene = Scene::new([4, 2], 1., solid(color(1., 1., 1.)));
    canvas_fragment(&mut scene, canvas, Rect::new(0., 0., 2., 2.), [2, 2]);
    canvas_fragment(&mut scene, canvas, Rect::new(2., 0., 2., 2.), [2, 2]);
    let mut frame = scene.commit(visible);
    for item in Arc::get_mut(&mut frame.frame.display_list).unwrap() {
        if matches!(item.primitive, vellium_paint::Primitive::Image(_)) {
            item.document = if item.bounds.origin.x == 0. {
                left_id
            } else {
                right_id
            };
        }
    }
    left.send(ResourceUpdate::ResizeCanvas {
        id: canvas,
        size: [1, 1],
    })
    .unwrap();
    drop(left);
    let retired = gpu.drain_resources(&queue).unwrap();
    let rendered = gpu.render_rgba(&frame).unwrap();
    assert_eq!(&rendered[..16], [RED, RED, BLUE, BLUE].concat());
    assert_eq!(
        gpu.read_document_canvas(left_id, canvas, visible, None)
            .unwrap()
            .rgba,
        RED.repeat(4)
    );
    assert_eq!(
        gpu.read_document_canvas(left_id, canvas, retired, None)
            .unwrap()
            .size,
        [0, 0]
    );
    gpu.retire_resources(retired).unwrap();
    assert_eq!(
        gpu.read_document_canvas(right_id, canvas, retired, None)
            .unwrap()
            .rgba,
        BLUE.repeat(4)
    );
}

#[test]
fn drag_image_overlay_composites_translucently_without_invalidating_tiles() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([160, 120], 1.0, PaintValues::default());
    let blue_owner = scene
        .add(
            ROOT,
            Rect::new(20.0, 20.0, 40.0, 30.0),
            solid(PaintColor::srgb(0.0, 0.0, 1.0, 1.0)),
        )
        .owner;
    scene.add(
        ROOT,
        Rect::new(100.0, 20.0, 40.0, 30.0),
        solid(PaintColor::srgb(0.0, 1.0, 0.0, 1.0)),
    );

    let mut frame = scene.commit(ResourceSeq(0));
    let baseline = Pixels {
        width: 160,
        data: gpu.render_cached_rgba(&frame).unwrap(),
    };
    assert!(gpu.tile_stats().rasterized > 0);
    assert_eq!(baseline.at(30, 30), [0, 0, 255, 255]);
    assert_eq!(baseline.at(110, 30), [0, 255, 0, 255]);
    assert_eq!(baseline.at(90, 80), WHITE);

    let drag_image = Arc::new(
        vellium_paint::build_drag_image(
            &scene.tree,
            &scene.mirror,
            vellium_types::DocumentId::ROOT.node(blue_owner),
            None,
            ResourceSeq(0),
            1.0,
        )
        .expect("drag image from blue box"),
    );

    // Composite at origin (80, 70): pointer (90, 80) - hotspot (10, 10).
    frame.drag_overlay = Some(vellium_paint::DragOverlay {
        document: vellium_types::DocumentId::ROOT,
        image: Arc::clone(&drag_image),
        hotspot: Point { x: 10.0, y: 10.0 },
        pointer: Point { x: 90.0, y: 80.0 },
    });
    let with_overlay = Pixels {
        width: 160,
        data: gpu.render_cached_rgba(&frame).unwrap(),
    };
    assert_eq!(
        gpu.tile_stats().rasterized,
        0,
        "overlay must not invalidate page tiles"
    );
    // Inside (80..120, 70..100): translucent blue over white (alpha 0.65).
    let blended = with_overlay.at(90, 80);
    assert_eq!(blended[2], 255);
    assert_eq!(blended[3], 255);
    assert!(
        blended[0] > 40 && blended[0] < 220 && blended[0] == blended[1],
        "expected translucent blue over white, got {blended:?}"
    );
    // Outside overlay: unchanged.
    assert_eq!(with_overlay.at(79, 80), WHITE);
    assert_eq!(with_overlay.at(120, 80), WHITE);
    assert_eq!(with_overlay.at(30, 30), [0, 0, 255, 255]);
    assert_eq!(with_overlay.at(110, 30), [0, 255, 0, 255]);

    // Non-cached render() path produces the exact same composited pixels.
    let uncached = Pixels {
        width: 160,
        data: gpu.render_rgba(&frame).unwrap(),
    };
    assert_eq!(uncached.data, with_overlay.data);

    // Move overlay so its origin is (-5, -5) (partially clipped off top-left).
    frame.drag_overlay = Some(vellium_paint::DragOverlay {
        document: vellium_types::DocumentId::ROOT,
        image: Arc::clone(&drag_image),
        hotspot: Point { x: 20.0, y: 20.0 },
        pointer: Point { x: 15.0, y: 15.0 },
    });
    let moved = Pixels {
        width: 160,
        data: gpu.render_cached_rgba(&frame).unwrap(),
    };
    assert_eq!(
        gpu.tile_stats().rasterized,
        0,
        "moving the overlay must not invalidate page tiles"
    );
    assert_eq!(
        moved.at(90, 80),
        WHITE,
        "previous overlay site must be clean in the cached page scene"
    );
    assert_eq!(moved.at(0, 0), blended);
    assert_eq!(moved.at(34, 15), blended);
    assert_eq!(moved.at(35, 15), WHITE);
    assert_eq!(moved.at(15, 24), blended);
    assert_eq!(moved.at(15, 25), WHITE);

    // Clearing the overlay restores the clean baseline with zero tile work.
    frame.drag_overlay = None;
    let cleared = Pixels {
        width: 160,
        data: gpu.render_cached_rgba(&frame).unwrap(),
    };
    assert_eq!(gpu.tile_stats().rasterized, 0);
    assert_eq!(cleared.data, baseline.data);

    // Child-document drag overlay resolves resources owned by its DocumentId.
    let child_doc = vellium_types::DocumentId(7);
    let image_key = ImageKey(99);
    let mut red_pixels = Vec::with_capacity(20 * 20 * 4);
    for _ in 0..(20 * 20) {
        red_pixels.extend_from_slice(&[255, 0, 0, 255]);
    }
    gpu.apply_resources([ResourceMessage {
        document: child_doc,
        seq: ResourceSeq(1),
        update: ResourceUpdate::PutImage {
            key: image_key,
            bitmap: Bitmap {
                size: [20, 20],
                stride: 80,
                format: BitmapFormat::Rgba8SrgbPremultiplied,
                pixels: Arc::from(red_pixels),
            },
        },
    }])
    .unwrap();
    let child_drag = Arc::new(
        vellium_paint::build_drag_image(
            &scene.tree,
            &scene.mirror,
            child_doc.node(NodeId::new(99, 0).unwrap()),
            Some(vellium_types::render::DragImageFallback::Image {
                document: child_doc,
                key: image_key,
                size: Size {
                    width: 20.0,
                    height: 20.0,
                },
            }),
            ResourceSeq(1),
            1.0,
        )
        .expect("child document image drag fallback"),
    );
    frame.drag_overlay = Some(vellium_paint::DragOverlay {
        document: child_doc,
        image: child_drag,
        hotspot: Point { x: 5.0, y: 5.0 },
        pointer: Point { x: 105.0, y: 85.0 },
    });
    let child_composited = Pixels {
        width: 160,
        data: gpu.render_cached_rgba(&frame).unwrap(),
    };
    let child_px = child_composited.at(110, 90);
    assert_eq!(child_px[0], 255);
    assert_eq!(child_px[3], 255);
    assert!(
        child_px[1] > 40 && child_px[1] < 220 && child_px[1] == child_px[2],
        "expected translucent red child-document drag image, got {child_px:?}"
    );
    assert_eq!(child_composited.at(99, 90), WHITE);
}

#[test]
fn mac_overlay_knob_contrasts_with_its_owner_and_expands_over_content() {
    use vellium_types::{engine::ScrollbarTheme, fragment::ScrollbarAppearance};
    let Some(mut gpu) = gpu() else { return };
    for (background, knob) in [(0., 128), (1., 127)] {
        let mut style = solid(color(background, background, background));
        style.box_paint.scrollbars = Some(Arc::new(ScrollbarAppearance {
            theme: ScrollbarTheme::MacOverlay,
            overlay: true,
            thin: false,
            left: false,
            thickness: [15., 15.],
            colors: None,
            custom: None,
        }));
        let mut scene = Scene::new([120, 120], 1., style);
        let root = scene.tree.nodes.get_mut(&ROOT).unwrap();
        root.scroll = Some(Box::new(ScrollFrame {
            owner: root.owner,
            offset: Point { x: 0., y: 30. },
            generation: 1,
            moved: Default::default(),
            scrollport: Rect::new(0., 0., 120., 120.),
            content: Rect::new(0., 0., 250., 520.),
            pixel: [0.0; 2],
            gutter: Default::default(),
            scroll_x: true,
            scroll_y: true,
            clip_x: true,
            clip_y: true,
        }));
        let mut frame = scene.commit(ResourceSeq(0));
        frame.frame.property_trees.scrolls[1].scrollbar_interaction[1].overlay_opacity = 1.;
        assert_tiles_equal(&mut gpu, &frame);
        let pixels = Pixels {
            width: 120,
            data: gpu.render_rgba(&frame).unwrap(),
        };
        let bg = (background * 255.) as u8;
        assert_eq!(pixels.at(110, 14), [bg, bg, bg, 255]);
        assert_eq!(pixels.at(115, 14), [knob, knob, knob, 255]);
        assert_eq!(pixels.at(115, 30), [bg, bg, bg, 255]);
        frame.frame.property_trees.scrolls[1].scrollbar_interaction[1].expansion = 1.;
        assert_tiles_equal(&mut gpu, &frame);
        let pixels = Pixels {
            width: 120,
            data: gpu.render_rgba(&frame).unwrap(),
        };
        assert_ne!(pixels.at(104, 14), [bg, bg, bg, 255]);
        assert_eq!(pixels.at(109, 14), pixels.at(115, 14));
        assert_ne!(pixels.at(115, 14), pixels.at(118, 14));
    }
}

/// `tests/reftests/fixtures/scrollbars.html` as Chromium 159 painted it on
/// Windows, against the same scene with the Fluent theme.
#[test]
fn fluent_scrollbars_match_windows_chromium() {
    use vellium_types::{engine::ScrollbarTheme, fragment::ScrollbarAppearance};
    let Some(mut gpu) = gpu() else { return };
    for (thin, thickness, reference) in [
        (
            false,
            15.,
            &include_bytes!("fixtures/scrollbars-windows.chromium.png")[..],
        ),
        (
            true,
            10.,
            &include_bytes!("fixtures/scrollbars-windows-thin.chromium.png")[..],
        ),
    ] {
        let appearance = |thickness| {
            Some(Arc::new(ScrollbarAppearance {
                theme: ScrollbarTheme::Fluent,
                overlay: false,
                left: false,
                thin,
                thickness,
                colors: None,
                custom: None,
            }))
        };
        let scroll = |owner, port: Rect, content: Rect, gutter: Edges<f32>| {
            Box::new(ScrollFrame {
                owner,
                offset: Point::default(),
                generation: 0,
                moved: Default::default(),
                scrollport: port,
                content,
                pixel: [0.0; 2],
                gutter,
                scroll_x: true,
                scroll_y: true,
                clip_x: true,
                clip_y: true,
            })
        };
        let mut viewport = solid(color(1., 1., 1.));
        viewport.box_paint.scrollbars = appearance([0., thickness]);
        let mut scene = Scene::new([400, 320], 1., viewport);
        let root = scene.tree.nodes.get_mut(&ROOT).unwrap();
        let width = 400. - thickness;
        root.scroll = Some(scroll(
            root.owner,
            Rect::new(0., 0., width, 320.),
            Rect::new(0., 0., width, 700.),
            Edges {
                right: thickness,
                ..Default::default()
            },
        ));
        let mut style = solid(color(238. / 255., 1., 187. / 255.));
        style.box_paint.overflow = [Overflow::Auto; 2];
        style.box_paint.scrollbars = appearance([thickness; 2]);
        let scroller = scene.add(ROOT, Rect::new(0., 0., 120., 120.), style);
        let port = 120. - thickness;
        scroller.scroll = Some(scroll(
            scroller.owner,
            Rect::new(0., 0., port, port),
            Rect::new(0., 0., 250., 520.),
            Edges {
                right: thickness,
                bottom: thickness,
                ..Default::default()
            },
        ));
        let pixels = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
        let mut decoder = png::Decoder::new(std::io::Cursor::new(reference));
        decoder.set_transformations(png::Transformations::ALPHA);
        let mut reader = decoder.read_info().unwrap();
        let mut expected = vec![0; reader.output_buffer_size().unwrap()];
        reader.next_frame(&mut expected).unwrap();
        assert_eq!(expected.len(), pixels.data.len());
        if let Ok(directory) = std::env::var("VELLIUM_FLUENT_OUT") {
            let path = format!("{directory}/fluent-{thickness}.rgba");
            std::fs::write(path, &pixels.data).unwrap();
        }
        // The glyph, Chromium's rounded corners and each GPU's rasterizer
        // weigh partly covered pixels a little differently, so small
        // differences are counted out. Moving an arrow edge by a quarter
        // pixel puts more than fifty pixels over 16 levels.
        let differences: Vec<_> = expected
            .as_chunks::<4>()
            .0
            .iter()
            .zip(pixels.data.as_chunks::<4>().0)
            .enumerate()
            .filter_map(|(i, (a, b))| {
                let delta = (0..3).map(|c| a[c].abs_diff(b[c])).max().unwrap();
                (delta > 2).then_some((i % 400, i / 400, delta))
            })
            .collect();
        let worst = differences.iter().map(|d| d.2).max().unwrap_or(0);
        let clear: Vec<_> = differences.iter().filter(|d| d.2 > 16).collect();
        assert!(
            worst <= 40 && clear.len() <= 24,
            "thin {thin}: {} pixels differ, {} by more than 16, worst {worst}: {:?}",
            differences.len(),
            clear.len(),
            &clear[..clear.len().min(12)]
        );
    }
}

#[test]
fn canvas_frame_batches_keep_state_and_stop_at_an_intervening_sample() {
    let Some(mut gpu) = gpu() else { return };
    let source = NodeId::new(2, 0).unwrap();
    let copy = NodeId::new(3, 0).unwrap();
    let (send, messages) = vellium_types::render::resource_channel();
    for id in [source, copy] {
        send.send(ResourceUpdate::ResizeCanvas { id, size: [3, 1] })
            .unwrap();
    }
    let submit = |id, records: &[(u8, Vec<u8>)]| {
        send.send(ResourceUpdate::SubmitCanvas {
            id,
            stream: canvas_stream(records),
        })
        .unwrap()
    };
    let full = [0., 0., 3., 1.];
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    let [paint, set] = canvas_paint(red);
    submit(source, &[paint, set, (14, canvas_rect(full))]);
    // This erases all the pixels, but inherits the fill paint.
    submit(
        source,
        &[(16, canvas_rect(full)), (14, canvas_rect([0., 0., 1., 1.]))],
    );
    submit(source, &[(14, canvas_rect([1., 0., 1., 1.]))]);
    submit(copy, &[canvas_draw_image(1, source.raw(), full, full)]);
    let [paint, set] = canvas_paint(blue);
    let end = submit(source, &[paint, set, (14, canvas_rect(full))]);
    assert_eq!(gpu.apply_frame_resources(messages.try_iter()).unwrap(), end);
    // Only two source versions and one copy were materialized.
    assert_eq!(gpu.canvas_texture_bytes(), 3 * 3 * 4);
    assert_eq!(
        gpu.read_canvas(copy, end, None).unwrap().rgba,
        [red, red, [0; 4]].concat()
    );
    assert_eq!(
        gpu.read_canvas(source, end, None).unwrap().rgba,
        [blue; 3].concat()
    );
}

/// Text and icons can draw outside their boxes. Change some of each all over
/// the window, with new glyphs for moved text, and compare with a full render.
#[test]
fn changed_text_and_icons_redraw_only_the_tiles_around_them() {
    let Some(mut gpu) = gpu() else { return };
    let (sender, receiver) = resource_channel();
    let font = FontInstanceId(4);
    let glyph = |id, x: f32, y: f32| {
        GlyphKey::for_position(font, id, GlyphKey::snap(point(x, y), 1.0), 1.0)
    };
    let mut keys = std::collections::HashSet::new();
    let mut prefix = ResourceSeq(0);
    let mut scene = Scene::new([1100, 650], 1.0, solid(color(0.9, 0.9, 0.9)));
    let items: Vec<_> = (0..60_u32)
        .map(|i| {
            let (x, y) = ((i * 37 % 100) as f32 * 10.5, (i * 61 % 100) as f32 * 6.25);
            let item = scene.add(ROOT, Rect::new(x, y, 46.5, 16.25), PaintValues::default());
            match i % 3 {
                0 => item.style = Arc::new(solid(color(0.2, 0.3, 0.8))),
                1 => {
                    item.kind = FragmentKind::Replaced;
                    item.content = svg_rect(Rect::new(0.0, 0.0, 46.0, 16.0), color(0.0, 0.0, 1.0));
                }
                _ => {
                    item.kind = FragmentKind::Text;
                    item.content = FragmentContent::Text(Box::new([PositionedRun {
                        outlines: None,
                        filled: false,
                        font,
                        scale: 1.0,
                        baseline: y + 12.0,
                        bidi_level: 0,
                        source_ranges: Default::default(),
                        decoration_spans: Box::new([]),
                        glyphs: Box::new([PositionedGlyph {
                            glyph_id: 11,
                            position: point(x, y + 12.0),
                            cluster: 0,
                        }]),
                    }]));
                    let key = glyph(11, x, y + 12.0);
                    if keys.insert(key) {
                        prefix = sender
                            .send(ResourceUpdate::PutGlyph {
                                key,
                                bitmap: solid_bitmap([60, 40], [0, 80, 0, 255]),
                                bearing: [-5, 30],
                                enlarged: 1.0,
                            })
                            .unwrap();
                    }
                }
            }
            item.id
        })
        .collect();
    gpu.drain_resources(&receiver).unwrap();
    let mut previous = scene.commit(prefix);
    assert_tiles_equal(&mut gpu, &previous);
    let mut uploads = 0;
    for (step, id) in (2..).zip(items) {
        let item = scene.tree.nodes.get_mut(&id).unwrap();
        match &mut item.content {
            FragmentContent::None => {
                Arc::make_mut(&mut item.style).art.background_color = color(0.9, 0.1, 0.1);
            }
            FragmentContent::Text(runs) => {
                let moved = &mut runs[0].glyphs[0];
                moved.position.x += 9.3;
                moved.glyph_id += step as u32 % 4;
                let key = glyph(moved.glyph_id, moved.position.x, moved.position.y);
                if keys.insert(key) {
                    uploads += 1;
                    prefix = sender
                        .send(ResourceUpdate::PutGlyph {
                            key,
                            bitmap: solid_bitmap([60, 40], [0, 80, 0, 255]),
                            bearing: [-5, 30],
                            enlarged: 1.0,
                        })
                        .unwrap();
                }
            }
            content => *content = svg_rect(Rect::new(2.0, 2.0, 30.0, 9.0), color(1.0, 0.0, 0.0)),
        }
        let mut next = scene.commit(prefix);
        next.id = FrameId(step);
        next.frame.damage = frame_damage(&previous, next.viewport, &next.frame, sender.changed());
        previous = next;
        // The renderer never sees every third frame.
        if step % 3 != 0 {
            gpu.drain_resources(&receiver).unwrap();
            assert_tiles_equal(&mut gpu, &previous);
            let drawn = gpu.tile_stats().rasterized;
            assert!((1..6).contains(&drawn), "step {step}: {drawn} tiles");
        }
    }

    assert!(uploads > 2, "{uploads} new glyphs");

    // No frame drawn before can use a new gradient or image.
    let ramp = vellium_types::render::GradientKey(9);
    let ramp = ResourceUpdate::PutGradient {
        key: ramp,
        ramp: solid_bitmap([4, 1], [0, 0, 0, 255]),
    };
    let image = ResourceUpdate::PutImage {
        key: ImageKey(9),
        bitmap: solid_bitmap([4, 4], [0, 0, 0, 255]),
    };
    for update in [ramp, image] {
        let mut next = scene.commit(sender.send(update).unwrap());
        next.id = FrameId(previous.id.0 + 1);
        next.frame.damage = frame_damage(&previous, next.viewport, &next.frame, sender.changed());
        gpu.drain_resources(&receiver).unwrap();
        assert_tiles_equal(&mut gpu, &next);
        assert_eq!(gpu.tile_stats().rasterized, 0);
        previous = next;
    }
}

/// A box that grows is drawn again only at its edges, boxes that change places
/// only where they are, and a canvas alone when it gets other pixels.
#[test]
fn random_boxes_that_grow_or_change_places_match_a_full_draw() {
    let Some(mut gpu) = gpu() else { return };
    let (sender, receiver) = resource_channel();
    let (mut tiles, mut drawn) = (0, 0);
    for seed in faded_seeds() {
        let mut state = 0x9e37_79b9_u32.wrapping_mul(seed + 1);
        let mut random = move |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state % below) as f32
        };
        let scale = [1.0, 1.25, 1.5][seed as usize % 3];
        let mut scene = Scene::new([700, 600], scale, solid(color(0.9, 0.9, 0.9)));
        let mut boxes = Vec::new();
        for _ in 0..12 {
            let mut style = solid(color(random(255) / 255.0, random(255) / 255.0, 0.3));
            if random(3) == 0.0 {
                style.art.background_color.alpha = 0.5;
            }
            if random(2) == 0.0 {
                style.box_paint.radii = [position(random(4) / 20.0, random(4) / 20.0); 4];
                if random(2) == 0.0 {
                    let radius = random(24);
                    let across = [radius, random(24)][random(2) as usize];
                    style.box_paint.radii = [Position2D {
                        x: length(across),
                        y: length(radius),
                    }; 4];
                }
            }
            let border = random(3) * random(5);
            let side = |shade: f32| BorderSide {
                style: BorderStyle::Solid,
                color: color(shade, 0.0, shade),
            };
            let shade = random(4) / 4.0;
            style.box_paint.border = Edges {
                top: side(shade),
                right: side(1.0 - shade),
                bottom: side(shade),
                left: side(shade),
            };
            if random(3) == 0.0 {
                style.art.box_shadows = Box::new([Shadow {
                    offset: point(random(20) - 10.0, random(20) - 10.0),
                    blur: random(24),
                    spread: random(12) - 4.0,
                    color: color(0.0, random(2), 0.0),
                    inset: random(4) == 0.0,
                }]);
            }
            if random(6) == 0.0 {
                style.properties.backdrop_filters = Box::new([Filter::Blur(random(20) / 4.0)]);
            }
            if random(6) == 0.0 {
                style.properties.opacity = 0.5;
            }
            let rect = Rect::new(
                random(400) + random(4) / 4.0,
                random(300) + random(4) / 4.0,
                random(200) + 1.0,
                random(200) + 1.0,
            );
            let item = scene.add(ROOT, rect, style);
            item.border = Edges {
                top: border,
                right: border,
                bottom: random(5),
                left: border,
            };
            boxes.push(item.id);
        }
        let canvas = NodeId::new(900 + seed, 0).unwrap();
        let size = [60, 40];
        sender
            .send(ResourceUpdate::ResizeCanvas { id: canvas, size })
            .unwrap();
        let rect = Rect::new(random(400), random(300), 60.0, 40.0);
        canvas_fragment(&mut scene, canvas, rect, size);
        boxes.push(FragmentId(scene.tree.nodes.len() as u64));
        let mut previous = scene.commit(sender.watermark());
        gpu.drain_resources(&receiver).unwrap();
        if let Some(differences) = tile_differences(&mut gpu, &previous) {
            panic!("seed {seed}: {differences}");
        }
        for step in 2..12 {
            let mut edits = Vec::new();
            for _ in 0..=random(3) as u32 / 2 {
                let kind = random(6) as u32;
                let id = boxes[random(12) as usize];
                edits.push((kind, id));
                match kind {
                    0 => {
                        let [definition, select] =
                            canvas_paint([random(255) as u8, random(255) as u8, 0, 255]);
                        let rect = [random(30), random(20), 25.0, 20.0].map(f64::from);
                        sender
                            .send(ResourceUpdate::SubmitCanvas {
                                id: canvas,
                                stream: canvas_stream(&[
                                    definition,
                                    select,
                                    (14, canvas_rect(rect)),
                                ]),
                            })
                            .unwrap();
                    }
                    1 | 2 => {
                        let mut children = scene.tree.nodes[&ROOT].children.to_vec();
                        let taken = children.remove(random(13) as usize);
                        children.insert(random(13) as usize, taken);
                        scene.tree.nodes.get_mut(&ROOT).unwrap().children = children.into();
                    }
                    _ => {
                        let rect = &mut scene.tree.nodes.get_mut(&id).unwrap().border_box;
                        let by = random(120) / 4.0 - 10.0;
                        match random(5) as u32 {
                            0 | 1 => rect.size.height = (rect.size.height + by).max(1.0),
                            2 => rect.size.width = (rect.size.width + by).max(1.0),
                            3 => {
                                rect.origin.y -= by;
                                rect.size.height = (rect.size.height + by).max(1.0);
                            }
                            _ => rect.origin.x += by,
                        }
                    }
                }
            }
            let mut next = scene.commit(sender.watermark());
            next.id = FrameId(step);
            next.frame.damage =
                frame_damage(&previous, next.viewport, &next.frame, sender.changed());
            gpu.drain_resources(&receiver).unwrap();
            // The shader measures from the middle of a box, so a soft edge that stays
            // can round the other way once the box is wider.
            if let Some(differences) = tile_differences_over(&mut gpu, &next, 1) {
                panic!("seed {seed} step {step} {edits:?}: {differences}");
            }
            tiles += 4;
            drawn += gpu.tile_stats().rasterized;
            previous = next;
        }
    }
    assert!(drawn < tiles * 3 / 4, "{drawn} of {tiles} tiles drawn");
}

/// Edits, hovers and scrolls of a page without a background, painted from the
/// frame before and drawn over it, show what a whole draw shows.
#[test]
fn random_changes_draw_over_the_last_frame_what_a_whole_draw_shows() {
    for scale in [1.0, 1.25, 1.5] {
        let Some(mut gpu) = gpu() else { return };
        random_changes(&mut gpu, scale);
    }
}

fn random_changes(gpu: &mut StaticRenderer, scale: f64) {
    let (sender, receiver) = resource_channel();
    let font = FontInstanceId(4);
    let mut state = 7_u64;
    let mut below = |limit: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize % limit
    };
    let mut scene = Scene::new(
        [1100.0, 650.0].map(|side| (side * scale) as u32),
        scale,
        PaintValues::default(),
    );
    let root = scene.tree.nodes.get_mut(&ROOT).unwrap();
    root.scroll = Some(Box::new(ScrollFrame {
        owner: root.owner,
        offset: Point::default(),
        generation: 0,
        moved: Default::default(),
        scrollport: root.border_box,
        content: Rect::new(0.0, 0.0, 1100.0, 1500.0),
        pixel: [0.0; 2],
        gutter: Default::default(),
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
    }));
    let icons = [color(0.0, 0.0, 1.0), color(0.8, 0.4, 0.0)];
    let mut round = solid(PaintColor::srgb(0.9, 0.7, 0.1, 0.4));
    round.box_paint.radii = [Position2D {
        x: length(14.0),
        y: length(11.0),
    }; 4];
    let items: Vec<_> = (0..90)
        .map(|i| {
            let (x, y) = ((i * 37 % 100) as f32 * 10.5, i as f32 * 16.0);
            let rect = Rect::new(x, y, 46.5, 16.0);
            // Some are in a translucent box that cuts them off at its corners.
            let parent = if i % 4 == 1 {
                let around = Rect::new(x - 4.0, y - 3.0, 45.0, 24.0);
                clip_box(&mut scene, ROOT, around, round.clone())
            } else {
                ROOT
            };
            let item = scene.add(parent, rect, PaintValues::default());
            match i % 6 {
                0 => {
                    item.kind = FragmentKind::Replaced;
                    item.content = svg_rect(Rect::new(0.0, 0.0, 14.0, 14.0), icons[0]);
                }
                1 => item.style = Arc::new(solid(color(0.2, 0.3, 0.8))),
                2 => {
                    let highlight = PaintColor::srgb(0.2, 0.4, 1.0, 0.5);
                    item.content = FragmentContent::EditingRect(highlight);
                }
                _ => {
                    item.kind = FragmentKind::Text;
                    item.content = FragmentContent::Text(Box::new([]));
                }
            }
            item.id
        })
        .collect();
    let mut keys = std::collections::HashSet::new();
    let mut prefix = ResourceSeq(0);
    let mut cache = vellium_paint::ProjectionCache::default();
    let mut previous: Option<CommittedFrame> = None;
    let (mut kept, mut partial) = (0, 0);
    let tiles = scene
        .viewport
        .device
        .map(|side| side.div_ceil(512) as usize);
    let tiles = tiles[0] * tiles[1];
    for step in 1..=150 {
        if below(12) == 0 {
            let to = below(850) as f32;
            let root = scene.tree.nodes.get_mut(&ROOT).unwrap();
            root.scroll.as_mut().unwrap().offset.y = to;
        }
        for _ in 0..=below(2) {
            let item = scene.tree.nodes.get_mut(&items[below(90)]).unwrap();
            let at = item.border_box.origin;
            match &mut item.content {
                FragmentContent::None => {
                    let mut hover = color(0.9, 0.1, 0.1 * below(5) as f32);
                    hover.alpha = [0.3, 1.0][below(2)];
                    Arc::make_mut(&mut item.style).art.background_color = hover;
                }
                FragmentContent::EditingRect(_) => {
                    item.border_box.size.width = below(120) as f32 * 0.75;
                }
                FragmentContent::Text(runs) => {
                    let glyphs: Box<[_]> = (0..below(9))
                        .map(|i| PositionedGlyph {
                            glyph_id: below(3) as u32,
                            position: point(at.x + 8.0 * i as f32, at.y + 12.0),
                            cluster: i as u32,
                        })
                        .collect();
                    for glyph in &glyphs {
                        let position = GlyphKey::snap(glyph.position, scale);
                        let key = GlyphKey::for_position(font, glyph.glyph_id, position, scale);
                        if keys.insert(key) {
                            let shade = 60 * glyph.glyph_id as u8;
                            prefix = sender
                                .send(ResourceUpdate::PutGlyph {
                                    key,
                                    bitmap: solid_bitmap([6, 9], [shade, 80, 0, 255]),
                                    bearing: [0, 9],
                                    enlarged: 1.0,
                                })
                                .unwrap();
                        }
                    }
                    item.border_box.size.width = 8.0 * glyphs.len() as f32;
                    *runs = Box::new([PositionedRun {
                        outlines: None,
                        filled: false,
                        font,
                        scale: 1.0,
                        baseline: at.y + 12.0,
                        bidi_level: 0,
                        source_ranges: Default::default(),
                        decoration_spans: Box::new([]),
                        glyphs,
                    }]);
                }
                content => {
                    let side = 8.0 + below(3) as f32 * 3.0;
                    *content = svg_rect(Rect::new(1.0, 1.0, side, side), icons[below(2)]);
                }
            }
        }
        let frame = vellium_paint::build_window_frame_with_overlays(
            vellium_types::DocumentId::ROOT,
            &scene.tree,
            &scene.mirror,
            prefix,
            scale,
            Default::default(),
            vellium_paint::SelectionPaint {
                focus: Default::default(),
                caret_visible: true,
            },
            Default::default(),
            &mut cache,
        )
        .unwrap();
        kept += usize::from(cache.counts().display_items_rebuilt < 10);
        let mut next = CommittedFrame {
            frame,
            ..scene.commit(prefix)
        };
        next.id = FrameId(step);
        if let Some(previous) = &previous {
            next.frame.damage =
                frame_damage(previous, next.viewport, &next.frame, sender.changed());
        }
        gpu.drain_resources(&receiver).unwrap();
        assert_tiles_equal(gpu, &next);
        partial += usize::from((1..tiles).contains(&gpu.tile_stats().rasterized));
        previous = Some(next);
    }
    assert!(
        kept > 40,
        "{scale}: {kept} frames painted from the last one"
    );
    assert!(
        partial > 60,
        "{scale}: {partial} frames drew part of the window"
    );
}

/// A scroll moves pixels inside the scrollport only. What is beside it in the
/// same tile has to stay, also after the window was drawn in one go.
#[test]
fn text_beside_a_scrollport_keeps_its_pixels_while_the_port_scrolls() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([1100, 650], 1.0, solid(color(0.9, 0.9, 0.9)));
    let icon = scene.add(
        ROOT,
        Rect::new(20.0, 20.0, 46.0, 16.0),
        PaintValues::default(),
    );
    icon.kind = FragmentKind::Replaced;
    icon.content = svg_rect(Rect::new(0.0, 0.0, 46.0, 16.0), color(0.0, 0.0, 1.0));
    let port_box = Rect::new(200.0, 0.0, 900.0, 650.0);
    let port = scene.add(ROOT, port_box, solid(color(1.0, 1.0, 1.0)));
    port.scroll = Some(Box::new(ScrollFrame {
        owner: port.owner,
        offset: Point::default(),
        generation: 0,
        moved: Default::default(),
        scrollport: port_box,
        content: Rect::new(200.0, 0.0, 900.0, 2000.0),
        pixel: [0.0; 2],
        gutter: Default::default(),
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
    }));
    let port = port.id;
    for i in 0..40 {
        let line = Rect::new(230.0, i as f32 * 43.0, 600.0 - i as f32 * 9.0, 18.0);
        scene.add(port, line, solid(color(0.8, 0.1, 0.3)));
    }
    let mut frame = scene.commit(ResourceSeq(0));
    assert_tiles_equal(&mut gpu, &frame);
    for step in 1..8 {
        frame.frame.property_trees.scrolls[1].initial_offset.y = step as f32 * 17.0;
        frame.frame.property_trees.scrolls[1].generation = step;
        assert_tiles_equal(&mut gpu, &frame);
        assert!(gpu.tile_stats().shifted > 0);
    }
}

/// Paths too large for the CPU go to Vello. One that stays as it is has to keep
/// its pixels while another beside it changes its size and with it the places
/// of all.
#[test]
fn a_large_clip_path_keeps_its_pixels_while_another_changes() {
    let Some(mut gpu) = gpu() else { return };
    let star = |radius: f32, points: u32| Clip {
        reference_box: GeometryBox::Border,
        shape: ClipShape::Polygon {
            points: (0..points)
                .map(|i| {
                    let angle = i as f32 * 2.0 * std::f32::consts::TAU / points as f32;
                    Position2D {
                        x: length(radius * (1.0 + angle.cos())),
                        y: length(radius * (1.0 + angle.sin())),
                    }
                })
                .collect(),
            fill_rule: FillRule::NonZero,
        },
    };
    let mut scene = Scene::new([1100, 650], 1.0, solid(color(0.9, 0.9, 0.9)));
    let mut style = solid(color(0.1, 0.2, 0.7));
    style.properties.clip = Some(star(210.3, 23));
    scene.add(ROOT, Rect::new(20.25, 20.5, 440.0, 440.0), style);
    let mut style = solid(color(0.7, 0.2, 0.1));
    style.properties.clip = Some(star(150.0, 11));
    let other = scene
        .add(ROOT, Rect::new(550.0, 20.0, 520.0, 520.0), style)
        .id;
    let mut previous = scene.commit(ResourceSeq(0));
    assert_tiles_equal(&mut gpu, &previous);
    for step in 2..12 {
        let node = scene.tree.nodes.get_mut(&other).unwrap();
        let radius = 150.0 + 13.7 * step as f32;
        Arc::make_mut(&mut node.style).properties.clip = Some(star(radius, 11));
        let mut next = scene.commit(ResourceSeq(0));
        next.id = FrameId(step);
        next.frame.damage = frame_damage(&previous, next.viewport, &next.frame, ResourceSeq(0));
        assert_tiles_equal(&mut gpu, &next);
        assert!(gpu.tile_stats().reused > 0);
        previous = next;
    }
}

fn striped_scroller(scene: &mut Scene, parent: FragmentId, rect: Rect, content: f32) -> FragmentId {
    let mut style = PaintValues::default();
    style.box_paint.overflow = [Overflow::Hidden, Overflow::Auto];
    let node = scene.add(parent, rect, style);
    node.scroll = Some(Box::new(ScrollFrame {
        owner: node.owner,
        offset: Point::default(),
        generation: 0,
        moved: Default::default(),
        scrollport: rect,
        content: Rect::new(rect.origin.x, rect.origin.y, rect.size.width, content),
        pixel: [0.0; 2],
        gutter: Default::default(),
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
    }));
    let id = node.id;
    for row in 0..20 {
        // Whole steps of a channel, since a half can round either way.
        let shade = if row % 2 == 0 {
            color(230.0 / 255.0, 0.0, 0.0)
        } else {
            color(0.0, 0.0, 230.0 / 255.0)
        };
        scene.add(
            id,
            Rect::new(
                rect.origin.x,
                rect.origin.y + 60.0 * row as f32,
                rect.size.width,
                60.0,
            ),
            solid(shade),
        );
    }
    id
}

/// The scroller is in one tile, so no tile's pixels move. The blur shows it in
/// the tiles beside that one.
#[test]
fn a_small_scroller_shows_in_the_blurs_around_it() {
    let Some(mut gpu) = gpu() else { return };
    let place = Rect::new(40.0, 200.0, 300.0, 300.0);
    for inside in [false, true] {
        let mut scene = Scene::new([1100, 800], 1.0, solid(color(0.9, 0.9, 0.9)));
        let mut parent = ROOT;
        if inside {
            let mut style = PaintValues::default();
            style.properties.filters = Box::new([Filter::Blur(8.0)]);
            parent = scene.add(ROOT, place, style).id;
        }
        striped_scroller(&mut scene, parent, place, 1200.0);
        if !inside {
            let mut style = solid(PaintColor::srgb(1.0, 1.0, 1.0, 0.3));
            style.properties.backdrop_filters = Box::new([Filter::Blur(20.0)]);
            scene.add(ROOT, Rect::new(0.0, 514.0, 1100.0, 60.0), style);
        }
        let mut frame = scene.commit(ResourceSeq(0));
        assert_tiles_equal(&mut gpu, &frame);
        for step in 1..4 {
            let scroll = &mut frame.frame.property_trees.scrolls[1];
            scroll.initial_offset.y = 30.0 * step as f32;
            scroll.generation = step;
            scroll.moved.y = 30.0;
            frame.id = FrameId(step + 1);
            assert_tiles_equal(&mut gpu, &frame);
        }
    }
}

/// A box that can blur, fade, blend or filter what is behind it, in one of
/// eight ways.
fn random_effect(random: &mut impl FnMut(u32) -> f32, style: &mut PaintValues) {
    match random(8) as u32 {
        0 | 1 => style.properties.filters = random_filters(random),
        2 | 3 => {
            style.properties.backdrop_filters = random_filters(random);
            style.art.background_color.alpha = 0.3;
        }
        4 => style.properties.blend = BLENDS[1 + random(5) as usize],
        5 => style.properties.opacity = 0.25 + random(3) / 4.0,
        _ => {}
    }
}

/// Scrollers of all sizes, some in others, that scroll inside, under, over and
/// beside filters, backdrop filters and blend modes.
#[test]
fn random_scrolls_among_effects_match_a_full_draw() {
    let Some(mut gpu) = gpu() else { return };
    let (mut kept, mut drawn) = (0, 0);
    let mut failures = Vec::new();
    for seed in faded_seeds() {
        let mut state = 0x9e37_79b9_u32.wrapping_mul(seed + 1);
        let mut random = move |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state % below) as f32
        };
        // Not a fraction, where lavapipe can round an edge that a scroll moved
        // the other way, as in the test of a long page.
        let scale = [1.0, 1.0, 1.0, 2.0][seed as usize % 4];
        // In every third scene the only effects are in the scrollers, and out of
        // view until those scroll.
        let hidden = seed % 3 == 0;
        // More than one tile in each direction.
        let mut scene = Scene::new([1100, 700], scale, solid(color(0.8, 0.8, 0.8)));
        let mut cells = vec![[0.0, 0.0, 1100.0, 700.0].map(|side: f32| side / scale as f32)];
        // Beside each other, since a scroller that something covers moves no
        // pixels.
        for _ in 0..2 + random(5) as usize {
            let at = random(cells.len() as u32) as usize;
            let [x, y, w, h] = cells[at];
            // Often near where the tiles meet, so that an effect shows in a tile
            // that the scroller beside it is not in.
            let cut = |random: &mut dyn FnMut(u32) -> f32, from: f32, side: f32| {
                let tile = 512.0 / scale as f32 - from + random(80) - 40.0;
                let part = side * (random(7) + 1.0) / 8.0;
                let near = tile > 0.0 && tile < side && random(3) > 0.0;
                (if near { tile } else { part }).round()
            };
            let [first, second] = if w > h {
                let w1 = cut(&mut random, x, w);
                [[x, y, w1, h], [x + w1, y, w - w1, h]]
            } else {
                let h1 = cut(&mut random, y, h);
                [[x, y, w, h1], [x, y + h1, w, h - h1]]
            };
            cells[at] = first;
            cells.push(second);
        }
        let mut boxes = Vec::new();
        let mut scrollers = Vec::new();
        for (index, &[x, y, w, h]) in cells.iter().enumerate() {
            // Boxes that touch count as covering each other.
            let inset = 4.0 + random(3) * 4.0;
            let [w, h] = [w, h].map(|side| (side - 2.0 * inset).floor().max(1.0));
            let rect = Rect::new((x + inset).ceil(), (y + inset).ceil(), w, h);
            if index > 0 && random(2) == 0.0 {
                let mut style = solid(color(random(255) / 255.0, random(255) / 255.0, 0.2));
                style.art.background_color.alpha = [1.0, 0.5, 0.0][random(3) as usize];
                if !hidden {
                    random_effect(&mut random, &mut style);
                }
                boxes.push(scene.add(ROOT, rect, style).id);
                continue;
            }
            let mut around = ROOT;
            if !hidden && random(3) == 0.0 {
                let mut style = PaintValues::default();
                random_effect(&mut random, &mut style);
                around = scene.add(ROOT, rect, style).id;
            }
            let content = rect.size.height + 60.0 + random(600);
            let id = striped_scroller(&mut scene, around, rect, content);
            scrollers.push(id);
            // What scrolls in it: boxes with effects, or another scroller.
            for _ in 0..random(3) as usize {
                let above = if hidden { h + random(40) } else { 0.0 };
                let inner = Rect::new(
                    rect.origin.x + random(w as u32),
                    rect.origin.y + above + random((content - above) as u32),
                    random(w as u32) + 1.0,
                    random(h as u32) + 1.0,
                );
                if random(3) == 0.0 {
                    let content = inner.size.height + 100.0;
                    scrollers.push(striped_scroller(&mut scene, id, inner, content));
                } else {
                    let mut style = solid(color(0.2, random(255) / 255.0, 0.2));
                    random_effect(&mut random, &mut style);
                    boxes.push(scene.add(id, inner, style).id);
                }
            }
        }
        // Small ones over the borders of the cells.
        for _ in 0..if hidden { 0 } else { random(3) as usize } {
            let [x, y, w, h] = cells[random(cells.len() as u32) as usize];
            let rect = Rect::new(
                x + w - random(60),
                y + h - random(60),
                random(80) + 1.0,
                random(80) + 1.0,
            );
            let mut style = solid(color(random(255) / 255.0, 0.8, 0.2));
            random_effect(&mut random, &mut style);
            boxes.push(scene.add(ROOT, rect, style).id);
        }
        let mut previous = scene.commit(ResourceSeq(0));
        if let Some(differences) = tile_differences(&mut gpu, &previous) {
            failures.push(format!("seed {seed}, frame 1: {differences}"));
            continue;
        }
        let mut id = scrollers[0];
        for step in 2..9 {
            if random(3) == 0.0 {
                id = scrollers[random(scrollers.len() as u32) as usize];
            }
            for _ in 0..1 + random(8) as u32 / 7 {
                let node = scene.tree.nodes.get_mut(&id).unwrap();
                let scroll = node.scroll.as_mut().unwrap();
                let most = scroll.content.size.height - scroll.scrollport.size.height;
                let by = [1.0, 6.0, 20.0, 30.0, 40.0, 60.0, 200.0, 0.5][random(8) as usize];
                let back = scroll.offset.y > 0.0 && random(2) == 0.0;
                let by = if back { -by } else { by };
                let to = (scroll.offset.y + by).clamp(0.0, most);
                scroll.moved.y += to - scroll.offset.y;
                scroll.offset.y = to;
                scroll.generation += 1;
                if random(3) == 0.0 {
                    id = scrollers[random(scrollers.len() as u32) as usize];
                }
            }
            if random(6) == 0.0 && !boxes.is_empty() {
                let id = boxes[random(boxes.len() as u32) as usize];
                let node = scene.tree.nodes.get_mut(&id).unwrap();
                let style = Arc::make_mut(&mut node.style);
                style.art.background_color = color(random(255) / 255.0, 0.4, 0.4);
            }
            let mut next = scene.commit(ResourceSeq(0));
            next.id = FrameId(step);
            next.frame.damage = frame_damage(&previous, next.viewport, &next.frame, ResourceSeq(0));
            if let Some(differences) = tile_differences(&mut gpu, &next) {
                failures.push(format!("seed {seed}, frame {step}: {differences}"));
                break;
            }
            let stats = gpu.tile_stats();
            kept += usize::from(stats.reused + stats.shifted > 0);
            drawn += 1;
            previous = next;
        }
    }
    let count = failures.len();
    assert!(count == 0, "{count} failed\n{}", failures.join("\n"));
    assert!(kept > drawn / 30, "{kept} of {drawn} kept pixels");
}

/// Adds a box that keeps its identity from one scene to the next.
fn put(
    scene: &mut Scene,
    parent: FragmentId,
    id: u64,
    rect: Rect,
    style: PaintValues,
) -> &mut Fragment {
    let id = FragmentId(id);
    let around = scene.tree.nodes.get_mut(&parent).unwrap();
    around.children = [&*around.children, &[id]].concat().into();
    let node = fragment(id, Some(parent), rect, style);
    scene.tree.nodes.insert(id, node);
    scene.tree.nodes.get_mut(&id).unwrap()
}

fn scroll_in(node: &mut Fragment, content: f32, offset: f32) {
    let rect = node.border_box;
    node.scroll = Some(Box::new(ScrollFrame {
        owner: node.owner,
        offset: Point { x: 0.0, y: offset },
        generation: offset.to_bits().into(),
        moved: Default::default(),
        scrollport: rect,
        content: Rect::new(rect.origin.x, rect.origin.y, rect.size.width, content),
        pixel: [0.0; 2],
        gutter: Default::default(),
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
    }));
}

/// A note as an editor shows it: only the rows near the view are there, those
/// that come and go above it change the offset, and there are boxes around the
/// scrollport, over it and in its corners.
#[test]
fn random_rows_that_come_and_go_while_a_page_scrolls_match_a_full_draw() {
    let Some(mut gpu) = gpu() else { return };
    let font = FontInstanceId(4);
    let (sender, receiver) = resource_channel();
    let mut keys = std::collections::HashSet::new();
    let mut prefix = ResourceSeq(0);
    let (mut kept, mut drawn) = (0, 0);
    let mut failures = Vec::new();
    for seed in faded_seeds() {
        let mut state = 0x9e37_79b9_u32.wrapping_mul(seed + 1);
        let mut random = move |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state % below) as f32
        };
        let scale = [1.0, 2.0, 1.25, 1.5][seed as usize % 4];
        let css = [1100.0, 700.0].map(|side: f32| (side / scale as f32).floor());
        let around = [0.0, 4.0, 20.0][random(3) as usize];
        let round = [0.0, 9.0, 30.0][random(3) as usize];
        let line = random(3);
        let (shadow, overlay, fade) = (random(2) == 0.0, random(4), random(3) == 0.0);
        let port = Rect::new(
            around + 160.0,
            around + 40.0,
            css[0] - 2.0 * around - 160.0,
            css[1] - 2.0 * around - 40.0,
        );
        // Where the first row is, how high each is and what it shows.
        let mut top = port.origin.y + 3000.0;
        let mut first = 1000_u64;
        let mut rows: Vec<(f32, u32)> = (0..30)
            .map(|_| (20.0 + random(90) + random(4) / 4.0, random(9) as u32))
            .collect();
        let mut offset = 3000.0;
        let mut previous: Option<CommittedFrame> = None;
        for step in 1..10 {
            let mut scene = Scene::new([1100, 700], scale, solid(color(0.1, 0.1, 0.1)));
            scene.viewport.css = Size {
                width: 1100.0 / scale as f32,
                height: 700.0 / scale as f32,
            };
            let mut panel = solid(color(0.15, 0.2, 0.25));
            panel.box_paint.radii = [position(0.0, 0.0); 4].map(|_| Position2D {
                x: length(round),
                y: length(round),
            });
            let side = BorderSide {
                style: BorderStyle::Solid,
                color: color(0.6, 0.6, 0.6),
            };
            panel.box_paint.border = Edges {
                top: side,
                right: side,
                bottom: side,
                left: side,
            };
            panel.box_paint.overflow = [Overflow::Hidden, Overflow::Auto];
            if shadow {
                panel.art.box_shadows = Box::new([Shadow {
                    offset: point(3.0, 5.0),
                    blur: 12.0,
                    spread: 1.0,
                    color: color(0.0, 0.0, 0.0),
                    inset: false,
                }]);
            }
            let node = put(&mut scene, ROOT, 2, port, panel);
            node.border = Edges {
                top: line,
                right: line,
                bottom: line,
                left: line,
            };
            scroll_in(node, 20000.0, offset);
            let mut group = FragmentId(2);
            if fade {
                let mut style = PaintValues::default();
                style.properties.opacity = 0.75;
                let all = Rect::new(port.origin.x, port.origin.y, port.size.width, 20000.0);
                group = put(&mut scene, group, 3, all, style).id;
            }
            let mut y = top;
            for (index, &(height, kind)) in rows.iter().enumerate() {
                let id = (first + index as u64) * 10;
                let rect = Rect::new(port.origin.x + 30.0, y, 300.0, height - 4.0);
                y += height;
                let shade = color(0.3 + (id % 7) as f32 / 10.0, 0.4, 0.5);
                let mut style = PaintValues::default();
                match kind {
                    0 => {
                        style = solid(shade);
                        style.box_paint.radii = [Position2D {
                            x: length(6.0),
                            y: length(5.0),
                        }; 4];
                        put(&mut scene, group, id, rect, style);
                    }
                    1 => {
                        style.box_paint.border = Edges {
                            top: side,
                            right: side,
                            bottom: side,
                            left: side,
                        };
                        let line = Edges {
                            top: 1.0,
                            right: 1.0,
                            bottom: 1.0,
                            left: 1.0,
                        };
                        put(&mut scene, group, id, rect, style).border = line;
                    }
                    2 => {
                        style.box_paint.overflow = [Overflow::Hidden, Overflow::Auto];
                        let node = put(&mut scene, group, id, rect, style);
                        scroll_in(node, height * 2.0, 0.0);
                        let node = node.id;
                        put(&mut scene, node, id + 1, rect, solid(shade));
                    }
                    3 => {
                        style.box_paint.radii = [Position2D {
                            x: length(8.0),
                            y: length(8.0),
                        }; 4];
                        style.box_paint.overflow = [Overflow::Hidden, Overflow::Hidden];
                        let node = put(&mut scene, group, id, rect, style);
                        scroll_in(node, height, 0.0);
                        let node = node.id;
                        put(&mut scene, node, id + 1, rect, solid(shade));
                    }
                    4 => {
                        let node = put(&mut scene, group, id, rect, style);
                        node.kind = FragmentKind::Replaced;
                        node.content = svg_rect(Rect::new(0.5, 0.25, 14.0, 14.0), shade);
                    }
                    5 => {
                        style = solid(shade);
                        style.properties.filters = Box::new([Filter::Blur(5.0)]);
                        put(&mut scene, group, id, rect, style);
                    }
                    _ => {
                        // A virtual list can move its rows to where they are.
                        let mut rect = rect;
                        if kind == 8 {
                            let by = rect.origin.y.floor() - 7.0;
                            rect.origin.y -= by;
                            style.properties.transform = Box::new([Transform::Matrix([
                                [1.0, 0.0, 0.0, 0.0],
                                [0.0, 1.0, 0.0, 0.0],
                                [0.0, 0.0, 1.0, 0.0],
                                [0.0, by, 0.0, 1.0],
                            ])]);
                        }
                        let node = put(&mut scene, group, id, rect, style);
                        let baseline = rect.origin.y + 12.3;
                        let glyphs: Box<[_]> = (0..30)
                            .map(|i| PositionedGlyph {
                                glyph_id: (id as u32 + i) % 3,
                                position: point(rect.origin.x + 8.3 * i as f32, baseline),
                                cluster: i,
                            })
                            .collect();
                        for glyph in &glyphs {
                            let position = GlyphKey::snap(glyph.position, scale);
                            let key = GlyphKey::for_position(font, glyph.glyph_id, position, scale);
                            if keys.insert(key) {
                                let shade = 60 * glyph.glyph_id as u8;
                                prefix = sender
                                    .send(ResourceUpdate::PutGlyph {
                                        key,
                                        bitmap: solid_bitmap([6, 9], [shade, 80, 0, 255]),
                                        bearing: [0, 9],
                                        enlarged: 1.0,
                                    })
                                    .unwrap();
                            }
                        }
                        node.kind = FragmentKind::Text;
                        node.content = FragmentContent::Text(Box::new([PositionedRun {
                            outlines: None,
                            filled: false,
                            font,
                            scale: 1.0,
                            baseline,
                            bidi_level: 0,
                            source_ranges: Default::default(),
                            decoration_spans: Box::new([]),
                            glyphs,
                        }]));
                    }
                }
            }
            for index in 0..overlay as u64 {
                let rect = Rect::new(
                    port.origin.x + 100.0 + 210.0 * index as f32,
                    port.origin.y + 60.0 + 90.0 * index as f32,
                    70.0,
                    25.0,
                );
                let mut style = solid(color(0.9, 0.8, 0.1));
                match index {
                    0 => style.box_paint.radii = [position(0.5, 0.5); 4],
                    1 => {
                        style.properties.backdrop_filters = Box::new([Filter::Blur(4.0)]);
                        style.art.background_color.alpha = 0.2;
                    }
                    _ => style.properties.opacity = 0.5,
                }
                put(&mut scene, ROOT, 5 + index, rect, style);
            }

            gpu.drain_resources(&receiver).unwrap();
            let mut next = scene.commit(prefix);
            next.id = FrameId(step);
            if let Some(previous) = &previous {
                next.frame.damage =
                    frame_damage(previous, next.viewport, &next.frame, sender.changed());
            }
            // At this scale an f32 can't hold the place of most device pixels,
            // and where a soft edge moves to can round it the other way.
            let steps = u8::from(scale == 1.25);
            if let Some(differences) = tile_differences_over(&mut gpu, &next, steps) {
                failures.push(format!("seed {seed}, frame {step}: {differences}"));
                break;
            }
            kept += usize::from(gpu.tile_stats().shifted > 0);
            drawn += 1;
            previous = Some(next);

            let whole = |by: f32| ((f64::from(by) * scale).round() / scale) as f32;
            offset += whole([0.0, 7.0, 31.0, 90.0, -40.0][random(5) as usize]);
            match random(4) as u32 {
                0 => {
                    let (height, kind) = (20.0 + random(200) / 8.0, random(9) as u32);
                    rows.insert(0, (height, kind));
                    first -= 1;
                    // What the page thought was there was not as high.
                    let guess = whole(height + random(40));
                    top += guess - height;
                    offset += guess;
                    // The sums of many heights are a little off.
                    top += random(3) / 256.0;
                    rows.pop();
                }
                1 => {
                    top += rows.remove(0).0;
                    first += 1;
                    rows.push((20.0 + random(90), random(9) as u32));
                }
                2 => {
                    let at = random(rows.len() as u32) as usize;
                    rows[at].1 = random(9) as u32;
                }
                _ => {}
            }
        }
    }
    let count = failures.len();
    assert!(count == 0, "{count} failed\n{}", failures.join("\n"));
    assert!(kept > drawn / 3, "{kept} of {drawn} moved pixels");
}

/// The blur of a card below the scrollport reaches into it.
#[test]
fn a_blurred_card_next_to_a_scrollport_shows_its_change_inside() {
    let Some(mut gpu) = gpu() else { return };
    let port = Rect::new(0.0, 0.0, 600.0, 590.0);
    let mut previous: Option<CommittedFrame> = None;
    for step in 0..4_u8 {
        let mut scene = Scene::new([600, 600], 1.0, solid(color(1.0, 1.0, 1.0)));
        let mut style = solid(color(0.9, 0.9, 0.9));
        style.box_paint.overflow = [Overflow::Hidden, Overflow::Auto];
        let node = put(&mut scene, ROOT, 2, port, style);
        scroll_in(node, 2000.0, 3.0 * f32::from(step));
        let shade = [0.0, 0.0, 1.0, 1.0][usize::from(step)];
        let mut style = solid(color(1.0, shade, 0.0));
        style.properties.filters = Box::new([Filter::Blur(10.0)]);
        let card = Rect::new(100.0, 602.0, 300.0, 200.0);
        put(&mut scene, FragmentId(2), 3, card, style);
        let mut next = scene.commit(ResourceSeq(0));
        next.id = FrameId(u64::from(step) + 1);
        if let Some(previous) = &previous {
            next.frame.damage = frame_damage(previous, next.viewport, &next.frame, ResourceSeq(0));
        }
        assert_tiles_equal(&mut gpu, &next);
        assert!(step == 0 || gpu.tile_stats().shifted > 0);
        previous = Some(next);
    }
}

/// The insides of borders and shadows, clips that cut nothing off and boxes
/// under an opaque one are left out, and what is around them stays.
#[test]
fn a_framed_panel_over_the_window_shows_its_edges_and_nothing_under_it() {
    let Some(mut gpu) = gpu() else { return };
    let mut scene = Scene::new([400, 300], 1.0, solid(color(1.0, 0.0, 0.0)));
    let window = Rect::new(0.0, 0.0, 400.0, 300.0);
    scene.add(ROOT, window, solid(color(0.0, 1.0, 0.0)));
    let mut style = solid(color(0.0, 0.0, 1.0));
    let side = BorderSide {
        style: BorderStyle::Solid,
        color: color(0.0, 0.0, 0.0),
    };
    style.box_paint.border = Edges {
        top: side,
        right: side,
        bottom: side,
        left: side,
    };
    style.art.box_shadows = Box::new([Shadow {
        offset: point(0.0, 0.0),
        blur: 0.0,
        spread: 5.0,
        color: color(1.0, 1.0, 1.0),
        inset: false,
    }]);
    let panel = clip_box(&mut scene, ROOT, Rect::new(50.0, 40.0, 300.0, 200.0), style);
    scene.tree.nodes.get_mut(&panel).unwrap().border = Edges {
        top: 2.0,
        right: 2.0,
        bottom: 2.0,
        left: 2.0,
    };
    let half_out = Rect::new(340.0, 100.0, 40.0, 40.0);
    scene.add(panel, half_out, solid(color(1.0, 0.0, 0.0)));
    let pixels = scene.render(&mut gpu, ResourceSeq(0)).unwrap();
    let blue = [0, 0, 255, 255];
    let black = [0, 0, 0, 255];
    assert_eq!(pixels.at(10, 10), [0, 255, 0, 255]);
    for (x, y) in [(47, 100), (352, 60), (200, 37), (200, 242), (46, 200)] {
        assert_eq!(pixels.at(x, y), WHITE, "{x}, {y}");
    }
    for (x, y) in [(50, 100), (51, 41), (349, 60), (200, 40), (200, 239)] {
        assert_eq!(pixels.at(x, y), black, "{x}, {y}");
    }
    for (x, y) in [(52, 42), (200, 140), (339, 120), (347, 237)] {
        assert_eq!(pixels.at(x, y), blue, "{x}, {y}");
    }
    assert_eq!(pixels.at(345, 120), RED);
    assert_eq!(pixels.at(360, 120), [0, 255, 0, 255]);
}

/// A page that is still loading below the view changes the height of the group
/// around it all the time.
#[test]
fn a_faded_page_that_grows_below_the_window_draws_nothing_again() {
    let Some(mut gpu) = gpu() else { return };
    let mut previous: Option<CommittedFrame> = None;
    for step in 0..3_u8 {
        let mut scene = Scene::new([600, 600], 1.0, solid(color(1.0, 1.0, 1.0)));
        let height = 3000.0 + 500.0 * f32::from(step);
        let mut style = PaintValues::default();
        style.properties.opacity = 0.5;
        put(
            &mut scene,
            ROOT,
            2,
            Rect::new(0.0, 0.0, 600.0, height),
            style,
        );
        let group = FragmentId(2);
        let shown = Rect::new(20.0, 20.0, 500.0, 500.0);
        put(&mut scene, group, 3, shown, solid(color(0.2, 0.4, 0.6)));
        let below = Rect::new(20.0, 1000.0, 500.0, height - 1000.0);
        put(&mut scene, group, 4, below, solid(color(0.6, 0.4, 0.2)));
        let mut next = scene.commit(ResourceSeq(0));
        next.id = FrameId(u64::from(step) + 1);
        if let Some(previous) = &previous {
            next.frame.damage = frame_damage(previous, next.viewport, &next.frame, ResourceSeq(0));
        }
        assert_tiles_equal(&mut gpu, &next);
        assert!(step == 0 || gpu.tile_stats().rasterized == 0);
        previous = Some(next);
    }
}

/// A dialog over a page that a backdrop filter blurs all of. What is under the
/// filter is kept, and what is under the dialog is not drawn.
#[test]
fn a_dialog_over_a_blurred_page_stays_when_something_in_it_blinks() {
    let Some(mut gpu) = gpu() else { return };
    let window = Rect::new(0.0, 0.0, 600.0, 400.0);
    let mut scene = Scene::new([600, 400], 1.0, solid(color(1.0, 1.0, 1.0)));
    scene.add(
        ROOT,
        Rect::new(0.0, 0.0, 300.0, 400.0),
        solid(color(1.0, 0.0, 0.0)),
    );
    let mut style = solid(PaintColor::srgb(0.0, 0.0, 0.0, 0.3));
    style.properties.backdrop_filters = Box::new([Filter::Blur(4.0)]);
    scene.add(ROOT, window, style);
    let dialog = Rect::new(100.0, 50.0, 400.0, 300.0);
    let mut style = solid(color(0.9, 0.9, 0.9));
    style.stacking.position = PositionKind::Fixed;
    let dialog = scene.add(ROOT, dialog, style).id;
    let caret = Rect::new(200.0, 100.0, 2.0, 20.0);
    let caret = scene.add(dialog, caret, solid(color(0.0, 0.0, 0.0))).id;
    let mut previous = scene.commit(ResourceSeq(0));
    assert_tiles_equal(&mut gpu, &previous);
    for step in 2..6 {
        let style = &mut scene.tree.nodes.get_mut(&caret).unwrap().style;
        let shade = if step % 2 == 0 { 0.9 } else { 0.0 };
        Arc::make_mut(style).art.background_color = color(shade, shade, shade);
        let mut next = scene.commit(ResourceSeq(0));
        next.id = FrameId(step);
        next.frame.damage = frame_damage(&previous, next.viewport, &next.frame, ResourceSeq(0));
        assert_tiles_equal(&mut gpu, &next);
        previous = next;
    }
}
