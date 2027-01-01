// SPDX-License-Identifier: MIT
//! Calls from the document-thread driver into the engine.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustc_hash::FxHashSet;

use crate::fragment::{Cursor, FragmentId, FragmentTree, MirrorRead};
use crate::journal::{AtomKind, Record};
use crate::render::{FrameTick, Viewport};
use crate::{DocumentNode, NodeId, Point, Rect};

/// The decoder owns the journal transaction. This borrowed view lets the
/// engine consume a validated batch before the caller acknowledges it.
#[derive(Clone, Copy, Debug)]
pub struct DecodedBatch<'a> {
    pub records: &'a [Record],
    pub strings: &'a [&'a [u16]],
    pub staged_bytes: &'a [(u32, &'a [u8])],
}

/// Child CSS pixels map to the parent viewport through the iframe's content plane.
#[derive(Clone, Debug)]
pub struct IntersectionEmbedding {
    pub to_parent: [[f32; 4]; 4],
    pub viewport: Option<Rect>,
    pub overflow: Vec<IntersectionClip>,
    pub parent_viewport: Rect,
}

/// An ancestor's scrollport before transforms, and its plane in the parent viewport.
#[derive(Clone, Debug)]
pub struct IntersectionClip {
    pub rect: Rect,
    pub axes: [bool; 2],
    pub to_parent: [[f32; 4]; 4],
}

/// Where a box that scrolls is scrolled to, and the generation of that offset.
/// A box that stopped scrolling, as when its overflow became `clip`, reports a
/// zero offset and a newer generation, and the remembered offset returns with
/// a newer one when it scrolls again.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollerOffset {
    pub owner: NodeId,
    pub offset: Point,
    pub generation: u64,
}

pub trait DocumentEngine {
    fn flush(&mut self, batch: DecodedBatch<'_>) -> Result<FlushReport, EngineError>;
    fn update_layout(&mut self, input: &FrameInput<'_>) -> Result<(), EngineError>;
    fn resize_entries(&mut self, deeper_than: u32) -> ResizeDelivery;
    fn intersection_entries(&mut self, now: Instant) -> Vec<IntersectionEntry>;
    /// Geometry for implicit-root intersection observations in an embedded document.
    fn intersection_embedding(&self, _owner: NodeId) -> Option<IntersectionEmbedding> {
        None
    }
    fn observes_outer_viewport(&self) -> bool {
        false
    }
    /// Sample this frame on the JS performance clock shared by its related documents.
    fn embedded_intersections(
        &mut self,
        _time_origin: Instant,
        now: Instant,
        _ancestors: &[IntersectionEmbedding],
    ) -> Vec<IntersectionEntry> {
        self.intersection_entries(now)
    }
    /// The last layout. With [`Self::has_late_fragments`] a part of the fragments
    /// is still missing.
    fn snapshot(&self) -> (&FragmentTree, &dyn MirrorRead);
    /// Whether the last layout left groups of fragments for later. All that the
    /// engine answers itself is as if it had not.
    fn has_late_fragments(&self) -> bool {
        false
    }
    /// Makes the fragments right in these groups, or everywhere. A group can hold
    /// others that are left for later in turn.
    fn make_late_fragments(&mut self, _groups: Option<&[FragmentId]>) -> Result<(), EngineError> {
        Ok(())
    }
    /// Whether the last layout left something for when there is nothing else to do.
    fn has_idle_work(&self) -> bool {
        self.has_late_fragments()
    }
    /// Does a part of that: makes more of the late fragments, unless the document
    /// changed since its last layout, and frees what is no longer needed. Returns
    /// whether to go on.
    fn do_idle_work(&mut self) -> Result<bool, EngineError> {
        Ok(false)
    }
    /// The offsets of the boxes that scroll in the last layout, and of those
    /// that scrolled before and no longer do.
    fn scroll_offsets(&self) -> Vec<ScrollerOffset> {
        self.snapshot()
            .0
            .nodes
            .values()
            .filter_map(|fragment| fragment.scroll.as_deref())
            .filter(|frame| frame.scroll_x || frame.scroll_y)
            .map(|frame| ScrollerOffset {
                owner: frame.owner,
                offset: frame.offset,
                generation: frame.generation,
            })
            .collect()
    }
    /// Tells whether a box started or stopped scrolling since the last call,
    /// which changes its offset without a scroll request.
    fn take_scroll_changes(&mut self) -> bool {
        false
    }
    /// HTML fallback base for this realm, including inherited frame bases and History.
    /// Return whether an active accessibility projection needs a frame.
    fn set_document_fallback_base(&mut self, _url: &str) -> bool {
        false
    }
    /// Project the latest completed layout for an active accessibility client.
    fn accessibility_document(
        &mut self,
        _id: crate::DocumentId,
        _ids: &mut crate::a11y::A11yNodeIds,
    ) -> Result<crate::a11y::AccessibleDocument, EngineError> {
        Err(EngineError::Unsupported("accessibility tree"))
    }

    /// Drop all per-activation projection state on epoch change or teardown.
    fn clear_accessibility_cache(&mut self) {}
    fn accessibility_dirty(&self) -> bool {
        true
    }
    /// [`Self::accessibility_document`] for the active client, which sees the
    /// document through `plane`.
    fn project_accessibility(
        &mut self,
        id: crate::DocumentId,
        ids: &mut crate::a11y::A11yNodeIds,
        _plane: crate::a11y::accesskit::Affine,
    ) -> Result<crate::a11y::AccessibleDocument, EngineError> {
        self.accessibility_document(id, ids)
    }

    /// Consume changes that only reach nodes of the last projection by their
    /// text, value, place or scroll offset. None requests a new projection and
    /// leaves pending changes intact.
    fn accessibility_patch(
        &mut self,
        _ids: &mut crate::a11y::A11yNodeIds,
    ) -> Result<Option<crate::a11y::A11yPatch>, EngineError> {
        Ok(None)
    }

    /// Content rectangle of an iframe in the last layout, before transforms.
    fn embedded_viewport(&self, owner: NodeId) -> Option<Rect> {
        self.snapshot()
            .0
            .nodes
            .values()
            .filter(|f| f.owner == owner)
            .find_map(|f| f.embedded_viewport())
    }

    /// What `cursor: auto` is at a client point of the last layout that hit an
    /// element. This lays nothing out.
    fn auto_cursor(&mut self, _hit: NodeId, _point: Point) -> Cursor {
        Cursor::Default
    }

    fn query(
        &mut self,
        input: &FrameInput<'_>,
        query: Query<'_>,
    ) -> Result<QueryValue, EngineError>;
    fn parse_fragment(
        &self,
        context: FragmentContext<'_>,
        html: &[u16],
    ) -> Result<Vec<ParsedNode>, EngineError>;

    /// Parse a fragment, and keep the trees of plain nodes in it for
    /// `create_kept`. The others come with a [`ParsedNode::Kept`] for each of
    /// those trees. An engine that can't, or finds too few of them, keeps none.
    fn parse_and_keep(
        &mut self,
        context: FragmentContext<'_>,
        html: &[u16],
        _plain: &PlainNames,
    ) -> Result<KeptFragment, EngineError> {
        Ok(KeptFragment {
            nodes: self.parse_fragment(context, html)?,
            kept: 0,
            atoms: Vec::new(),
            given: Vec::new(),
        })
    }

    /// Make the nodes that `parse_and_keep` kept last, in no document yet, as
    /// a batch with a record for each step would. `ids` are for all of them in
    /// document order, and `atoms` for the names that it gave.
    fn create_kept(&mut self, _ids: &[NodeId], _atoms: &[u32]) -> Result<(), EngineError> {
        Err(EngineError::Unsupported("nodes without records"))
    }

    /// Parse a whole HTML document with scripting disabled, for `DOMParser`.
    fn parse_html_document(&self, _html: &[u16]) -> Result<ParsedDocument, EngineError> {
        Err(EngineError::Unsupported("HTML document parsing"))
    }

    /// Build an inert document from a recorded tree that has no journal, for
    /// selector queries on detached trees and `DOMParser` results. It stays
    /// until `drop_detached`, so one build serves many queries.
    fn build_detached(
        &mut self,
        _root: NodeId,
        _quirks: crate::pack::QuirksMode,
        _is_html: bool,
        _batches: &[DecodedBatch<'_>],
    ) -> Result<u32, EngineError> {
        Err(EngineError::Unsupported("detached selector query"))
    }

    /// Run a CSS selector query against a document from `build_detached`
    /// without touching the live document mirror.
    fn select_detached(
        &self,
        _handle: u32,
        _scope: NodeId,
        _selector: &str,
        _mode: SelectMode,
    ) -> Result<QueryValue, EngineError> {
        Err(EngineError::Unsupported("detached selector query"))
    }

    /// Free a document from `build_detached`. An unknown handle is ignored.
    fn drop_detached(&mut self, _handle: u32) {}

    fn measure_text(&mut self, request: MeasureText<'_>) -> Result<TextMetrics, EngineError>;

    /// Parse a CSS color against the canvas's current style without flushing.
    /// Canvas `fillStyle` and `strokeStyle` use it to validate colours.
    fn parse_color(&self, _canvas: NodeId, _text: &[u16]) -> Option<[u8; 4]> {
        None
    }

    /// Parses and serializes the Canvas 2D font shorthand in the canvas's environment.
    fn parse_canvas_font(&self, _canvas: NodeId, _css: &[u16]) -> Option<Vec<u16>> {
        None
    }

    /// Parses and serializes the CSS length of a Canvas 2D `letterSpacing`.
    fn parse_letter_spacing(&self, _css: &[u16]) -> Option<Vec<u16>> {
        None
    }

    /// Validate the CSS text before vellium-dom records a canvas filter.
    fn validate_filter(&self, _text: &[u16]) -> bool {
        false
    }

    fn font_load(&mut self, face: FaceId) -> Result<(), EngineError>;

    /// Drain layout-initiated starts before delivering the matching resource results.
    fn take_font_load_starts(&mut self) -> Vec<FaceId> {
        Vec::new()
    }

    /// Drain the font resource tasks that settle font loads.
    fn take_font_completions(&mut self) -> Vec<FontCompletion> {
        Vec::new()
    }

    /// Parse the CSS font shorthand and find the faces covering the text,
    /// for `FontFaceSet.load` and `check`.
    fn match_font_faces(&self, _font: &[u16], _text: &[u16]) -> Result<Vec<FaceId>, EngineError> {
        Err(EngineError::Unsupported("font face matching"))
    }

    // Observer registrations default to no-ops, for engines without observers.
    fn observe_resize(&mut self, _observer: u32, _target: NodeId, _box_kind: ResizeBox) {}
    fn unobserve_resize(&mut self, _observer: u32, _target: NodeId) {}
    fn disconnect_resize(&mut self, _observer: u32) {}
    fn observe_intersection(
        &mut self,
        _observer: u32,
        _target: NodeId,
        _options: IntersectionOptions,
    ) {
    }
    fn unobserve_intersection(&mut self, _observer: u32, _target: NodeId) {}
    fn disconnect_intersection(&mut self, _observer: u32) {}

    /// Counts animation time from `origin`, the document's own time origin, so
    /// that script and the engine share a timeline.
    fn set_time_origin(&mut self, _origin: Instant) {}

    fn has_running_animations(&self) -> bool {
        false
    }

    /// Whether script has to look at the timelines of animations again, which
    /// the styles or the layout changed.
    fn take_timeline_changes(&mut self) -> bool {
        false
    }

    fn take_animation_events(&mut self) -> Vec<AnimationEvent> {
        Vec::new()
    }

    /// Evaluate a CSS supports condition with Stylo, for `CSS.supports`.
    fn css_supports(&self, _condition: &[u16]) -> bool {
        false
    }

    /// Gives a custom property a type, for `CSS.registerProperty`.
    fn register_property(
        &mut self,
        _name: &str,
        _syntax: &str,
        _inherits: bool,
        _initial: Option<&str>,
    ) -> Result<(), RegistrationError> {
        Ok(())
    }

    /// Drain image resource completions keyed by the committed src generation.
    fn take_image_events(&mut self) -> Vec<ImageEvent> {
        Vec::new()
    }

    /// Parse one inline declaration and serialize its specified value for CSSOM.
    fn specified_value(&self, _name: &str, _value: &str) -> Option<String> {
        None
    }

    fn parse_rule(&self, _text: &[u16]) -> Option<Vec<u16>> {
        None
    }

    /// The rules of a sheet that others import, if it could be loaded.
    fn imported_rules(&self, _url: &str) -> Option<Vec<String>> {
        None
    }

    /// The addresses that the sheet of an element imports and that could not
    /// be read, with or without what its imports import.
    fn missing_imports(&self, _owner: NodeId, _nested: bool) -> Vec<String> {
        Vec::new()
    }

    /// Takes the text of an imported sheet that the page fetched.
    fn add_import(&mut self, _url: &str, _css: String) {}

    fn set_media_state(&mut self, _viewport: &Viewport, _media: &MediaState) {}

    fn evaluate_media(&self, query: &[u16]) -> (Vec<u16>, bool) {
        (query.to_vec(), false)
    }

    /// Sends the resources that the document uses again after the renderer lost
    /// its device, the window's own document before the others. Returns its
    /// canvases, which are blank then.
    fn resend_resources(&mut self) -> Result<Vec<NodeId>, EngineError> {
        Ok(Vec::new())
    }

    /// Resolve a detached `<img>` or `<canvas>` for `DataTransfer.setDragImage`,
    /// uploading its decoded image resource if needed.
    fn drag_image_fallback(
        &mut self,
        _target: DocumentNode,
    ) -> Option<crate::render::DragImageFallback> {
        None
    }
}

/// An image resource task: an image finished loading or failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageEvent {
    pub target: NodeId,
    /// The element's src generation.
    pub id: u32,
    pub natural_size: Option<[u32; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnimationEventType {
    TransitionRun,
    TransitionStart,
    TransitionEnd,
    TransitionCancel,
    AnimationStart,
    AnimationIteration,
    AnimationEnd,
    AnimationCancel,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnimationEvent {
    pub target: NodeId,
    pub pseudo: Option<String>,
    pub kind: AnimationEventType,
    pub name: String,
    pub elapsed_time: f64,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FaceId(pub u32);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontCompletion {
    pub face: FaceId,
    pub result: Result<(), String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EngineError {
    MissingNode(NodeId),
    InvalidSelector,
    InvalidBatch { record: Option<u32>, reason: String },
    Unsupported(&'static str),
    Resource(String),
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingNode(id) => write!(f, "unknown node {}", id.raw()),
            Self::InvalidSelector => f.write_str("invalid selector"),
            Self::InvalidBatch {
                record: Some(index),
                reason,
            } => write!(f, "invalid record {index}: {reason}"),
            Self::InvalidBatch {
                record: None,
                reason,
            } => write!(f, "invalid batch: {reason}"),
            Self::Unsupported(feature) => write!(f, "unsupported engine feature: {feature}"),
            Self::Resource(error) => f.write_str(error),
        }
    }
}

impl std::error::Error for EngineError {}

#[derive(Clone, Debug)]
pub struct FrameInput<'a> {
    pub tick: FrameTick,
    pub media: MediaState,
    pub scroll: ScrollSync<'a>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollSync<'a> {
    pub frame: u64,
    pub tick: u64,
    pub offsets: &'a [crate::ScrollOffset],
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MediaState {
    pub scrollbars: ScrollbarProfile,
    pub color_scheme: ColorScheme,
    pub reduced_motion: bool,
    pub contrast: Contrast,
    pub primary_pointer: PointerMedia,
    pub any_fine_pointer: bool,
    pub any_coarse_pointer: bool,
    pub primary_hover: bool,
    pub any_hover: bool,
}

/// The effective desktop settings for scrollbars in one window.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ScrollbarProfile {
    pub theme: ScrollbarTheme,
    pub jump_on_track_click: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScrollbarTheme {
    #[cfg_attr(not(target_os = "macos"), default)]
    Fluent,
    #[cfg_attr(target_os = "macos", default)]
    MacOverlay,
    MacLegacy,
}

impl ScrollbarTheme {
    /// Space occupied by an unstyled scrollbar, in CSS pixels.
    pub fn gutter(self, thin: bool) -> f32 {
        match (self, thin) {
            (Self::MacOverlay, _) => 0.0,
            (_, false) => 15.0,
            (Self::MacLegacy, true) => 11.0,
            (Self::Fluent, true) => 10.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ColorScheme {
    #[default]
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Contrast {
    #[default]
    NoPreference,
    More,
    Less,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PointerMedia {
    #[default]
    None,
    Coarse,
    Fine,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FlushReport {
    pub applied: u32,
    pub released: Vec<NodeId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResizeBox {
    ContentBox,
    BorderBox,
    DevicePixelContentBox,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CssLength {
    Px(f64),
    Percent(f64),
}

#[derive(Clone, Debug, PartialEq)]
pub struct IntersectionOptions {
    pub root: Option<NodeId>,
    pub root_margin: [CssLength; 4],
    pub thresholds: Vec<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResizeDelivery {
    pub entries: Vec<ResizeEntry>,
    pub next_depth: u32,
    pub skipped: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LogicalSize {
    pub inline_size: f64,
    pub block_size: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResizeEntry {
    pub observer: u32,
    pub target: NodeId,
    pub depth: u32,
    pub content_rect: Rect,
    pub content_box: Vec<LogicalSize>,
    pub border_box: Vec<LogicalSize>,
    pub device_pixel_content_box: Vec<LogicalSize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct IntersectionEntry {
    pub observer: u32,
    pub target: NodeId,
    pub time: Duration,
    pub root_bounds: Option<Rect>,
    pub bounds: Rect,
    pub intersection: Rect,
    pub ratio: f64,
    pub is_intersecting: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Affinity {
    Upstream,
    #[default]
    Downstream,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaretPosition {
    pub node: NodeId,
    pub offset: u32,
    pub affinity: Affinity,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PointerUnit {
    Character,
    Word,
    /// A word with the spaces after it, as a double click takes on Windows.
    WordAndSpaces,
    Paragraph,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HitSelection {
    pub start: CaretPosition,
    pub end: CaretPosition,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaretDirection {
    Forward,
    Backward,
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaretGranularity {
    Character,
    Word,
    Sentence,
    Line,
    Paragraph,
    LineBoundary,
    SentenceBoundary,
    ParagraphBoundary,
    DocumentBoundary,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaretAlter {
    Move,
    Extend,
}

/// Local to the live document engine selected by the calling realm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaretMove {
    pub anchor: CaretPosition,
    pub from: CaretPosition,
    pub scope: Option<NodeId>,
    pub alter: CaretAlter,
    pub direction: CaretDirection,
    pub granularity: CaretGranularity,
    pub x_hint: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MovedCaret {
    /// Equivalent DOM boundary on the selected side of an inline join.
    /// During extension the caller publishes this anchor with the new focus.
    pub canonical_anchor: Option<CaretPosition>,
    pub focus: CaretPosition,
    pub x_hint: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Query<'a> {
    BoundingRect(NodeId),
    ClientRects(NodeId),
    BoxMetrics(NodeId),
    /// The usable scrollport in client coordinates, when the owner can scroll.
    Scrollport(NodeId),
    /// How far the boxes of elements are scrolled, or what is around subjects.
    ScrollProgress {
        document: NodeId,
        asked: &'a [ProgressRequest],
    },
    /// A number that is another one after each layout that put a box elsewhere,
    /// in the upper bits, and where anything is scrolled elsewhere, in the
    /// lower 32. While it stays, so does every `ScrollProgress`.
    LayoutMoment(NodeId),
    /// The animations whose timeline or timing the style changed since the last
    /// time, and those that it took away.
    TimelineAnimations(NodeId),
    /// How much a CSS length with percentages comes to.
    Length {
        document: NodeId,
        css: &'a str,
        whole: f32,
    },
    ComputedStyle {
        node: NodeId,
        pseudo: Option<Pseudo>,
        property: &'a str,
    },
    /// The used `transform` of an element as the matrix in its computed style,
    /// but with all digits of its numbers.
    Transform(NodeId),
    Selector {
        scope: NodeId,
        selector: &'a str,
        mode: SelectMode,
    },
    ElementFromPoint(Point),
    /// Every element under the point, topmost first (`elementsFromPoint`).
    ElementsFromPoint(Point),
    /// The elements of an SVG under a point of the viewport, topmost first.
    SvgHits(NodeId, Point),
    SvgBBox(NodeId),
    /// How long the outline of a shape is.
    SvgLength(NodeId),
    /// The point this far along the outline of a shape, as a rect without size.
    SvgPointAt(NodeId, f64),
    SvgComputedTextLength(NodeId),
    /// The characters of an SVG text, or of an element in it, as
    /// `QueryValue::Numbers` with twelve for each UTF-16 unit: where it starts
    /// and ends on its baseline, the box around it, how far it is turned in
    /// degrees, its advance, and how far it goes above and below its baseline.
    SvgCharacters(NodeId),
    /// Whether a point in the coordinates of a shape is in its fill, or on its
    /// stroke, painted or not.
    SvgCovers {
        shape: NodeId,
        point: Point,
        is_stroke: bool,
    },
    FocusScroll(NodeId),
    /// One-shot reveal after a committed user edit or movement. A stale
    /// request whose host/focus no longer match the projection is ignored.
    RevealCaret {
        host: NodeId,
        focus: (NodeId, u32),
    },
    SheetRules(NodeId),
    /// Whether the engine holds a stylesheet for a `<style>` or `<link>` owner:
    /// `QueryValue::Bool(false)` for a link whose resource did not load.
    SheetLoaded(NodeId),
    /// Rendered text copied by a document selection, including selectable
    /// descendants and visible block breaks. Range.toString uses DOM data.
    SelectionText {
        anchor: (NodeId, u32),
        focus: (NodeId, u32),
    },
    /// Replaces the document's custom highlight ranges with the JSON list that
    /// vellium-dom's `highlight.ts` writes.
    SetHighlights {
        document: NodeId,
        ranges: &'a str,
    },
    /// One command of the Web Animations API for an effect on the element, as
    /// the JSON that vellium-dom's `animation/engine.ts` writes.
    Animate {
        target: NodeId,
        command: &'a str,
    },
    /// The values that script effect `id` and those below it give the
    /// element's properties, for `Animation.commitStyles`: a JSON object.
    CommitStyles {
        target: NodeId,
        id: u32,
    },
    /// The CSS transitions and animations in effect, as `QueryValue::String`
    /// with the JSON that vellium-dom's `animation/css.ts` reads.
    CssAnimations(NodeId),
    /// The grip of a resizable box when the client point is on it, as
    /// `QueryValue::String` with the JSON that vellium-dom's `resize.ts` reads,
    /// and an empty one when it is not.
    ResizeGrip(NodeId, Point),
    CaretMove(CaretMove),
    CaretRect(NodeId, u32),
    CaretInField(NodeId, Point),
    /// Client rects of the rendered text that the UTF-16 range of a Text node
    /// covers, one per text box piece per line, as Chromium's
    /// `Range.getClientRects()` gives for a range inside one Text node.
    TextRects {
        node: NodeId,
        start_utf16: u32,
        end_utf16: u32,
    },
    /// The caret position nearest a client point, as `caretPositionFromPoint`.
    /// The document-thread bridge answers it: the painter's hit test resolves
    /// the element, and the engine answers `CaretAtHit` for it.
    CaretFromPoint(Point),
    /// The caret position for a client point that the painter's hit test
    /// resolved to `hit`. `hit` is the document node when the point is inside
    /// the viewport but misses every element.
    CaretAtHit {
        hit: NodeId,
        point: Point,
    },
    /// User selection at a painter-resolved target. An existing anchor lets
    /// a drag stop at the boundary of an excluded subtree.
    SelectionAtHit {
        hit: NodeId,
        point: Point,
        unit: PointerUnit,
        anchor: Option<(NodeId, u32)>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pseudo {
    Before,
    After,
    Marker,
    Backdrop,
    Placeholder,
    FirstLetter,
    FirstLine,
    WebkitScrollbar,
    WebkitScrollbarThumb,
    WebkitScrollbarTrack,
    WebkitScrollbarTrackPiece,
    WebkitScrollbarCorner,
    WebkitScrollbarButton,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SelectMode {
    Match,
    First,
    All,
    Closest,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BoxMetrics {
    pub offset_parent: Option<NodeId>,
    pub offset_top: i32,
    pub offset_left: i32,
    pub offset_width: i32,
    pub offset_height: i32,
    pub client_top: i32,
    pub client_left: i32,
    pub client_width: i32,
    pub client_height: i32,
    pub scroll_width: i32,
    pub scroll_height: i32,
}

impl BoxMetrics {
    /// The numeric fast-path field indices vellium-dom queries.
    pub fn number(self, field: u32) -> Option<i32> {
        let index = field.checked_sub(1)? as usize;
        [
            self.offset_top,
            self.offset_left,
            self.offset_width,
            self.offset_height,
            self.client_top,
            self.client_left,
            self.client_width,
            self.client_height,
            self.scroll_width,
            self.scroll_height,
        ]
        .get(index)
        .copied()
    }
}

/// What a scroll timeline goes by, and along which axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgressRequest {
    pub node: NodeId,
    pub of: ProgressOf,
    pub horizontal: bool,
}

/// What of a node a scroll timeline goes by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressOf {
    /// How far the box is scrolled.
    Scroller,
    /// Where the box is in the scroller around it.
    Subject,
    /// Where a pseudo-element is in the scroller around it.
    Part(Pseudo),
    /// How far the scroller around the box or a pseudo-element is scrolled.
    Around(Option<Pseudo>),
}

/// What a scroll timeline goes by, before transforms and sticky shifts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollProgress {
    pub scroller: NodeId,
    pub axis: ScrollAxis,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScrollAxis {
    pub offset: f32,
    /// The furthest offset.
    pub range: f32,
    pub port: f32,
    /// Where the subject is in the content.
    pub start: f32,
    pub size: f32,
    /// How the subject sticks, or what it is in.
    pub sticky: Option<StickyRoom>,
}

/// How a sticky box can be from its place in the flow along an axis.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StickyRoom {
    /// The insets from the start and the end that it sticks to.
    pub insets: [Option<f32>; 2],
    pub size: f32,
    /// How far it can go back and forth, less than nothing where it is outside
    /// of what it stays in.
    pub back: f32,
    pub forth: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum QueryValue {
    /// One for each request, or none where there is no box.
    ScrollProgress(Vec<Option<ScrollProgress>>),
    Rect(Rect),
    Rects(Vec<Rect>),
    BoxMetrics(BoxMetrics),
    String(String),
    Strings(Vec<String>),
    Bool(bool),
    Node(Option<NodeId>),
    Nodes(Vec<NodeId>),
    Number(f64),
    Numbers(Vec<f32>),
    /// A DOM position: a Text node and a UTF-16 offset in its data, or any
    /// other node and a child index. `None` when no position applies.
    Caret(Option<(NodeId, u32)>),
    CaretMove(Option<MovedCaret>),
    HitSelection(Option<HitSelection>),
    Void,
}

/// Why a custom property was not registered. vellium-dom's `css-namespace.ts` has
/// the messages by these numbers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RegistrationError {
    Name = 1,
    Registered,
    Syntax,
    NoInitialValue,
    InitialValue,
    DependentInitialValue,
}

/// How deep the HTML parser nests elements, as in Chromium. An element that
/// would go deeper becomes a sibling of its parent.
pub const MAX_PARSED_DEPTH: usize = 512;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedDocument {
    pub quirks_mode: crate::pack::QuirksMode,
    pub nodes: Vec<ParsedNode>,
}

/// The element that a fragment of HTML is parsed for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FragmentContext<'a> {
    /// An HTML element, of which the parser reads nothing but this.
    Html {
        name: &'a str,
        /// Whether it is a form or in one.
        in_form: bool,
    },
    /// Any element that the engine knows.
    Node(NodeId),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParsedNode {
    Element {
        name: ParsedName,
        attrs: Vec<(ParsedName, Vec<u16>)>,
        children: Vec<ParsedNode>,
    },
    Text(Vec<u16>),
    Comment(Vec<u16>),
    Doctype {
        name: Vec<u16>,
        public_id: Vec<u16>,
        system_id: Vec<u16>,
    },
    /// A tree of so many plain nodes that the engine kept.
    Kept(usize),
}

/// What makes a parsed node a plain one, of which script needs no object until
/// it asks for it: a text, a comment, or an element that does no more than
/// exist, with only such nodes in it.
#[derive(Clone, Debug, Default)]
pub struct PlainNames {
    /// The HTML elements that can be plain. All of other namespaces can.
    pub elements: FxHashSet<Box<str>>,
    /// The attributes that do more on some element.
    pub special_attributes: FxHashSet<Box<str>>,
    /// Keep none of a fragment with fewer plain nodes.
    pub fewest: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KeptFragment {
    pub nodes: Vec<ParsedNode>,
    /// How many nodes the engine kept.
    pub kept: usize,
    /// The names in them, each once.
    pub atoms: Vec<(AtomKind, SharedName)>,
    /// What their `id` and `name` attributes say.
    pub given: Vec<Vec<u16>>,
}

/// A plain node for the engine to make, before those below it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PlainNode {
    pub kind: PlainKind,
    /// How many children come after it, each with those below it.
    pub children: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlainKind {
    Element {
        name: ParsedName,
        attrs: Vec<(ParsedName, Vec<u16>)>,
    },
    Text(Vec<u16>),
    Comment(Vec<u16>),
}

/// A name that all elements of a page with it can share.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SharedName(Arc<str>);

impl SharedName {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for SharedName {
    fn from(name: &str) -> Self {
        Self(name.into())
    }
}

impl std::ops::Deref for SharedName {
    type Target = str;
    fn deref(&self) -> &str {
        &self.0
    }
}

impl PartialEq<&str> for SharedName {
    fn eq(&self, other: &&str) -> bool {
        &*self.0 == *other
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedName {
    pub namespace: SharedName,
    pub local: SharedName,
    pub prefix: Option<String>,
}

/// The id that the journal gave to a name of parsed nodes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedAtom {
    pub kind: AtomKind,
    pub name: SharedName,
    pub id: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    Ltr,
    Rtl,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MeasureText<'a> {
    pub font_css: &'a str,
    pub text: &'a [u16],
    pub direction: Direction,
    /// A CSS length to go with `font_css`, empty for none. Text measured with
    /// a computed style has the spacing of that style instead.
    pub letter_spacing: &'a str,
    pub word_spacing: f32,
    pub font_environment: Option<NodeId>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMetrics {
    pub width: f64,
    pub actual_left: f64,
    pub actual_right: f64,
    pub actual_ascent: f64,
    pub actual_descent: f64,
    pub font_ascent: f64,
    pub font_descent: f64,
    pub em_ascent: f64,
    pub em_descent: f64,
    pub alphabetic_baseline: f64,
    pub hanging_baseline: f64,
    pub ideographic_baseline: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn box_metric_numbers_follow_the_wire_order() {
        let metrics = BoxMetrics {
            offset_top: 1,
            offset_left: 2,
            offset_width: 3,
            offset_height: 4,
            client_top: 5,
            client_left: 6,
            client_width: 7,
            client_height: 8,
            scroll_width: 9,
            scroll_height: 10,
            ..Default::default()
        };
        assert_eq!(metrics.number(0), None);
        for index in 1..=10 {
            assert_eq!(metrics.number(index), Some(index as i32));
        }
        assert_eq!(metrics.number(11), None);
    }
}
