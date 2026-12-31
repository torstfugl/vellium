// SPDX-License-Identifier: MIT
//! Geometry and paint values resolved for the stacking and display-list walks.

use std::sync::Arc;

use rustc_hash::FxHashMap;
use vellium_types::{
    NodeId, Point, Rect, Size,
    host::ListenerFlags,
    render::{GlyphKey, ImageKey},
};

use crate::{BorderSide, ClipShape, Filter, Matrix, PaintColor, PathPaint, SamplingMode, Shadow};

pub use vellium_types::fragment::{
    BlendMode, Cursor, FragmentId, FragmentKind, MaskCompose, ObjectFit, OverscrollBehavior,
    PositionKind as Position, ResizeGrip,
};

#[derive(Debug)]
pub struct FragmentTree {
    pub document: vellium_types::DocumentId,
    pub root: FragmentId,
    pub nodes: Arc<FxHashMap<FragmentId, Arc<Fragment>>>,
}

#[derive(Debug)]
pub struct Fragment {
    pub id: FragmentId,
    pub owner: NodeId,
    pub kind: FragmentKind,
    pub parent: Option<FragmentId>,
    pub containing_block: Option<FragmentId>,
    pub children: Box<[FragmentId]>,
    pub border_box: Rect,
    /// A group's ink overflow in the document's space, if it has bounds.
    pub ink_overflow: Option<Rect>,
    pub padding: [f32; 4],
    pub border: [f32; 4],
    pub margin: [f32; 4],
    pub scroll: Option<Box<ScrollFrame>>,
    pub sticky: Option<StickyConstraints>,
    pub content: FragmentContent,
    pub style: Arc<PaintValues>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollFrame {
    pub owner: NodeId,
    pub scrollport: Rect,
    pub content: Rect,
    pub offset: Point,
    pub generation: u64,
    pub moved: Point,
    pub scroll_x: bool,
    pub scroll_y: bool,
    pub clip_x: bool,
    pub clip_y: bool,
    pub wheel_axes: [bool; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StickyConstraints {
    pub scroll_owner: NodeId,
    pub containing_rect: Rect,
    pub insets: [Option<f32>; 4],
}

#[derive(Debug, Default)]
pub enum FragmentContent {
    #[default]
    None,
    /// See [`vellium_types::fragment::FragmentContent::Late`].
    Late,
    EditingRect(PaintColor),
    Text(Box<[PositionedRun]>),
    Image {
        key: ImageKey,
        intrinsic_size: Size,
    },
    Canvas {
        id: NodeId,
        bitmap_size: [u32; 2],
    },
    Svg(Arc<[SvgItem]>),
    /// The collapsed borders of a table, each as one side of a rectangle.
    Collapsed(Box<[(Rect, [BorderSide; 4])]>),
    /// The marker of a list item, with its rects on the page.
    Marker(vellium_types::fragment::ListMarker),
    /// A fieldset with a legend on its border.
    Legend(vellium_types::fragment::LegendGap),
    /// The cells of a table row or row group.
    Cells(Box<[crate::RoundedRect]>),
}

#[derive(Debug)]
pub enum SvgItem {
    Path(SvgPath),
    Picture(SvgPicture),
}

/// A part of an SVG as an image.
#[derive(Debug)]
pub struct SvgPicture {
    pub key: ImageKey,
    pub rect: Rect,
    pub clips: Box<[ClipShape]>,
    /// From the space of the clips.
    pub transform: Option<Matrix>,
    pub blend: BlendMode,
}

#[derive(Debug)]
pub struct SvgPath {
    pub paint: PathPaint,
    pub clips: Box<[ClipShape]>,
    pub transform: Option<Matrix>,
}

/// A line on text, in the space of the document.
#[derive(Debug)]
pub struct TextLine {
    pub span: vellium_types::fragment::DecorationSpan,
    pub color: PaintColor,
}

#[derive(Debug)]
pub struct PositionedRun {
    pub glyphs: Arc<[(GlyphKey, Point)]>,
    /// A rectangle around all the pixels of the glyphs.
    pub ink: Rect,
    /// The outlines of the glyphs, where text is stroked or large.
    pub outline: Option<Arc<kurbo::BezPath>>,
    /// The outlines are filled instead of drawing the glyphs.
    pub filled: bool,
    pub under_and_overlines: Box<[TextLine]>,
    pub line_through: Box<[TextLine]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Display {
    None,
    #[default]
    Block,
    Inline,
    InlineBlock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxArea {
    Border,
    Padding,
    Content,
    Text,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BackgroundLayer {
    pub area: BoxArea,
    /// Where the image is placed, unless it is fixed to the viewport.
    pub origin: Rect,
    pub layer: vellium_types::fragment::BackgroundLayer,
}

/// See [`vellium_types::fragment::MaskLayer`].
#[derive(Clone, Debug, PartialEq)]
pub struct MaskLayer {
    pub area: Option<BoxArea>,
    pub bounded: bool,
    pub compose: MaskCompose,
    pub image: Option<BackgroundLayer>,
}

/// See [`vellium_types::fragment::TextStroke`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TextStroke {
    pub width: f32,
    pub color: PaintColor,
    pub under_fill: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outline {
    pub side: BorderSide,
    pub offset: f32,
    /// Whether it is round at square corners too.
    pub ring: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PaintValues {
    pub scrollbars: Option<Arc<vellium_types::fragment::ScrollbarAppearance>>,
    pub resize_grip: Option<ResizeGrip>,
    pub display: Display,
    pub position: Position,
    pub z_index: Option<i32>,
    /// The stacking contexts around it that have no fragment there, outer
    /// ones first.
    pub inside: Box<[(NodeId, i32)]>,
    pub floating: bool,
    pub flex_or_grid_item: bool,
    pub atomic: bool,
    pub top_layer: Option<u32>,
    pub isolation: bool,
    pub stacking_containment: bool,
    /// `will-change: transform`, which fixes backgrounds to the box.
    pub will_move: bool,
    pub visible: bool,
    pub background: PaintColor,
    pub background_propagated: bool,
    pub background_clip: BoxArea,
    pub background_layers: Box<[BackgroundLayer]>,
    /// The border image with the area it goes over and the width of a device
    /// pixel.
    pub border_image: Option<(Arc<vellium_types::fragment::BorderImage>, Rect, f32)>,
    pub radii: [Size; 4],
    pub border: [BorderSide; 4],
    pub outline: Option<Outline>,
    pub shadows: Box<[Shadow]>,
    pub text_color: PaintColor,
    pub text_stroke: Option<TextStroke>,
    pub text_shadows: Box<[Shadow]>,
    pub image_sampling: SamplingMode,
    pub object_fit: ObjectFit,
    /// Fraction of remaining width and height on each axis.
    pub object_position: Point,
    pub object_position_offset: Point,
    pub transform: Option<Matrix>,
    /// An offset from the untransformed border box's origin. This and the
    /// reference are zero without a transform or an animation to use them.
    pub transform_origin: [f32; 3],
    pub transform_reference: Size,
    pub animations: Arc<[vellium_types::fragment::CompositorAnimation]>,
    pub perspective: Option<Matrix>,
    /// The used `transform-style`, which a grouping property makes flat.
    pub preserve_3d: bool,
    /// Nothing shows from behind.
    pub backface_hidden: bool,
    /// The box is right in an inline one, which is always flat.
    pub in_inline: bool,
    pub clip: Option<ClipShape>,
    /// What the `clip` property leaves of the box.
    pub clip_rect: Option<Rect>,
    /// The layers of the mask, the lowest one first.
    pub mask: Option<Box<[MaskLayer]>>,
    pub opacity: f32,
    pub filters: Box<[Filter]>,
    pub backdrop: Box<[Filter]>,
    pub blend: BlendMode,
    pub overscroll: [OverscrollBehavior; 2],
    pub pointer_events: bool,
    pub cursor: Cursor,
}

impl Default for PaintValues {
    fn default() -> Self {
        Self {
            scrollbars: None,
            resize_grip: None,
            display: Display::Block,
            position: Position::Static,
            z_index: None,
            inside: Box::new([]),
            floating: false,
            flex_or_grid_item: false,
            atomic: false,
            top_layer: None,
            isolation: false,
            stacking_containment: false,
            will_move: false,
            visible: true,
            background: PaintColor::srgb([0.0; 4]),
            background_propagated: false,
            background_clip: BoxArea::Border,
            background_layers: Box::new([]),
            border_image: None,
            radii: [Size::default(); 4],
            border: [BorderSide::default(); 4],
            outline: None,
            shadows: Box::new([]),
            text_color: PaintColor::srgb([0.0, 0.0, 0.0, 1.0]),
            text_stroke: None,
            text_shadows: Box::new([]),
            image_sampling: SamplingMode::Linear,
            object_fit: ObjectFit::Fill,
            object_position: Point { x: 0.5, y: 0.5 },
            object_position_offset: Point::default(),
            transform: None,
            transform_origin: [0.0; 3],
            transform_reference: Size::default(),
            animations: Arc::from([]),
            perspective: None,
            preserve_3d: false,
            backface_hidden: false,
            in_inline: false,
            clip: None,
            clip_rect: None,
            mask: None,
            opacity: 1.0,
            filters: Box::new([]),
            backdrop: Box::new([]),
            blend: BlendMode::Normal,
            overscroll: [OverscrollBehavior::Auto; 2],
            pointer_events: true,
            cursor: Cursor::Auto,
        }
    }
}

impl PaintValues {
    pub(crate) fn has_effect(&self) -> bool {
        self.opacity != 1.0
            || !self.filters.is_empty()
            || !self.backdrop.is_empty()
            || self.blend != BlendMode::Normal
            || self.isolation
            || self.mask.is_some()
            || self.animations.iter().any(crate::animation::affects_effect)
    }

    pub(crate) fn creates_context(&self) -> bool {
        self.has_effect()
            || self.stacking_containment
            || matches!(self.position, Position::Sticky | Position::Fixed)
            || self.transform.is_some()
            || self
                .animations
                .iter()
                .any(crate::animation::affects_transform)
            || self.perspective.is_some()
            || self.clip.is_some()
            || self.preserve_3d
            || self.top_layer.is_some()
    }
}

/// Bits on this node only. Use NodeId::NONE to read the window's flags.
pub trait MirrorRead {
    fn document_element(&self) -> Option<NodeId> {
        None
    }
    fn parent(&self, id: NodeId) -> Option<NodeId>;
    fn is_element(&self, id: NodeId) -> bool;
    fn listeners(&self, id: NodeId) -> ListenerFlags;
    /// The flags of the window, the node and everything above it.
    fn path_listeners(&self, mut id: NodeId) -> ListenerFlags {
        let mut flags = self.listeners(NodeId::NONE);
        while !id.is_none() {
            flags = crate::hit::union(flags, self.listeners(id));
            id = self.parent(id).unwrap_or(NodeId::NONE);
        }
        flags
    }
    /// Whether the element has the `:hover` state, for the layout overlay.
    /// The engine sets it on the element under the pointer and on each
    /// ancestor in its event path.
    fn is_hovered(&self, _id: NodeId) -> bool {
        false
    }
}
