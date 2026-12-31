// SPDX-License-Identifier: MIT

use std::{collections::BTreeMap, sync::Arc, time::Instant};

use color::{ColorSpaceTag as Tag, DynamicColor};
use vellium_types::{
    NodeId, Point, Rect, Size,
    fragment::{Attachment, GeometryBox},
    render::{FrameId, GlyphKey, ImageKey, PaintError, ResourceSeq, Viewport},
};

use crate::{
    ClipShape, Compose, FillRule, HitRegion, HitTestTree, PropertyRefs, PropertyTrees, ScrollAxis,
    ScrollId, groups,
    hit::element_target,
    input::*,
    properties::{Around, PropertyBuilder},
    retained::{Skipped, Step, Walk},
    spread::union,
    stacking::{PaintFragment, Phase, paint_order},
    text_line,
};

#[derive(Clone, Debug)]
pub struct Frame {
    pub focus: vellium_types::render::FrameFocus,
    pub display_list: Arc<Vec<DisplayItem>>,
    pub property_trees: PropertyTrees,
    pub hit_test: HitTestTree,
    pub resource_updates: ResourceSeq,
    pub damage: Damage,
    /// Editing geometry in the focused document's viewport CSS coordinates.
    pub ime_area: Option<(vellium_types::DocumentId, Rect)>,
    /// The `layout` and `layout-all` developer overlays, composited over the
    /// finished scene. `None` unless one of them is on; they never take part
    /// in hit testing or damage.
    pub overlay_items: Option<Arc<Vec<DisplayItem>>>,
}

impl Frame {
    /// The focused field's or editing host's caret in the window, after
    /// sampling scrolling and transforms. The IME is off without one.
    pub fn window_ime_area(&self) -> Option<Rect> {
        let (document, area) = self.ime_area?;
        let space = self.hit_test.document_spaces.get(&document)?;
        if space.0 == 0 {
            return Some(area);
        }
        let world = crate::world_transforms(&self.property_trees);
        crate::project_bounds(area, world[space.0 as usize])
    }
}

#[derive(Clone, Debug)]
pub struct CommittedFrame {
    pub id: FrameId,
    pub viewport: Viewport,
    pub frame: Frame,
    pub publication: Option<FramePublication>,
    /// Active in-page drag image overlay composited over the frame.
    pub drag_overlay: Option<crate::DragOverlay>,
    /// The render thread's developer overlays; `None` unless one is on.
    pub debug: Option<Arc<crate::DebugView>>,
}

#[derive(Clone, Copy, Debug)]
pub struct FramePublication {
    pub sequence: u64,
    pub paint_started: Instant,
    pub committed: Instant,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Damage {
    Full,
    Rects { base: FrameId, rects: Box<[Rect]> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ItemId(pub FragmentId, pub u32);

#[derive(Clone, Debug, PartialEq)]
pub struct DisplayItem {
    pub document: vellium_types::DocumentId,
    pub id: ItemId,
    pub bounds: Rect,
    pub properties: PropertyRefs,
    pub primitive: Primitive,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoundedRect {
    pub rect: Rect,
    /// Clockwise from the top left.
    pub radii: [Size; 4],
}

impl RoundedRect {
    pub fn new(rect: Rect, mut radii: [Size; 4]) -> Self {
        // A zero radius on either axis makes the corner square. Reduce all
        // remaining radii by the same factor if adjoining corners overlap.
        for radius in &mut radii {
            if radius.width <= 0.0 || radius.height <= 0.0 {
                *radius = Size::default();
            }
        }
        let [tl, tr, br, bl] = radii;
        let side_lengths = [
            (rect.size.width, tl.width + tr.width),
            (rect.size.width, bl.width + br.width),
            (rect.size.height, tl.height + bl.height),
            (rect.size.height, tr.height + br.height),
        ];
        let scale = side_lengths
            .into_iter()
            .filter(|(_, sum)| *sum > 0.0)
            .fold(1.0_f32, |scale, (side, sum)| scale.min(side.max(0.0) / sum));
        if scale < 1.0 {
            for radius in &mut radii {
                radius.width *= scale;
                radius.height *= scale;
            }
        }
        Self { rect, radii }
    }

    pub fn inset(self, [top, right, bottom, left]: [f32; 4]) -> Self {
        let edges = [(left, top), (right, top), (right, bottom), (left, bottom)];
        Self::new(
            Rect::new(
                self.rect.origin.x + left,
                self.rect.origin.y + top,
                (self.rect.size.width - left - right).max(0.0),
                (self.rect.size.height - top - bottom).max(0.0),
            ),
            std::array::from_fn(|i| Size {
                width: (self.radii[i].width - edges[i].0).max(0.0),
                height: (self.radii[i].height - edges[i].1).max(0.0),
            }),
        )
    }
}

impl RoundedRect {
    /// The shape of a shadow that is wider by `spread` on each side, or
    /// narrower. A square corner stays square, and one with a radius below the
    /// spread gets less of it (CSS Borders 4, "outset-adjusted border radius").
    pub fn spread(self, spread: f32) -> Self {
        let shape = self.inset([-spread; 4]);
        if spread <= 0.0 {
            return shape;
        }
        let size = self.rect.size;
        let radii = self.radii.map(|radius| {
            let coverage = 2.0 * (radius.width / size.width).min(radius.height / size.height);
            let grown = |radius: f32| {
                if radius > spread || coverage > 1.0 {
                    return radius + spread;
                }
                let ratio = radius / spread;
                radius + spread * (1.0 - (1.0 - ratio).powi(3) * (1.0 - coverage.powi(3)))
            };
            if radius == Size::default() {
                radius
            } else {
                Size {
                    width: grown(radius.width),
                    height: grown(radius.height),
                }
            }
        });
        Self::new(shape.rect, radii)
    }
}

/// Straight alpha. Components are in the color space named by the value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaintColor {
    pub space: ColorSpace,
    pub rgba: [f32; 4],
}

impl PaintColor {
    pub fn dynamic(self) -> DynamicColor {
        let mut components = self.rgba;
        if self.space == ColorSpace::DisplayP3Linear {
            let [r, g, b, _] = components;
            components[..3].copy_from_slice(&[
                0.48657095 * r + 0.2656677 * g + 0.19821729 * b,
                0.22897457 * r + 0.69173855 * g + 0.07928691 * b,
                0.04511338 * g + 1.0439444 * b,
            ]);
        }
        DynamicColor {
            cs: self.space.tag(),
            flags: Default::default(),
            components,
        }
    }

    pub const fn srgb(rgba: [f32; 4]) -> Self {
        Self {
            space: ColorSpace::Srgb,
            rgba,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorSpace {
    Srgb,
    SrgbLinear,
    DisplayP3,
    DisplayP3Linear,
    A98Rgb,
    ProPhotoRgb,
    Rec2020,
    XyzD50,
    XyzD65,
    Lab,
    Lch,
    Oklab,
    Oklch,
    Hsl,
    Hwb,
}

impl ColorSpace {
    pub fn tag(self) -> Tag {
        match self {
            ColorSpace::Srgb => Tag::Srgb,
            ColorSpace::SrgbLinear => Tag::LinearSrgb,
            ColorSpace::DisplayP3 => Tag::DisplayP3,
            ColorSpace::A98Rgb => Tag::A98Rgb,
            ColorSpace::ProPhotoRgb => Tag::ProphotoRgb,
            ColorSpace::Rec2020 => Tag::Rec2020,
            ColorSpace::XyzD50 => Tag::XyzD50,
            ColorSpace::XyzD65 | ColorSpace::DisplayP3Linear => Tag::XyzD65,
            ColorSpace::Lab => Tag::Lab,
            ColorSpace::Lch => Tag::Lch,
            ColorSpace::Oklab => Tag::Oklab,
            ColorSpace::Oklch => Tag::Oklch,
            ColorSpace::Hsl => Tag::Hsl,
            ColorSpace::Hwb => Tag::Hwb,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BorderStyle {
    #[default]
    None,
    Hidden,
    Solid,
    Dotted,
    Dashed,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BorderSide {
    pub width: f32,
    pub style: BorderStyle,
    pub color: PaintColor,
    /// The colour came from the `currentcolor` keyword, which Chromium's
    /// inset, outset, groove and ridge borders replace with a fixed grey.
    pub current_color: bool,
}

impl BorderSide {
    /// Whether the side shades its colour into a three-dimensional bevel.
    pub fn is_bevel(self) -> bool {
        matches!(
            self.style,
            BorderStyle::Groove | BorderStyle::Ridge | BorderStyle::Inset | BorderStyle::Outset
        )
    }

    fn visible(self) -> bool {
        // A `currentcolor` bevel is opaque grey whatever the text colour.
        self.width > 0.0
            && (self.color.rgba[3] > 0.0 || self.current_color && self.is_bevel())
            && !matches!(self.style, BorderStyle::None | BorderStyle::Hidden)
    }
}

impl Default for BorderSide {
    fn default() -> Self {
        Self {
            width: 0.0,
            style: BorderStyle::None,
            color: PaintColor::srgb([0.0; 4]),
            current_color: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub offset: Point,
    pub blur: f32,
    pub spread: f32,
    pub color: PaintColor,
    pub inset: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientGeometry {
    Linear { start: Point, end: Point },
    Radial { center: Point, radii: Size },
    Conic { center: Point, start_angle: f32 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HueInterpolation {
    #[default]
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub geometry: GradientGeometry,
    pub interpolation: ColorSpace,
    pub hue: HueInterpolation,
    pub stops: Box<[(f32, PaintColor)]>,
    pub repeating: bool,
    pub hints: Box<[Option<f32>]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageSource {
    Decoded(ImageKey),
    Canvas { id: NodeId, version: ResourceSeq },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SamplingMode {
    Nearest,
    Linear,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ImageQuad {
    pub source: ImageSource,
    pub src: Rect,
    pub dst: Rect,
    pub sampling: SamplingMode,
}

#[derive(Clone, Debug)]
pub struct GlyphRun {
    pub color: PaintColor,
    /// The positions are snapped for the layout's own scale, and not for any
    /// other that a key has.
    pub glyphs: Arc<[(GlyphKey, Point)]>,
    /// See [`PositionedRun::ink`]. It follows from the glyphs.
    pub ink: Rect,
}

/// Text that did not change keeps its glyphs, which spares a walk over them.
impl PartialEq for GlyphRun {
    fn eq(&self, other: &Self) -> bool {
        self.color == other.color
            && (Arc::ptr_eq(&self.glyphs, &other.glyphs) || self.glyphs == other.glyphs)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PathBrush {
    Color(PaintColor),
    Gradient(Arc<Gradient>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PathPaint {
    pub path: Arc<kurbo::BezPath>,
    pub fill: Option<(PathBrush, FillRule)>,
    pub stroke: Option<(PathBrush, kurbo::Stroke)>,
}

impl PathPaint {
    pub fn bounds(&self) -> kurbo::Rect {
        let stroke = self.stroke.as_ref().map_or(0.0, |(_, stroke)| {
            stroke.width * stroke.miter_limit.max(1.0) * 0.5
        });
        kurbo::Shape::bounding_box(&*self.path).inflate(stroke, stroke)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Primitive {
    RoundedRect {
        shape: RoundedRect,
        color: PaintColor,
    },
    Border {
        shape: RoundedRect,
        sides: [BorderSide; 4],
    },
    Scrollbar {
        scroll: ScrollId,
        bar: crate::Scrollbar,
    },
    Shadow {
        shape: RoundedRect,
        shadow: Shadow,
    },
    Image(ImageQuad),
    BackgroundImage {
        shape: RoundedRect,
        origin: Rect,
        layer: vellium_types::fragment::BackgroundLayer,
    },
    ImagePiece(crate::ImagePiece),
    Backdrop,
    GradientRamp {
        shape: RoundedRect,
        key: vellium_types::render::GradientKey,
        geometry: GradientGeometry,
        stop_range: [f32; 2],
        repeating: bool,
    },
    GlyphRun(GlyphRun),
    Path(PathPaint),
}

#[cfg(test)]
pub(crate) fn build_resolved_frame(
    tree: &FragmentTree,
    mirror: &dyn MirrorRead,
    resource_updates: ResourceSeq,
) -> Result<Frame, PaintError> {
    build_resolved_documents::<crate::shared::Mirror<'_>, _>(
        tree,
        mirror,
        resource_updates,
        BTreeMap::new(),
        None,
        Default::default(),
    )
    .map(|(frame, ..)| frame)
}

/// Where the walks read a document's fragments, in the document's space.
pub(crate) trait Source {
    fn document(&self) -> vellium_types::DocumentId;
    fn root(&self) -> FragmentId;
    /// Fragment `id`, given where the space of its geometry starts.
    fn fragment(&mut self, id: FragmentId, origin: Point) -> Option<Arc<Fragment>>;
}

impl Source for &FragmentTree {
    fn document(&self) -> vellium_types::DocumentId {
        self.document
    }

    fn root(&self) -> FragmentId {
        self.root
    }

    fn fragment(&mut self, id: FragmentId, _: Point) -> Option<Arc<Fragment>> {
        self.nodes.get(&id).cloned()
    }
}

/// How a frame is painted, apart from its documents.
#[derive(Default)]
pub(crate) struct FrameSettings {
    pub focus: vellium_types::render::FrameFocus,
    pub overlays: vellium_types::render::DebugOverlays,
    /// Where the compositor has scrolled ahead of the documents.
    pub ahead: BTreeMap<vellium_types::DocumentNode, crate::ScrollAhead>,
}

pub(crate) fn build_resolved_documents<M: MirrorRead, S: Source>(
    mut tree: S,
    mirror: &dyn MirrorRead,
    resource_updates: ResourceSeq,
    children: BTreeMap<vellium_types::DocumentNode, (S, M)>,
    menu: Option<(S, M, Rect)>,
    settings: FrameSettings,
) -> Result<(Frame, crate::PaintCounts, Option<Walk>), PaintError> {
    let FrameSettings {
        focus,
        overlays,
        ahead,
    } = settings;
    let mut properties = PropertyBuilder::new();
    properties.ahead = ahead;
    let walk = (children.is_empty() && menu.is_none() && overlays.is_empty()).then(Walk::default);
    let mut paint = WindowPaint {
        walk,
        groups: 0,
        overlays,
        overlay_items: Vec::new(),
        properties,
        display_list: Vec::new(),
        hit_regions: Vec::new(),
        document_spaces: BTreeMap::new(),
        document_clips: BTreeMap::new(),
        resource_updates,
        children,
    };
    let window = PropertyRefs::default();
    if let Some((mut menu, menu_mirror, app)) = menu {
        let clip = paint.properties.add_clip(window, ClipShape::Rect(app));
        let space = paint.properties.add_transform(
            clip,
            NodeId::NONE,
            crate::properties::translation(app.origin.x, app.origin.y, 0.),
        );
        paint.document(&mut tree, mirror, space, true)?;
        paint.document(&mut menu, &menu_mirror, window, true)?;
    } else {
        paint.document(&mut tree, mirror, window, true)?;
    }
    let counts = crate::PaintCounts {
        paint_groups_rebuilt: paint.groups,
        display_items_rebuilt: paint.display_list.len() as u64,
        hit_regions_rebuilt: paint.hit_regions.len() as u64,
        ..Default::default()
    };
    let frame = Frame {
        focus,
        display_list: Arc::new(paint.display_list),
        property_trees: paint.properties.finish(),
        hit_test: HitTestTree {
            active_menu: None,
            regions: paint.hit_regions.into(),
            document_spaces: Arc::new(paint.document_spaces),
            document_clips: Arc::new(paint.document_clips),
        },
        resource_updates,
        damage: Damage::Full,
        ime_area: None,
        overlay_items: (!paint.overlay_items.is_empty()
            || overlays.intersects(
                vellium_types::render::DebugOverlays::LAYOUT
                    .union(vellium_types::render::DebugOverlays::LAYOUT_ALL),
            ))
        .then(|| Arc::new(paint.overlay_items)),
    };
    Ok((frame, counts, paint.walk))
}

struct WindowPaint<M, S> {
    /// Kept for a window with a single document.
    walk: Option<Walk>,
    /// The group fragments painted so far.
    groups: u64,
    overlays: vellium_types::render::DebugOverlays,
    overlay_items: Vec<DisplayItem>,
    properties: PropertyBuilder,
    display_list: Vec<DisplayItem>,
    hit_regions: Vec<HitRegion>,
    document_spaces: BTreeMap<vellium_types::DocumentId, crate::TransformId>,
    document_clips: BTreeMap<vellium_types::DocumentId, crate::ClipId>,
    resource_updates: ResourceSeq,
    children: BTreeMap<vellium_types::DocumentNode, (S, M)>,
}

impl<M: MirrorRead, S: Source> WindowPaint<M, S> {
    fn document(
        &mut self,
        tree: &mut S,
        mirror: &dyn MirrorRead,
        viewport: PropertyRefs,
        pickable: bool,
    ) -> Result<(), PaintError> {
        let document = tree.document();
        self.document_spaces.insert(document, viewport.transform);
        self.document_clips.insert(document, viewport.clip);
        self.properties.document = document;
        self.properties.viewport = viewport;
        let mut skipped = Vec::new();
        let fragments = prepare(tree, &mut self.properties, true, &mut skipped)?;
        self.groups += fragments
            .iter()
            .filter(|paint| paint.fragment.kind == FragmentKind::Group)
            .count() as u64;
        let hidden = self.properties.hidden_effects();
        crate::debug_overlay::build(
            self.overlays,
            document,
            &fragments,
            mirror,
            &mut self.overlay_items,
        );
        let mut steps = Vec::new();
        let mut result = Ok(());
        paint_order(&fragments, tree.root(), |index, phase| {
            let paint = &fragments[index];
            let fragment = &*paint.fragment;
            // As in Chromium, a hidden box does not mask what shows in it.
            if !fragment.style.visible || result.is_err() {
                return;
            }
            if self.walk.is_some() {
                steps.push(Step {
                    index: index as u32,
                    phase,
                    items: self.display_list.len() as u32,
                    regions: self.hit_regions.len() as u32,
                });
            }
            let regions = self.hit_regions.len();
            emit(
                (&fragments, index, phase),
                &hidden,
                self.resource_updates,
                (mirror, pickable),
                &mut self.properties,
                (&mut self.display_list, &mut self.hit_regions),
            );
            if pickable
                && matches!(phase, Phase::Decoration)
                && takes_hits(fragment)
                && self.hit_regions.len() == regions
            {
                // The DOM alone could give it a hit region.
                self.walk = None;
            }
            if matches!(phase, Phase::Content)
                && fragment.kind == FragmentKind::EmbeddedDocument
                && let Some((mut child, child_mirror)) =
                    self.children.remove(&document.node(fragment.owner))
            {
                let content = RoundedRect::new(fragment.border_box, fragment.style.radii)
                    .inset(fragment.border)
                    .inset(fragment.padding);
                if content.rect.size.width > 0.0 && content.rect.size.height > 0.0 {
                    let clipped = self
                        .properties
                        .add_clip(paint.content, ClipShape::RoundedRect(content));
                    let origin = content.rect.origin;
                    let space = self.properties.add_transform(
                        clipped,
                        fragment.owner,
                        crate::properties::translation(origin.x, origin.y, 0.0),
                    );
                    result = self.document(
                        &mut child,
                        &child_mirror,
                        space,
                        pickable && fragment.style.pointer_events,
                    );
                    self.properties.document = document;
                    self.properties.viewport = viewport;
                }
            }
        });
        if let Some(walk) = &mut self.walk {
            let masks = (0..fragments.len())
                .filter(|&index| groups::draws_text(&fragments[index].fragment.style))
                .map(|index| groups::around_text(&fragments, index))
                .collect();
            *walk = Walk {
                document,
                masks,
                fragments,
                skipped,
                hidden,
                steps,
                ahead: self.properties.ahead.clone(),
            };
        }
        result
    }
}

/// Puts out what a fragment draws in a phase, and where it takes hits if it is
/// pickable.
pub(crate) fn emit(
    (fragments, index, phase): (&[PaintFragment], usize, Phase),
    hidden: &[bool],
    resource_updates: ResourceSeq,
    (mirror, pickable): (&dyn MirrorRead, bool),
    properties: &mut PropertyBuilder,
    (items, regions): (&mut Vec<DisplayItem>, &mut Vec<HitRegion>),
) {
    let paint = &fragments[index];
    let fragment = &paint.fragment;
    let refs = match phase {
        Phase::Content => paint.content,
        _ => paint.decoration,
    };
    if !hidden[refs.effect.0 as usize] {
        let mut painter = ItemBuilder::new(paint, phase, properties, items);
        match phase {
            Phase::Decoration if fragment.kind == FragmentKind::Viewport => {
                painter.canvas(paint.content, groups::canvas_box(fragments));
            }
            Phase::Decoration => {
                painter.decoration(paint.content, || groups::texts_in(fragments, index, mirror))
            }
            Phase::Content => painter.content(resource_updates),
            Phase::Collapsed => painter.collapsed(),
            Phase::Outline => painter.outline(),
            Phase::Chrome => {
                painter.scrollbars();
                painter.resize_grip();
            }
            Phase::Mask => painter.mask(
                || groups::texts_in(fragments, index, mirror),
                || groups::has_layers(fragments, index),
            ),
        }
    }
    if pickable {
        append_hit_regions(regions, phase, paint, mirror, properties);
    }
}

/// Rebuild the synchronous hit-test view from the current layout snapshot.
/// The hit regions of a document, all of them, or with `ahead` only those
/// that a view at those offsets can reach.
pub(crate) fn build_resolved_hit_test(
    mut tree: impl Source,
    mirror: &dyn MirrorRead,
    ahead: Option<BTreeMap<vellium_types::DocumentNode, crate::ScrollAhead>>,
) -> Result<(HitTestTree, PropertyTrees), PaintError> {
    let mut properties = PropertyBuilder::new();
    let document = tree.document();
    properties.document = document;
    let cull = ahead.is_some();
    properties.ahead = ahead.unwrap_or_default();
    let fragments = prepare(&mut tree, &mut properties, cull, &mut Vec::new())?;
    let mut regions = Vec::new();
    paint_order(&fragments, tree.root(), |index, phase| {
        let fragment = &fragments[index];
        if fragment.fragment.style.visible {
            append_hit_regions(&mut regions, phase, fragment, mirror, &properties);
        }
    });
    Ok((
        HitTestTree {
            active_menu: None,
            regions: regions.into(),
            document_spaces: Arc::new(BTreeMap::from([(document, properties.viewport.transform)])),
            document_clips: Arc::new(BTreeMap::from([(document, properties.viewport.clip)])),
        },
        properties.finish(),
    ))
}

/// The fragments to paint in tree order, with their properties. With `cull`,
/// groups whose ink is out of reach of the screen are left out with what is
/// below them, and so are never read from `tree`. Those and the ones without
/// a box go to `skipped`. Fails if groups in reach have yet to get what is
/// below them.
fn prepare(
    tree: &mut impl Source,
    properties: &mut PropertyBuilder,
    cull: bool,
    skipped: &mut Vec<Skipped>,
) -> Result<Vec<PaintFragment>, PaintError> {
    let mut fragments = Vec::new();
    let mut late = Vec::new();
    properties.start_document();
    let root = tree.root();
    let mut screen = Rect::default();
    let start = (properties.viewport, Around::NOTHING);
    let mut pending = vec![(root, None, start, Point::default())];
    while let Some((id, parent, (inherited, around), origin)) = pending.pop() {
        let fragment = tree
            .fragment(id, origin)
            .ok_or(PaintError::MissingFragment(id.0))?;
        if id == root {
            screen = fragment.border_box;
            properties.screen = fragment
                .scroll
                .as_deref()
                .map_or(screen, |frame| frame.scrollport);
        }
        if fragment.id != id || fragment.parent != parent {
            return Err(PaintError::InvalidFragment(id.0));
        }
        let boxless = fragment.style.display == Display::None;
        let by = fragment
            .ink_overflow
            .filter(|_| cull && !boxless)
            .and_then(|ink| properties.culls(ink, inherited, screen));
        if boxless || by.is_some() {
            skipped.push(Skipped {
                id,
                origin,
                space: inherited.transform,
                by,
            });
            continue;
        }
        if matches!(fragment.content, FragmentContent::Late) {
            late.push(id);
            continue;
        }
        let nodes = properties.node_count();
        let (decoration, content, descendants) = properties
            .add(&fragment, inherited, around, root)
            .ok_or(PaintError::InvalidFragment(id.0))?;
        // The fragments below a group start their space at its border box.
        let inner = if fragment.kind == FragmentKind::Group {
            fragment.border_box.origin
        } else {
            origin
        };
        let around = around.inside(&fragment);
        pending.extend(
            fragment
                .children
                .iter()
                .rev()
                .map(|child| (*child, Some(id), (descendants, around), inner)),
        );
        fragments.push(PaintFragment {
            id,
            fragment,
            decoration,
            content,
            origin,
            space: inherited.transform,
            will_move: around.will_move,
            plain: properties.node_count() == nodes,
        });
    }
    if late.is_empty() {
        Ok(fragments)
    } else {
        Err(PaintError::Late(late))
    }
}

fn append_hit_regions(
    regions: &mut Vec<HitRegion>,
    phase: Phase,
    paint: &PaintFragment,
    mirror: &dyn MirrorRead,
    properties: &PropertyBuilder,
) {
    if matches!(phase, Phase::Decoration) {
        regions.extend(build_hit_region(paint, mirror, properties));
    } else if matches!(phase, Phase::Chrome) {
        let fragment = &*paint.fragment;
        let viewport = fragment.kind == FragmentKind::Viewport;
        let scroll = paint.content.scroll;
        for (bounds, bar) in scrollbar_items(fragment) {
            let Some(target) = hit_target(fragment, true, mirror) else {
                continue;
            };
            regions.push(HitRegion {
                document: properties.document,
                target,
                props: paint.decoration,
                shape: RoundedRect::new(bounds, Default::default()),
                pointer_events: fragment.style.pointer_events,
                cursor: Default::default(),
                listeners: mirror.path_listeners(target),
                scroll,
                scrollbar: Some(crate::ScrollbarRegion { bar, viewport }),
                drawn: false,
            });
        }
        // Over the scrollbars and all content, as in Chromium.
        if let Some(grip) = fragment.style.resize_grip
            && let Some(region) = build_hit_region(paint, mirror, properties)
        {
            let border_box = RoundedRect::new(fragment.border_box, Default::default());
            let area = grip.area(border_box.inset(fragment.border).rect);
            regions.push(HitRegion {
                shape: RoundedRect::new(area, Default::default()),
                cursor: match grip {
                    ResizeGrip::Left => Cursor::SwResize,
                    ResizeGrip::Right => Cursor::SeResize,
                },
                ..region
            });
        }
    }
}

/// The element that a hit on the fragment, or on its scrollbars, goes to.
pub(crate) fn hit_target(
    fragment: &Fragment,
    scrollbar: bool,
    mirror: &dyn MirrorRead,
) -> Option<NodeId> {
    let target = if scrollbar && fragment.kind == FragmentKind::Viewport {
        mirror.document_element()
    } else {
        element_target(mirror, fragment.owner)
    };
    target.or(scrollbar.then_some(fragment.owner))
}

fn scrollbar_items(fragment: &Fragment) -> impl Iterator<Item = (Rect, crate::Scrollbar)> + '_ {
    [
        Some(ScrollAxis::Horizontal),
        Some(ScrollAxis::Vertical),
        None,
    ]
    .into_iter()
    .filter_map(|axis| {
        let appearance = fragment.style.scrollbars.as_ref()?;
        if axis.is_none() && appearance.overlay {
            return None;
        }
        let bar = crate::Scrollbar {
            dark_surface: appearance.overlay
                && crate::scrollbar::dark_background(fragment.style.background),
            appearance: appearance.clone(),
            axis,
        };
        let bounds = bar.bounds(fragment.scroll.as_deref()?.scrollport);
        (bounds.size.width > 0. && bounds.size.height > 0.).then_some((bounds, bar))
    })
}

fn takes_hits(fragment: &Fragment) -> bool {
    !matches!(
        fragment.kind,
        FragmentKind::Viewport | FragmentKind::Line | FragmentKind::Group
    )
}

fn build_hit_region(
    paint: &PaintFragment,
    mirror: &dyn MirrorRead,
    properties: &PropertyBuilder,
) -> Option<HitRegion> {
    let fragment = &*paint.fragment;
    if !takes_hits(fragment) {
        return None;
    }
    let target = hit_target(fragment, false, mirror)?;
    Some(HitRegion {
        document: properties.document,
        target,
        props: paint.decoration,
        shape: match &fragment.content {
            FragmentContent::Marker(marker) => RoundedRect::new(marker.area, Default::default()),
            _ => RoundedRect::new(fragment.border_box, fragment.style.radii),
        },
        cursor: fragment.style.cursor,
        pointer_events: fragment.style.pointer_events,
        listeners: mirror.path_listeners(target),
        scroll: paint.content.scroll,
        scrollbar: None,
        drawn: matches!(fragment.content, FragmentContent::Svg(_)),
    })
}

struct ItemBuilder<'a, 'tree> {
    fragment: &'tree Fragment,
    list: &'a mut Vec<DisplayItem>,
    properties: &'a mut PropertyBuilder,
    refs: PropertyRefs,
    scroll: ScrollId,
    slot: u32,
    /// The next slot for text in a mask.
    mask_slot: u32,
    decoration: RoundedRect,
    will_move: bool,
}

/// The radius of a focus ring at the corners of a square box.
const RING_RADIUS: f32 = 4.0;

/// How far the light line around a focus ring reaches.
const RING_LIGHT: f32 = 1.0;

/// The box that the border, the backgrounds and the shadows go by.
fn decorated(fragment: &Fragment) -> Rect {
    let mut area = fragment.border_box;
    if let FragmentContent::Legend(gap) = fragment.content {
        area.origin.y += gap.inset;
        area.size.height -= gap.inset;
    }
    area
}

impl<'a, 'tree> ItemBuilder<'a, 'tree> {
    fn new(
        paint: &'tree PaintFragment,
        phase: Phase,
        properties: &'a mut PropertyBuilder,
        list: &'a mut Vec<DisplayItem>,
    ) -> Self {
        let fragment = &*paint.fragment;
        let (slot, refs) = match phase {
            Phase::Decoration => (0, paint.decoration),
            Phase::Content => (1, paint.content),
            // Such a table has no content of its own.
            Phase::Collapsed => (1, paint.decoration),
            Phase::Outline => (2, paint.decoration),
            Phase::Chrome => (1 << 31, paint.decoration),
            Phase::Mask => (3 << 30, paint.decoration),
        };
        Self {
            fragment,
            list,
            properties,
            refs,
            scroll: paint.content.scroll,
            slot,
            mask_slot: 1 << 30,
            decoration: RoundedRect::new(decorated(fragment), fragment.style.radii),
            will_move: paint.will_move,
        }
    }

    /// The background of the page. Its images scroll with it and are placed on
    /// the box of the root element.
    fn canvas(&mut self, inside: PropertyRefs, root: Option<&Fragment>) {
        let style = &self.fragment.style;
        let screen = RoundedRect::new(self.fragment.border_box, Default::default());
        let everywhere = RoundedRect::new(self.scrolled_area(), Default::default());
        if style.background.rgba[3] > 0.0 {
            self.background_color(self.refs, screen, style.background);
        }
        let blended = style.background_layers.iter().any(blends);
        for layer in style.background_layers.iter().rev() {
            let mut refs = inside;
            if blended && blends(layer) {
                refs = self
                    .properties
                    .add_group(refs, everywhere.rect, layer.layer.blend);
            }
            let placed = root.map(|root| {
                let own = RoundedRect::new(root.border_box, Default::default());
                match layer.layer.origin {
                    GeometryBox::Padding => own.inset(root.border),
                    GeometryBox::Content => own.inset(add_edges(root.border, root.padding)),
                    _ => own,
                }
            });
            let layer = BackgroundLayer {
                origin: placed.map_or(layer.origin, |placed| placed.rect),
                ..layer.clone()
            };
            self.background_layer(&layer, refs, refs, |_, _| everywhere);
        }
    }

    fn push(&mut self, bounds: Rect, primitive: Primitive) {
        self.push_with(self.refs, bounds, primitive);
    }

    fn push_with(&mut self, properties: PropertyRefs, bounds: Rect, primitive: Primitive) {
        if bounds.size.width > 0.0 && bounds.size.height > 0.0 {
            self.list.push(DisplayItem {
                document: self.properties.document,
                id: ItemId(self.fragment.id, self.slot),
                bounds,
                properties,
                primitive,
            });
        }
        self.slot += 3; // Chrome uses the upper half of the slot space.
    }

    fn area(&self, area: BoxArea) -> RoundedRect {
        match area {
            BoxArea::Border | BoxArea::Text => self.decoration,
            BoxArea::Padding => self.decoration.inset(self.border_widths()),
            BoxArea::Content => self
                .decoration
                .inset(add_edges(self.border_widths(), self.fragment.padding)),
        }
    }

    /// `inside` has the properties of what is in the box, and `texts` gives
    /// the text that a background can be clipped to.
    fn decoration(&mut self, inside: PropertyRefs, texts: impl Fn() -> Vec<&'tree Fragment>) {
        let style = &self.fragment.style;
        if matches!(self.fragment.kind, FragmentKind::Line | FragmentKind::Text) {
            return;
        }
        let shape = self.decoration;
        if !style.backdrop.is_empty() {
            self.push(shape.rect, Primitive::Backdrop);
        }
        for &shadow in style.shadows.iter().rev().filter(|s| !s.inset) {
            let bounds = shadow_bounds(shape, &shadow);
            self.push(bounds, Primitive::Shadow { shape, shadow });
        }
        if !style.background_propagated {
            match &self.fragment.content {
                FragmentContent::Cells(cells) => {
                    for &cell in cells {
                        self.background(inside, &texts, |_, _| cell);
                    }
                }
                _ => self.background(inside, &texts, Self::area),
            }
        }
        for &shadow in style.shadows.iter().rev().filter(|s| s.inset) {
            let shape = self.area(BoxArea::Padding);
            self.push(shape.rect, Primitive::Shadow { shape, shadow });
        }
        if let Some((image, area, pixel)) = &style.border_image {
            self.border_image(image, *area, *pixel);
        } else if style.border.iter().any(|side| side.visible()) {
            let FragmentContent::Legend(gap) = self.fragment.content else {
                self.border(shape, style.border);
                return;
            };
            // All of it but where the legend is.
            let [left, top] = [shape.rect.origin.x, shape.rect.origin.y - gap.inset];
            let [start, end] = [left + gap.left, left + gap.left + gap.width];
            let right = left + shape.rect.size.width;
            let bottom = shape.rect.origin.y + shape.rect.size.height;
            let below = top + gap.height;
            let around = self.refs;
            for [x, y, right, bottom] in [
                [left, top, start, bottom],
                [start.max(left), below, end.min(right), bottom],
                [end, top, right, bottom],
            ] {
                if x < right && y < bottom {
                    let part = Rect::new(x, y, right - x, bottom - y);
                    self.refs = self.properties.add_clip(around, ClipShape::Rect(part));
                    self.border(shape, style.border);
                }
            }
            self.refs = around;
        }
    }

    /// The widths of the border as it is drawn.
    fn border_widths(&self) -> [f32; 4] {
        let mut widths = self.fragment.border;
        if let FragmentContent::Legend(gap) = self.fragment.content {
            widths[0] = gap.border;
        }
        widths
    }

    fn border_image(
        &mut self,
        image: &vellium_types::fragment::BorderImage,
        area: Rect,
        pixel: f32,
    ) {
        let own = crate::border_image::area(image, self.decoration.rect, self.fragment.border);
        let mut refs = self.refs;
        if own != area {
            // Of an inline box that goes on in other lines.
            refs = self.properties.add_clip(refs, ClipShape::Rect(own));
        }
        for piece in crate::border_image::pieces(image, area, self.fragment.border, pixel) {
            self.push_with(refs, piece.to, Primitive::ImagePiece(piece));
        }
    }

    /// Draws a border. Each line of a double one is a border of its own, whole
    /// CSS pixels wide as in Chromium, and the gap takes what is over.
    fn border(&mut self, shape: RoundedRect, mut sides: [BorderSide; 4]) {
        let mut lines = [0.0; 4];
        for (side, line) in sides.iter_mut().zip(&mut lines) {
            if side.style == BorderStyle::Double {
                // Snapped widths are within half a pixel of the CSS width.
                let width = side.width.round();
                if width < 3.0 {
                    side.style = BorderStyle::Solid;
                } else {
                    *line = ((width + 1.0) / 3.0).floor();
                }
            }
        }
        if lines != [0.0; 4] {
            let line = |i: usize| BorderSide {
                width: lines[i],
                style: BorderStyle::Solid,
                ..sides[i]
            };
            // Sides with another style keep their room at the corners.
            let room = |i: usize| BorderSide {
                style: BorderStyle::None,
                ..sides[i]
            };
            let doubled = |i: usize| lines[i] > 0.0;
            let outer = std::array::from_fn(|i| if doubled(i) { line(i) } else { room(i) });
            let inner = std::array::from_fn(|i| {
                if doubled(i) {
                    line(i)
                } else {
                    Default::default()
                }
            });
            let inside = shape.inset(std::array::from_fn(|i| sides[i].width - lines[i]));
            self.push(
                shape.rect,
                Primitive::Border {
                    shape,
                    sides: outer,
                },
            );
            self.push(
                inside.rect,
                Primitive::Border {
                    shape: inside,
                    sides: inner,
                },
            );
            sides = std::array::from_fn(|i| if doubled(i) { room(i) } else { sides[i] });
        }
        if sides.iter().any(|side| side.visible()) {
            self.push(shape.rect, Primitive::Border { shape, sides });
        }
    }

    fn background(
        &mut self,
        inside: PropertyRefs,
        texts: &dyn Fn() -> Vec<&'tree Fragment>,
        shape: impl Fn(&Self, BoxArea) -> RoundedRect,
    ) {
        let style = &self.fragment.style;
        let color = Some(style.background).filter(|color| color.rgba[3] > 0.0);
        let mut layers = &*style.background_layers;
        let mut refs = self.refs;
        if layers.iter().any(blends) {
            let bounds = shape(self, BoxArea::Border).rect;
            refs = self.properties.add_group(refs, bounds, BlendMode::Normal);
        }
        let bottom = layers.last();
        let color_shape = match bottom {
            Some(layer) if layer.area == style.background_clip => {
                self.layer_place(layer, inside, refs, &shape)
            }
            _ => (refs, shape(self, style.background_clip)),
        };
        if style.background_clip == BoxArea::Text && (color.is_some() || !layers.is_empty()) {
            // The color and the last image are cut out together, or both would
            // show at the soft edges of the glyphs.
            self.in_text(
                color_shape.0,
                color_shape.1.rect,
                texts,
                |painter, group| {
                    if let Some(color) = color {
                        painter.background_color(group, color_shape.1, color);
                    }
                    if let Some(layer) = bottom.filter(|layer| layer.area == BoxArea::Text) {
                        painter.background_layer(layer, inside, group, &shape);
                    }
                },
            );
            if bottom.is_some_and(|layer| layer.area == BoxArea::Text) {
                layers = &layers[..layers.len() - 1];
            }
        } else if let Some(color) = color {
            self.background_color(color_shape.0, color_shape.1, color);
        }
        for layer in layers.iter().rev() {
            if layer.area == BoxArea::Text {
                let (mut around, place) = self.layer_place(layer, inside, refs, &shape);
                let rect = place.rect;
                if blends(layer) {
                    around = self.properties.add_group(around, rect, layer.layer.blend);
                }
                self.in_text(around, rect, texts, |painter, group| {
                    painter.background_layer(layer, inside, group, &shape);
                });
            } else {
                let mut refs = refs;
                if blends(layer) {
                    let rect = shape(self, layer.area).rect;
                    refs = self.properties.add_group(refs, rect, layer.layer.blend);
                }
                self.background_layer(layer, inside, refs, &shape);
            }
        }
    }

    fn background_color(&mut self, refs: PropertyRefs, shape: RoundedRect, color: PaintColor) {
        self.push_with(refs, shape.rect, Primitive::RoundedRect { shape, color });
    }

    /// Where a layer draws, and the properties it draws with. One that scrolls
    /// with what is in the box fills all of that.
    fn layer_place(
        &self,
        layer: &BackgroundLayer,
        inside: PropertyRefs,
        refs: PropertyRefs,
        shape: impl Fn(&Self, BoxArea) -> RoundedRect,
    ) -> (PropertyRefs, RoundedRect) {
        if layer.layer.attachment != Attachment::Local || self.fragment.scroll.is_none() {
            return (refs, shape(self, layer.area));
        }
        let mut all = RoundedRect::new(self.scrolled_area(), Default::default());
        if layer.area == BoxArea::Content {
            all = all.inset(self.fragment.padding);
        }
        let effect = refs.effect;
        (PropertyRefs { effect, ..inside }, all)
    }

    /// The padding box with all that can be scrolled to.
    fn scrolled_area(&self) -> Rect {
        self.fragment
            .scroll
            .as_deref()
            .map_or(self.fragment.border_box, |frame| frame.content)
    }

    fn background_layer(
        &mut self,
        layer: &BackgroundLayer,
        inside: PropertyRefs,
        refs: PropertyRefs,
        shape: impl Fn(&Self, BoxArea) -> RoundedRect,
    ) {
        let (mut refs, mut shape) = self.layer_place(layer, inside, refs, shape);
        let mut origin = layer.origin;
        if layer.layer.attachment == Attachment::Fixed
            && !self.will_move
            && self.properties.only_scrolls(refs.transform)
        {
            // The image stays in the viewport and shows through the box, which
            // the compositor can scroll.
            refs = self
                .properties
                .add_clip(refs, ClipShape::RoundedRect(shape));
            refs.transform = self.properties.viewport.transform;
            origin = self.properties.screen;
            shape = RoundedRect::new(origin, Default::default());
        }
        self.push_with(
            refs,
            shape.rect,
            Primitive::BackgroundImage {
                shape,
                origin,
                layer: layer.layer.clone(),
            },
        );
    }

    /// Draws something that shows only where the text of the box is.
    fn in_text(
        &mut self,
        refs: PropertyRefs,
        rect: Rect,
        texts: &dyn Fn() -> Vec<&'tree Fragment>,
        draw: impl FnOnce(&mut Self, PropertyRefs),
    ) {
        let group = self.properties.add_group(refs, rect, BlendMode::Normal);
        draw(self, group);
        let mask = self.properties.add_mask(group, rect);
        // Transparent, but in view with the rest, so that the mask is there
        // also where it has no text.
        let shape = RoundedRect::new(rect, Default::default());
        self.push_with(mask, rect, solid(shape, 0.0));
        // How much text there is depends on the view, which has no say in the
        // slots of what the box draws next.
        let next = std::mem::replace(&mut self.slot, self.mask_slot);
        for text in texts() {
            if let FragmentContent::Text(runs) = &text.content {
                self.text(text, runs, mask, Some(BLACK));
            }
        }
        self.mask_slot = std::mem::replace(&mut self.slot, next);
    }

    /// Cuts the group of the element down to its mask.
    /// `holds_layers` tells whether it has boxes in it that are painted on their
    /// own.
    fn mask(&mut self, texts: impl Fn() -> Vec<&'tree Fragment>, holds_layers: impl Fn() -> bool) {
        let Some(layers) = &self.fragment.style.mask else {
            return;
        };
        let place = |painter: &Self, layer: &MaskLayer| match layer.area {
            Some(area) => painter.area(area),
            // As in Chromium, what is in the element and flows out of it only
            // counts beside boxes that are painted on their own.
            None if holds_layers() => {
                let square = RoundedRect::new(painter.decoration.rect, Default::default());
                square.inset([-UNCLIPPED; 4])
            }
            None => RoundedRect::new(painter.own_ink(), Default::default()),
        };
        let mask = self.properties.add_mask(self.refs, self.decoration.rect);
        for layer in layers {
            let mut shape = place(self, layer);
            let refs = match layer.compose {
                MaskCompose::Over => mask,
                MaskCompose::Plus => {
                    (self.properties).add_group(mask, shape.rect, BlendMode::PlusLighter)
                }
                MaskCompose::In | MaskCompose::Out => {
                    let mut refs = mask;
                    if layer.bounded {
                        // The clip has the round corners.
                        let clip = ClipShape::RoundedRect(shape);
                        refs = self.properties.add_clip(refs, clip);
                        shape = RoundedRect::new(shape.rect, Default::default());
                    }
                    let compose = Compose::Layer(layer.compose);
                    let refs = self.properties.add_layer(refs, shape.rect, compose);
                    // It also changes what is below where its image has nothing.
                    self.push_with(refs, shape.rect, solid(shape, 0.0));
                    refs
                }
                MaskCompose::Cut | MaskCompose::Xor => {
                    let compose = Compose::Layer(layer.compose);
                    self.properties.add_layer(mask, shape.rect, compose)
                }
            };
            let draw = |painter: &mut Self, refs| match &layer.image {
                None => painter.push_with(refs, shape.rect, solid(shape, 1.0)),
                Some(image) => painter.push_with(
                    refs,
                    shape.rect,
                    Primitive::BackgroundImage {
                        shape,
                        origin: image.origin,
                        layer: image.layer.clone(),
                    },
                ),
            };
            if layer.area == Some(BoxArea::Text) {
                self.in_text(refs, shape.rect, &texts, draw);
            } else {
                draw(self, refs);
            }
        }
    }

    /// The border box with the shadows and the outline around it.
    fn own_ink(&self) -> Rect {
        let style = &self.fragment.style;
        let own = self.decoration;
        let light = |ring| if ring { RING_LIGHT } else { 0.0 };
        let reach = |o: Outline| o.side.width + o.offset + light(o.ring);
        let outline = style.outline.map_or(0.0, reach);
        let outer = style.shadows.iter().filter(|shadow| !shadow.inset);
        outer.fold(own.inset([-outline.max(0.0); 4]).rect, |ink, shadow| {
            union(ink, shadow_bounds(own, shadow))
        })
    }

    fn content(&mut self, resource_updates: ResourceSeq) {
        let fragment = self.fragment;
        match &fragment.content {
            FragmentContent::None
            | FragmentContent::Late
            | FragmentContent::Cells(_)
            | FragmentContent::Collapsed(_)
            | FragmentContent::Legend(_) => {}
            FragmentContent::EditingRect(color) => {
                let rect = fragment.border_box;
                self.push(
                    rect,
                    Primitive::RoundedRect {
                        shape: RoundedRect::new(rect, [Size::default(); 4]),
                        color: *color,
                    },
                );
            }
            FragmentContent::Marker(marker) => {
                if let Some((shape, rect)) = marker.bullet {
                    let color = fragment.style.text_color;
                    self.push(
                        fragment.border_box,
                        crate::bullet::primitive(shape, rect, color),
                    );
                }
            }
            FragmentContent::Text(runs) => {
                for &shadow in fragment.style.text_shadows.iter().rev() {
                    let refs =
                        self.properties
                            .add_text_shadow(self.refs, fragment.border_box, shadow);
                    self.text(fragment, runs, refs, Some(BLACK));
                }
                self.text(fragment, runs, self.refs, None);
            }
            FragmentContent::Image {
                key,
                intrinsic_size,
            } => {
                self.replaced(ImageSource::Decoded(*key), *intrinsic_size);
            }
            FragmentContent::Canvas { id, bitmap_size } => {
                self.replaced(
                    ImageSource::Canvas {
                        id: *id,
                        version: resource_updates,
                    },
                    Size {
                        width: bitmap_size[0] as f32,
                        height: bitmap_size[1] as f32,
                    },
                );
            }
            FragmentContent::Svg(paths) => {
                for item in paths.as_ref() {
                    let path = match item {
                        SvgItem::Path(path) => path,
                        SvgItem::Picture(picture) => {
                            self.picture(picture);
                            continue;
                        }
                    };
                    let mut refs = self.refs;
                    if let Some(local) = path.transform {
                        refs = self.properties.add_transform(refs, fragment.owner, local);
                    }
                    for shape in &path.clips {
                        refs = self.properties.add_clip(refs, shape.clone());
                    }
                    self.push_with(
                        refs,
                        fragment.border_box,
                        Primitive::Path(path.paint.clone()),
                    );
                }
            }
        }
    }

    fn picture(&mut self, picture: &SvgPicture) {
        let mut refs = self.refs;
        if let Some(local) = picture.transform {
            refs = (self.properties).add_transform(refs, self.fragment.owner, local);
        }
        for shape in &picture.clips {
            refs = self.properties.add_clip(refs, shape.clone());
        }
        if picture.blend != BlendMode::Normal {
            refs = self.properties.add_group(refs, picture.rect, picture.blend);
        }
        self.push_with(
            refs,
            picture.rect,
            Primitive::Image(ImageQuad {
                source: ImageSource::Decoded(picture.key),
                src: Rect {
                    origin: Point::default(),
                    size: picture.rect.size,
                },
                dst: picture.rect,
                sampling: self.fragment.style.image_sampling,
            }),
        );
    }

    /// Draws text, all in the color of `mask` if there is one.
    fn text(
        &mut self,
        fragment: &Fragment,
        runs: &[PositionedRun],
        refs: PropertyRefs,
        mask: Option<PaintColor>,
    ) {
        let style = &fragment.style;
        for run in runs {
            self.text_lines(&run.under_and_overlines, refs, mask);
            let stroke = style.text_stroke.zip(run.outline.as_ref());
            let stroke = stroke.map(|(stroke, outline)| {
                let color = mask.unwrap_or(stroke.color);
                // Skia's own miter limit.
                let line = kurbo::Stroke::new(f64::from(stroke.width))
                    .with_caps(kurbo::Cap::Butt)
                    .with_join(kurbo::Join::Miter)
                    .with_miter_limit(4.0);
                let path = Primitive::Path(PathPaint {
                    path: outline.clone(),
                    fill: None,
                    stroke: Some((PathBrush::Color(color), line)),
                });
                (stroke.under_fill, color, path)
            });
            let stroke = stroke.filter(|(_, color, _)| color.rgba[3] > 0.0);
            let (under, over) = match stroke {
                Some((true, _, path)) => (Some(path), None),
                Some((false, _, path)) => (None, Some(path)),
                None => (None, None),
            };
            if let Some(path) = under {
                self.push_with(refs, fragment.border_box, path);
            }
            let color = mask.unwrap_or(style.text_color);
            let fill = match run.outline.as_ref().filter(|_| run.filled) {
                Some(outline) => Primitive::Path(PathPaint {
                    path: outline.clone(),
                    fill: Some((PathBrush::Color(color), FillRule::NonZero)),
                    stroke: None,
                }),
                None => Primitive::GlyphRun(GlyphRun {
                    color,
                    glyphs: run.glyphs.clone(),
                    ink: run.ink,
                }),
            };
            self.push_with(refs, fragment.border_box, fill);
            if let Some(path) = over {
                self.push_with(refs, fragment.border_box, path);
            }
            self.text_lines(&run.line_through, refs, mask);
        }
    }

    fn text_lines(&mut self, lines: &[TextLine], refs: PropertyRefs, mask: Option<PaintColor>) {
        for line in lines {
            let color = mask.unwrap_or(line.color);
            for part in text_line::parts(&line.span) {
                let primitive = match part.path {
                    None => Primitive::RoundedRect {
                        shape: RoundedRect::new(part.bounds, [Size::default(); 4]),
                        color,
                    },
                    Some(path) => Primitive::Path(PathPaint {
                        path: Arc::new(path),
                        fill: Some((PathBrush::Color(color), FillRule::NonZero)),
                        stroke: None,
                    }),
                };
                self.push_with(refs, part.bounds, primitive);
            }
        }
    }

    fn replaced(&mut self, source: ImageSource, intrinsic: Size) {
        let content = self.area(BoxArea::Content);
        let bounds = content.rect.size;
        if intrinsic.width <= 0.0
            || intrinsic.height <= 0.0
            || bounds.width <= 0.0
            || bounds.height <= 0.0
        {
            return;
        }
        let sx = bounds.width / intrinsic.width;
        let sy = bounds.height / intrinsic.height;
        let scale = match self.fragment.style.object_fit {
            ObjectFit::Fill => None,
            ObjectFit::Contain => Some(sx.min(sy)),
            ObjectFit::Cover => Some(sx.max(sy)),
            ObjectFit::None => Some(1.0),
            ObjectFit::ScaleDown => Some(1.0_f32.min(sx).min(sy)),
        };
        let size = scale.map_or(bounds, |scale| Size {
            width: intrinsic.width * scale,
            height: intrinsic.height * scale,
        });
        let offset = self.fragment.style.object_position;
        let dst = Rect::new(
            content.rect.origin.x
                + (bounds.width - size.width) * offset.x
                + self.fragment.style.object_position_offset.x,
            content.rect.origin.y
                + (bounds.height - size.height) * offset.y
                + self.fragment.style.object_position_offset.y,
            size.width,
            size.height,
        );
        if let Some(bounds) = dst.intersection(&content.rect) {
            let refs = self
                .properties
                .add_clip(self.refs, ClipShape::RoundedRect(content));
            self.push_with(
                refs,
                bounds,
                Primitive::Image(ImageQuad {
                    source,
                    src: Rect::new(0.0, 0.0, intrinsic.width, intrinsic.height),
                    dst,
                    sampling: self.fragment.style.image_sampling,
                }),
            );
        }
    }

    fn outline(&mut self) {
        if !matches!(self.fragment.kind, FragmentKind::Line | FragmentKind::Text)
            && let Some(outline) = self.fragment.style.outline
            && outline.side.visible()
        {
            let extent = outline.side.width + outline.offset;
            let mut shape = self.decoration.inset([-extent; 4]);
            // A square corner has a square outline, but a ring is always round.
            let least = if outline.ring { RING_RADIUS } else { 0.0 };
            let least = Size {
                width: least,
                height: least,
            };
            for (radius, own) in shape.radii.iter_mut().zip(self.decoration.radii) {
                if own == Size::default() {
                    *radius = least;
                }
            }
            if outline.ring {
                // A light line around it shows it on a dark page, and a dark one
                // around the light ring of a dark color scheme on a light page.
                let gray = |value: u8| {
                    let value = f32::from(value) / 255.0;
                    crate::PaintColor::srgb([value, value, value, 1.0])
                };
                let is_dark = outline.side.color == gray(0xee);
                let light = BorderSide {
                    width: RING_LIGHT + 1.0,
                    color: gray(if is_dark { 0x10 } else { 0xff }),
                    ..outline.side
                };
                self.border(shape.inset([-RING_LIGHT; 4]), [light; 4]);
            }
            self.border(shape, [outline.side; 4]);
        }
    }

    fn collapsed(&mut self) {
        let fragment = self.fragment;
        if let FragmentContent::Collapsed(borders) = &fragment.content {
            for &(rect, sides) in borders {
                let shape = RoundedRect::new(rect, [Size::default(); 4]);
                self.border(shape, sides);
            }
        }
    }

    fn scrollbars(&mut self) {
        for (bounds, bar) in scrollbar_items(self.fragment) {
            let scroll = self.scroll;
            self.push(bounds, Primitive::Scrollbar { scroll, bar });
        }
    }

    /// Two diagonals of whole pixels, each with a light copy one pixel below
    /// that keeps them visible on a dark background, as Chromium draws them.
    /// A small box cuts them off.
    fn resize_grip(&mut self) {
        let Some(corner) = self.fragment.style.resize_grip else {
            return;
        };
        let area = self.area(BoxArea::Padding).rect;
        for (shade, below) in [(0.0, 0.0), (1.0, 1.0)] {
            let mut path = kurbo::BezPath::new();
            for steps in [7, 3] {
                for step in 0..steps {
                    let x = match corner {
                        ResizeGrip::Right => area.max_x() - 3.0 - step as f32,
                        ResizeGrip::Left => area.origin.x + 2.0 + step as f32,
                    };
                    let y = area.max_y() - 2.0 - (steps - step) as f32 + below;
                    if x < area.origin.x || x + 1.0 > area.max_x() || y < area.origin.y {
                        continue;
                    }
                    let origin = (f64::from(x), f64::from(y));
                    let pixel = kurbo::Rect::from_origin_size(origin, (1.0, 1.0));
                    path.extend(kurbo::Shape::path_elements(&pixel, 0.1));
                }
            }
            if path.is_empty() {
                continue;
            }
            self.push(
                area,
                Primitive::Path(PathPaint {
                    path: Arc::new(path),
                    fill: Some((
                        PathBrush::Color(PaintColor::srgb([shade, shade, shade, 0.6])),
                        FillRule::NonZero,
                    )),
                    stroke: None,
                }),
            );
        }
    }
}

/// Where the shadow outside of a box shows.
fn shadow_bounds(shape: RoundedRect, shadow: &Shadow) -> Rect {
    let extent = shadow.spread + shadow.blur * 2.0;
    let mut bounds = shape.inset([-extent; 4]).rect;
    bounds.origin.x += shadow.offset.x;
    bounds.origin.y += shadow.offset.y;
    bounds
}

/// How far a layer of a mask goes that nothing clips.
const UNCLIPPED: f32 = 16384.0;

fn solid(shape: RoundedRect, alpha: f32) -> Primitive {
    let color = PaintColor::srgb([0.0, 0.0, 0.0, alpha]);
    Primitive::RoundedRect { shape, color }
}

const BLACK: PaintColor = PaintColor::srgb([0.0, 0.0, 0.0, 1.0]);

fn blends(layer: &BackgroundLayer) -> bool {
    layer.layer.blend != BlendMode::Normal
}

fn add_edges(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|i| a[i] + b[i])
}
