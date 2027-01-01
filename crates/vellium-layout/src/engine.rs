// SPDX-License-Identifier: MIT
//! The packed document thread entry point used by the composition binary.

use std::{
    collections::{BTreeMap, BTreeSet},
    hash::{Hash, Hasher},
    sync::atomic::{AtomicU64, Ordering},
    time::Instant,
};

use rustc_hash::{FxHashMap, FxHashSet};
use style::{
    device::servo::MediaData, queries::values::PrefersColorScheme,
    servo::media_features::PointerCapabilities,
};
use url::Url;
use vellium_assets::Pack;
use vellium_mirror::{Document, LayoutChanges, ScrollCommand};
use vellium_style::{Cascade, screen};
use vellium_types::{
    NodeId, Point, Rect,
    engine::{
        AnimationEvent, ColorScheme, DecodedBatch, DocumentEngine, EngineError, FaceId,
        FlushReport, FragmentContext, FrameInput, IntersectionEmbedding, IntersectionEntry,
        IntersectionOptions, KeptFragment, MeasureText, MediaState, ParsedDocument, ParsedNode,
        PlainNames, PointerMedia, ProgressOf, ProgressRequest, Query, QueryValue,
        RegistrationError, ResizeBox, ResizeDelivery, ScrollProgress, ScrollerOffset, SelectMode,
        TextMetrics,
    },
    fragment::{
        Cursor, DisplayKind, Fragment, FragmentContent, FragmentId, FragmentKind, FragmentTree,
        MirrorRead, PaintValues,
    },
    journal::{FOCUS_BLUR, FOCUS_PREVENT_SCROLL, Opcode, Record, SELECTION_KEEP_SCROLL},
    render::{FrameDemand, ResourceSender, ResourceUpdate, Viewport},
};

use crate::{
    ImageEvent, LayoutEngine,
    anchor::{Anchoring, Edits},
    anchored::Shifted,
    canvas::CanvasSubmit,
    font_loads::{FontCompletion, FontLoads, FontMutation},
    image_loads::ImageLoads,
    late::Wanted,
    query::{self, Geometry},
    resources::Uploads,
    svg::Sources,
    svg_map::SvgMap,
};

/// How often an update goes back to the styles in containers whose size keeps
/// changing. Containers in each other take one time for each level.
const MAX_CONTAINER_PASSES: usize = 32;

/// The runtime keeps this engine on the document thread and commits the
/// snapshot through `FramePainter` after a successful frame update.
pub struct StaticDocument<'pack> {
    document: Document,
    cascade: Cascade<'pack>,
    layout: LayoutEngine,
    uploads: Uploads,
    image_loads: ImageLoads,
    font_loads: FontLoads,
    snapshot: FragmentTree,
    boxes: query::BoxIndex,
    layout_input: Option<(Viewport, MediaState)>,
    scroll: crate::scroll::ScrollState,
    changed: bool,
    /// Paint input changed outside the tree, such as window listeners.
    repaint: bool,
    /// Whether the next update sends what all fragments draw with.
    resend: bool,
    fallback_base: Option<Url>,
    pub(crate) accessibility: Option<Box<crate::accessibility::Tracking>>,
    edited_textareas: BTreeSet<NodeId>,
    caret_edit_revision: u64,
    cascade_dirty: bool,
    /// The fields to scroll to their caret, and to its middle where a focus asks for it.
    reveal_caret: BTreeMap<NodeId, bool>,
    editing_platform: crate::EditingPlatform,
    observers: crate::observers::Observers,
    /// By outer SVG, for the page as it is laid out now.
    svg_maps: FxHashMap<NodeId, SvgMap>,
    time_origin: Option<Instant>,
    measure_timings: bool,
    /// The plain nodes of the last fragment, until script has ids for them.
    kept: Option<crate::html_fragment::Kept>,
    full_layout: bool,
    late_fragments: bool,
    /// How often the last update went back to the styles in containers.
    container_passes: usize,
    motion: crate::motion::Published,
    /// Counts the layouts that put anything but text somewhere else, which can
    /// change what timelines of animations go by, and the one that script measured those after.
    layout_revision: u32,
    measured_layout: u32,
    text_scales: crate::text_scale::TextScales,
    detached: BTreeMap<u32, Document>,
    next_detached: u32,
}

impl std::fmt::Debug for StaticDocument<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StaticDocument")
            .field("document", &self.document.root())
            .field("fragments", &self.snapshot.nodes.len())
            .finish_non_exhaustive()
    }
}

impl<'pack> StaticDocument<'pack> {
    fn build_accessibility(
        &self,
        id: vellium_types::DocumentId,
        ids: &mut vellium_types::a11y::A11yNodeIds,
        cache: Option<&mut vellium_a11y::ProjectionCache>,
        stages: &mut crate::accessibility::Stages,
    ) -> Result<
        (
            vellium_types::a11y::AccessibleDocument,
            crate::accessibility::Placement,
            crate::accessibility::Attached,
        ),
        EngineError,
    > {
        let geometry = self.geometry();
        let mut tree = vellium_a11y::build(
            &self.document,
            id,
            ids,
            self.fallback_base
                .as_ref()
                .unwrap_or(self.cascade.resources().document_url),
            cache,
        )?;
        stages.end("semantics");
        let placement = crate::accessibility::Placement::of(
            &tree,
            ids,
            &geometry,
            &self.layout.out.table_parts,
        );
        stages.end("spaces");
        let attached = crate::accessibility::attach(
            &mut tree,
            id,
            ids,
            &placement,
            &mut placement.places(&geometry),
            &self.layout,
            None,
        )?;
        stages.end("text_and_bounds");
        Ok((tree, placement, attached))
    }

    pub fn css_warnings(&self) -> Vec<vellium_style::CssWarning> {
        self.cascade.css_warnings(&self.document)
    }

    pub fn css_supports(&self, condition: &[u16]) -> bool {
        self.cascade.css_supports(condition)
    }

    pub fn from_pack(
        pack: &'pack Pack,
        document_url: Url,
        resources: ResourceSender,
    ) -> Result<Self, EngineError> {
        let (document, _, cascade) = Cascade::from_pack(pack, document_url, screen(0., 0., 1.))
            .map_err(|error| EngineError::Resource(error.to_string()))?;
        Ok(Self::from_parts(document, cascade, pack, resources))
    }

    /// Allocate an independent document engine with an empty document root.
    /// Relative stylesheets, images and fonts resolve against its effective base.
    pub fn blank(
        pack: &'pack Pack,
        root: NodeId,
        quirks: vellium_types::pack::QuirksMode,
        base: Url,
        resources: ResourceSender,
    ) -> Result<Self, EngineError> {
        let (document, cascade) = Cascade::empty(pack, base, screen(0., 0., 1.), root, quirks)
            .map_err(|error| EngineError::Resource(error.to_string()))?;
        Ok(Self::from_parts(document, cascade, pack, resources))
    }

    fn from_parts(
        mut document: Document,
        mut cascade: Cascade<'pack>,
        pack: &Pack,
        resources: ResourceSender,
    ) -> Self {
        let image_loads = ImageLoads::new(pack, cascade.resources().document_url);
        let font_loads = FontLoads::new(pack, cascade.resources().document_url);
        let measure_timings =
            std::env::var_os("VELLIUM_ENGINE_TIMINGS").is_some_and(|value| value == "1");
        let layout = LayoutEngine {
            measure_timings,
            ..LayoutEngine::default()
        };
        cascade.set_font_metrics(&document, layout.fonts.metrics_source());
        document.measure_containers();
        let mut boxes = query::BoxIndex::default();
        boxes.missing = std::rc::Rc::clone(&layout.out.flows.missing);
        Self {
            document,
            cascade,
            layout,
            uploads: Uploads::new(resources),
            image_loads,
            font_loads,
            boxes,
            layout_input: None,
            scroll: Default::default(),
            changed: true,
            repaint: false,
            resend: false,
            fallback_base: None,
            accessibility: None,
            edited_textareas: BTreeSet::new(),
            caret_edit_revision: 0,
            cascade_dirty: true,
            reveal_caret: BTreeMap::new(),
            editing_platform: Default::default(),
            observers: Default::default(),
            svg_maps: Default::default(),
            time_origin: None,
            measure_timings,
            kept: None,
            full_layout: std::env::var_os("VELLIUM_FULL_LAYOUT").is_some_and(|value| value == "1"),
            late_fragments: false,
            container_passes: 0,
            motion: Default::default(),
            layout_revision: 0,
            measured_layout: 0,
            text_scales: Default::default(),
            detached: BTreeMap::new(),
            next_detached: 1,
            snapshot: crate::empty_fragments(),
        }
    }

    pub fn with_blob_resolver(
        mut self,
        resolver: std::sync::Arc<vellium_assets::BlobResolver>,
    ) -> Self {
        self.cascade.set_blob_resolver(resolver);
        self
    }

    /// Choose the desktop editing policy independently of the host running a fixture.
    pub fn with_editing_platform(mut self, platform: crate::EditingPlatform) -> Self {
        self.editing_platform = platform;
        self
    }

    /// Select the same scrollbar visibility as the host's rendering mode.
    pub fn with_visible_scrollbars(mut self, visible: bool) -> Self {
        self.layout.hide_scrollbars = !visible;
        self.layout.invalidate();
        self.changed = true;
        self
    }

    pub fn with_image_frame_demand(mut self, demand: FrameDemand) -> Self {
        self.font_loads.set_frame_demand(demand.clone());
        self.uploads.demand = demand.clone();
        self.image_loads.set_frame_demand(demand);
        self
    }

    pub fn take_image_events(&mut self) -> Vec<ImageEvent> {
        self.image_loads.take_events(&self.document)
    }

    pub fn parse_color(&self, canvas: NodeId, text: &[u16]) -> Option<[u8; 4]> {
        self.cascade.canvas_color(&self.document, canvas, text)
    }

    pub fn validate_filter(&self, text: &[u16]) -> bool {
        self.cascade
            .canvas_filter(&self.document, None, text)
            .is_some()
            || self.cascade.canvas_filter_uses_url(&self.document, text)
    }

    pub fn canvas_filters(
        &self,
        canvas: Option<NodeId>,
        text: &[u16],
    ) -> Option<Box<[vellium_types::fragment::Filter]>> {
        crate::canvas::parse_filter(&self.document, &self.cascade, canvas, text)
    }

    pub fn canvas_font_instance(
        &self,
        id: vellium_types::render::FontInstanceId,
    ) -> Option<&vellium_text::FontInstance> {
        self.layout.fonts.instance(id)
    }

    pub fn parse_canvas_font(&self, canvas: NodeId, text: &[u16]) -> Option<Vec<u16>> {
        self.cascade.canvas_font_css(&self.document, canvas, text)
    }

    pub fn take_font_completions(&mut self) -> Vec<FontCompletion> {
        self.collect_fonts();
        self.font_loads.drain()
    }

    fn collect_fonts(&mut self) {
        if self.font_loads.collect(self.cascade.resources()) {
            self.layout
                .set_document_fonts(self.font_loads.active_fonts());
            self.cascade_dirty = true;
            self.changed = true;
        }
    }

    fn resource_mutations<'a>(
        &self,
        batch: &DecodedBatch<'a>,
    ) -> Result<Vec<ResourceMutation<'a>>, EngineError> {
        let mut mutations = Vec::new();
        let mut buffers = BTreeSet::new();
        for (index, record) in batch.records.iter().enumerate() {
            let invalid = |reason: &str| EngineError::InvalidBatch {
                record: u32::try_from(index).ok(),
                reason: reason.into(),
            };
            let canvas = NodeId::from_raw(record.a);
            let mutation = match record.op {
                Opcode::CanvasSubmit => {
                    let bytes = batch
                        .staged_bytes
                        .iter()
                        .find(|(id, _)| *id == record.b)
                        .map(|(_, bytes)| *bytes)
                        .ok_or_else(|| invalid("missing canvas buffer"))?;
                    if bytes.len() != record.c as usize || !buffers.insert(record.b) {
                        return Err(invalid("invalid or duplicate canvas buffer"));
                    }
                    let submit = CanvasSubmit::parse(bytes).map_err(invalid)?;
                    ResourceMutation::CanvasSubmit(canvas, submit)
                }
                Opcode::CanvasSize => ResourceMutation::CanvasSize(canvas, [record.b, record.c]),
                Opcode::FontFace => ResourceMutation::Font(
                    FontMutation::parse(record, batch, &self.document, &self.cascade, &mut buffers)
                        .map_err(invalid)?,
                ),
                _ => continue,
            };
            mutations.push(mutation);
        }
        Ok(mutations)
    }

    fn publish_resources(
        &mut self,
        mutations: Vec<ResourceMutation<'_>>,
    ) -> Result<(), EngineError> {
        for mutation in mutations {
            match mutation {
                ResourceMutation::CanvasSize(id, size) => self.uploads.resize_canvas(id, size)?,
                ResourceMutation::CanvasSubmit(id, submit) => {
                    self.restyle_before_read()?;
                    self.collect_fonts();
                    self.layout.sync_fonts(&self.document, &self.cascade);
                    let rewritten = submit
                        .rewrite(
                            id,
                            &self.document,
                            &self.cascade,
                            &mut self.layout.fonts,
                            &mut self.layout.images,
                            &mut self.font_loads,
                        )
                        .map_err(|error| EngineError::Resource(error.into()))?;
                    self.uploads
                        .canvas_fonts(&self.layout.fonts, rewritten.fonts)?;
                    let unused = self.layout.images.drop_other_sizes(&rewritten.images);
                    self.uploads.canvas_images(
                        &mut self.layout.images,
                        self.cascade.resources(),
                        rewritten.images,
                    )?;
                    self.uploads.send(ResourceUpdate::SubmitCanvas {
                        id,
                        stream: rewritten.stream,
                    })?;
                    self.uploads.free_images(unused)?;
                }
                ResourceMutation::Font(mutation) => {
                    self.font_loads.apply(mutation);
                    self.layout
                        .set_document_fonts(self.font_loads.active_fonts());
                    self.cascade_dirty = true;
                }
            }
        }
        Ok(())
    }

    fn start_image_sources(&mut self) {
        self.image_loads.start(
            &mut self.document,
            self.layout.images_mut(),
            self.cascade.resources(),
        );
    }

    fn part_fragment(&self, owner: NodeId) -> Option<Fragment> {
        part_fragment(&self.layout.out.table_parts, owner)
    }

    fn geometry(&self) -> Geometry<'_> {
        Geometry {
            document: &self.document,
            tree: &self.snapshot,
            index: &self.boxes,
        }
    }

    /// A point in a box beside a child of other editability resolves before
    /// or after that child, by the half of it the point is nearer, as in
    /// Chromium; a press there never lands inside.
    fn beside_boundary(
        &self,
        hit: NodeId,
        node: NodeId,
        point: Point,
    ) -> Option<vellium_types::engine::HitSelection> {
        use crate::text_flow::selectability::{beside_element, boundary_child};
        let child = boundary_child(&self.document, hit, node)?;
        let geometry = self.geometry();
        let rect = query::bounding(
            geometry
                .boxes(child)
                .map(|f| geometry.client_rect(f, f.border_box)),
        );
        let (x, y) = (point.x - rect.origin.x, point.y - rect.origin.y);
        if (0.0..rect.size.width).contains(&x) && (0.0..rect.size.height).contains(&y) {
            return None;
        }
        let (node, offset) = beside_element(&self.document, child, x >= rect.size.width / 2.0)?;
        let position = vellium_types::engine::CaretPosition {
            node,
            offset,
            affinity: vellium_types::engine::Affinity::Downstream,
        };
        Some(vellium_types::engine::HitSelection {
            start: position,
            end: position,
        })
    }

    fn selection_at_hit(
        &mut self,
        hit: NodeId,
        point: Point,
        unit: vellium_types::engine::PointerUnit,
        anchor: Option<(NodeId, u32)>,
    ) -> Option<vellium_types::engine::HitSelection> {
        use vellium_types::engine::{Affinity, CaretPosition, HitSelection, PointerUnit};
        let platform = self.editing_platform;
        let caret = self
            .layout
            .out
            .flows
            .caret_at(&self.geometry(), hit, point, platform)?;
        if let Some(position) = self.beside_boundary(hit, caret.0, point) {
            return Some(position);
        }
        let selected = self
            .layout
            .selection_unit(&self.document, hit, caret, anchor)?;
        let position = |(node, offset), affinity| CaretPosition {
            node,
            offset,
            affinity,
        };
        if selected.start != caret || selected.end != caret {
            return Some(HitSelection {
                start: position(selected.start, Affinity::Downstream),
                end: position(
                    selected.end,
                    if selected.end == selected.start {
                        Affinity::Downstream
                    } else {
                        Affinity::Upstream
                    },
                ),
            });
        }
        let distance = |affinity| {
            self.layout
                .out
                .flows
                .inline_caret(&self.document, caret, affinity)
                .map(|(id, rect)| {
                    crate::text_flow::distance(self.content_client_rect(id, rect), point)
                })
                .unwrap_or(f32::INFINITY)
        };
        let affinity = if distance(Affinity::Upstream) < distance(Affinity::Downstream) {
            Affinity::Upstream
        } else {
            Affinity::Downstream
        };
        let caret = position(caret, affinity);
        let geometry = Geometry {
            document: &self.document,
            tree: &self.snapshot,
            index: &self.boxes,
        };
        if unit == PointerUnit::Character {
            let caret = self
                .layout
                .out
                .flows
                .canonical_caret(&geometry, caret, self.full_layout);
            return Some(HitSelection {
                start: caret,
                end: caret,
            });
        }
        let host = crate::text_flow::selectability::editing_host(
            &self.document,
            anchor.map_or(caret.node, |p| p.0),
        );
        self.layout
            .out
            .flows
            .enclosing_unit(&geometry, caret, unit, host, self.full_layout)
    }

    /// The ascent and descent of the font of the element around a node.
    fn strut_around(&mut self, node: NodeId) -> [f32; 2] {
        let parent = self.document.parent(node);
        let Some(css) = parent.and_then(|parent| self.document.computed_style(parent)) else {
            return [0.0; 2];
        };
        let request = MeasureText {
            font_css: "",
            text: &[],
            direction: vellium_types::engine::Direction::Ltr,
            letter_spacing: "",
            word_spacing: 0.0,
            font_environment: parent,
        };
        let metrics = self.layout.fonts.measure(request, &css);
        [metrics.font_ascent, metrics.font_descent].map(|extent| extent.round() as f32)
    }

    /// The outer SVG around an element, with a map of what is in it.
    fn svg_sources(&mut self) -> Sources<'_> {
        Sources {
            document: &self.document,
            cascade: &self.cascade,
            fonts: &mut self.layout.fonts,
            images: &mut self.layout.images,
        }
    }

    fn svg_map(&mut self, target: NodeId) -> Option<(NodeId, Rect, &SvgMap)> {
        let root = std::iter::successors(Some(target), |id| self.document.parent(*id))
            .filter(|&id| self.document.is_svg_root(id))
            .last()?;
        let geometry = self.geometry();
        let content = geometry
            .boxes(root)
            .next()
            .map_or(Rect::new(0.0, 0.0, 300.0, 150.0), |f| {
                crate::fragments::inset(crate::fragments::inset(f.border_box, f.border), f.padding)
            });
        let map = self.svg_maps.entry(root).or_insert_with(|| {
            let sources = Sources {
                document: &self.document,
                cascade: &self.cascade,
                fonts: &mut self.layout.fonts,
                images: &mut self.layout.images,
            };
            SvgMap::new(sources, root, content.size)
        });
        Some((root, content, map))
    }

    /// The box of an element in an SVG in its own coordinates, and in the box
    /// of the outer SVG.
    fn svg_bounds(&mut self, target: NodeId) -> Option<(Rect, Rect, NodeId)> {
        let (root, content, map) = self.svg_map(target)?;
        let (own, mut outer) = map.bounds(target)?;
        outer.origin = outer.origin.offset(content.origin);
        Some((own, outer, root))
    }

    /// The elements in an SVG at a point of the viewport, topmost first.
    fn svg_hits(&mut self, root: NodeId, point: Point) -> Vec<NodeId> {
        if !self.document.is_svg_root(root) {
            return Vec::new();
        }
        let geometry = self.geometry();
        let Some(local) = geometry
            .boxes(root)
            .next()
            .and_then(|fragment| geometry.document_point(fragment, point))
        else {
            return Vec::new();
        };
        let Some((_, content, map)) = self.svg_map(root) else {
            return Vec::new();
        };
        map.hits(Point {
            x: local.x - content.origin.x,
            y: local.y - content.origin.y,
        })
    }

    fn scroll_progress(&mut self, request: ProgressRequest) -> Option<ScrollProgress> {
        let node = request.node;
        if !self.document.contains(node) {
            return None;
        }
        let is_boxless = self.geometry().boxes(node).next().is_none();
        let drawn = if request.of != ProgressOf::Subject || !is_boxless {
            None
        } else if let Some(&part) = self.layout.out.table_parts.get(&node) {
            Some(part)
        } else if crate::svg::element_name(&self.document, node).is_some() {
            self.svg_bounds(node).and_then(|(own, mut area, root)| {
                // As in Chromium a shape starts where its own coordinates do.
                let from = |outer: f32, own: f32, scaled: f32, size: f32| {
                    outer - if size > 0.0 { own * scaled / size } else { 0.0 }
                };
                area.origin = Point {
                    x: from(area.origin.x, own.origin.x, area.size.width, own.size.width),
                    y: from(
                        area.origin.y,
                        own.origin.y,
                        area.size.height,
                        own.size.height,
                    ),
                };
                Some((self.geometry().boxes(root).next()?.id, area))
            })
        } else {
            None
        };
        let drawn = drawn.map(|(id, rect)| (&self.snapshot.nodes[&id], rect));
        self.geometry().scroll_progress(request, drawn)
    }

    /// Lays the document out, with the fragments that the caret and the selection
    /// need.
    fn lay_out(&mut self, viewport: vellium_types::Size, changes: &LayoutChanges, keep: bool) {
        self.layout.late = self.late_fragments && !self.full_layout && self.accessibility.is_none();
        self.layout.wanted.nodes.extend(self.scroll.held());
        let (mut changes, mut keep) = (changes, keep);
        let nothing = LayoutChanges::default();
        loop {
            self.boxes.missing.take();
            if self.layout.late {
                self.layout.wanted.scrolled.extend(self.scroll.owners());
            }
            self.layout.update(
                &self.document,
                &self.cascade,
                viewport,
                Some(changes),
                keep,
                &mut self.snapshot,
            );
            if std::mem::take(&mut self.layout.out.moved) {
                self.layout_revision = self.layout_revision.wrapping_add(1);
            }
            let mut wanted = self.boxes.missing.take();
            if !self.layout.is_late(&self.document, &mut wanted) {
                break;
            }
            self.layout.wanted = wanted;
            (changes, keep) = (&nothing, true);
        }
    }

    /// Makes those of the wanted fragments that are late, from the boxes of the last
    /// layout, and tells whether any were.
    fn make(&mut self, mut wanted: Wanted) -> Result<bool, EngineError> {
        let Some((viewport, _)) = self.layout_input else {
            return Ok(false);
        };
        if !self.layout.is_late(&self.document, &mut wanted) {
            return Ok(false);
        }
        self.layout.wanted = wanted;
        // Other images or fonts are for the next layout.
        let outdated = std::mem::take(&mut self.layout.outdated);
        let (counts, revision) = (self.layout.counts, self.layout_revision);
        self.lay_out(viewport.css, &LayoutChanges::default(), true);
        // They were there before, as far as anyone could ask.
        self.layout_revision = revision;
        self.layout.counts = counts;
        self.layout.outdated |= outdated;
        if let Some(caret) = &mut self.snapshot.caret {
            caret.edit_revision = self.caret_edit_revision;
        }
        let origin = self.time_origin.unwrap_or_else(Instant::now);
        let (changes, animated) = self.index_fragments(origin);
        if self.publish_resources_of(&changes, &animated, viewport.scale)? {
            self.snapshot.generation = next_generation();
        }
        Ok(true)
    }

    /// Asks again for as long as something that was looked for is late.
    fn complete<T>(&mut self, mut ask: impl FnMut(&mut Self) -> T) -> Result<T, EngineError> {
        self.boxes.missing.take();
        loop {
            let answer = ask(self);
            if !self.make_missing()? {
                return Ok(answer);
            }
        }
    }

    /// Makes what the last reader came upon that is late, if there was anything.
    fn make_missing(&mut self) -> Result<bool, EngineError> {
        let missing = self.boxes.missing.take();
        self.make(missing)
    }

    /// Has the fragments that tell where some elements are.
    fn make_boxes_of(&mut self, nodes: Vec<NodeId>) {
        if self.has_late_fragments() {
            let made = self.complete(|engine| {
                let geometry = engine.geometry();
                nodes.iter().for_each(|&node| drop(geometry.areas(node)));
            });
            // It only fails once nobody draws any more.
            made.ok();
        }
    }

    /// Has queries and scrolling find the fragments that the last layout
    /// changed, and returns them with those that are animated.
    fn index_fragments(&mut self, origin: Instant) -> (crate::fragments::Changes, Vec<FragmentId>) {
        let changes = self.layout.out.take_changes();
        let animated =
            self.motion
                .publish(&mut self.snapshot, &self.document, &self.cascade, origin);
        if let Some(cache) = &mut self.accessibility
            && let Some(projection) = &mut cache.projection
        {
            projection.note_removed(&changes.removed);
        }
        self.boxes
            .update(&self.snapshot, &changes, &self.layout.out.anonymous);
        self.scroll.reindex(&self.snapshot, &changes);
        (changes, animated)
    }

    /// Passes the fragments that the last layout changed on to everything
    /// that follows them, and scrolls them.
    fn publish_fragments(
        &mut self,
        input: &FrameInput<'_>,
        origin: Instant,
        edits: &Edits<'_>,
    ) -> Result<(), EngineError> {
        let (changes, animated) = self.index_fragments(origin);
        self.scroll.carry_offsets(&mut self.snapshot);
        for owner in self.scroll.anchored(&self.document) {
            let anchoring = Anchoring {
                geometry: Geometry {
                    document: &self.document,
                    tree: &self.snapshot,
                    index: &self.boxes,
                },
                anonymous: &self.layout.out.anonymous,
                edits,
            };
            if let Some(by) = self.scroll.follow_anchor(&anchoring, owner) {
                self.scroll.scroll_along(&mut self.snapshot, owner, by);
            }
        }
        self.apply_scroll_commands(input, true)?;
        self.publish_resources_of(&changes, &animated, input.tick.viewport.scale)?;
        // Freeing those of a long page takes a while.
        if changes.removed.len() > 1000 {
            rayon::spawn(move || drop(changes.removed));
        }
        Ok(())
    }

    /// Gives text its scale and sends what the changed fragments draw with.
    /// Tells whether the scale of any text or the size of any SVG image changed.
    fn publish_resources_of(
        &mut self,
        changes: &crate::fragments::Changes,
        animated: &[vellium_types::fragment::FragmentId],
        dpr: f64,
    ) -> Result<bool, EngineError> {
        let rescaled = self.scale_text(changes, animated, dpr)?;
        let snapshot = &self.snapshot;
        let mut below = Vec::new();
        let mut pending = changes.shifted.clone();
        while let Some(id) = pending.pop() {
            if let Some(fragment) = snapshot.nodes.get(&id) {
                below.extend(&fragment.children);
                pending.extend(&fragment.children);
            }
        }
        if std::mem::take(&mut self.resend) {
            below = snapshot
                .nodes
                .values()
                .map(|fragment| fragment.id)
                .collect();
        }
        let mut origins = rustc_hash::FxHashMap::default();
        let fragments = changes
            .made
            .iter()
            .map(FragmentId)
            .chain(below)
            .chain(rescaled.iter().copied())
            .filter_map(|id| {
                let fragment = snapshot.nodes.get(&id)?;
                // Only the bitmaps of glyphs depend on where their space starts.
                let origin = match fragment.content {
                    FragmentContent::Text(_) => snapshot.origin_among(fragment, &mut origins),
                    _ => Point::default(),
                };
                crate::resources::draws_unscaled(fragment, dpr).then_some((fragment, origin))
            });
        let images = crate::resources::ImagesNear {
            scales: self.text_scales.images(),
            removed: &mut changes.removed.iter().map(|fragment| fragment.id),
        };
        let resources = self.cascade.resources();
        let resized =
            (self.uploads).prepare(fragments, &mut self.layout, images, resources, dpr)?;
        if self.uploads.has_many_glyphs() {
            let mut origins = rustc_hash::FxHashMap::default();
            let texts = snapshot.nodes.values().filter_map(|fragment| {
                let text = matches!(fragment.content, FragmentContent::Text(_));
                text.then(|| (fragment, snapshot.origin_among(fragment, &mut origins)))
            });
            self.uploads.free_glyphs(texts, dpr)?;
        }
        Ok(resized || !rescaled.is_empty())
    }

    /// Gives text the scale of its transforms and frees the bitmaps of scales
    /// that no text has any more. Returns the text whose scale changed.
    fn scale_text(
        &mut self,
        changes: &crate::fragments::Changes,
        animated: &[vellium_types::fragment::FragmentId],
        dpr: f64,
    ) -> Result<Vec<vellium_types::fragment::FragmentId>, EngineError> {
        self.text_scales.update(
            &self.snapshot,
            crate::text_scale::Changed {
                made: &changes.made_boxes,
                animated,
                removed: &mut changes.removed.iter().map(|fragment| fragment.id),
            },
        );
        let geometry = Geometry {
            document: &self.document,
            tree: &self.snapshot,
            index: &self.boxes,
        };
        self.text_scales.project(&geometry, dpr as f32);
        if self.full_layout {
            self.text_scales.forget_units();
        }
        let mut near = self.text_scales.find_near(&self.snapshot);
        // The glyphs of the same text can have changed.
        let same = || {
            changes.made.is_empty() && changes.shifted.is_empty()
                || self.uploads.settled(dpr)
                    && !self
                        .text_scales
                        .near()
                        .iter()
                        .any(|text| changes.made.contains(text.id.0))
        };
        if near.is_empty() && !self.resend && same() {
            return Ok(Vec::new());
        }
        let fonts = &self.layout.fonts;
        let size = |font| {
            fonts
                .instance(font)
                .map_or(1.0, |font| font.size * dpr as f32)
        };
        let snapshot = &mut self.snapshot;
        if !self.full_layout
            && self
                .uploads
                .refit(&mut near, &changes.made, snapshot, fonts, dpr)?
        {
            return Ok(self.text_scales.assign_changed(snapshot, &near, &size));
        }
        let mut fitting = None;
        for max_size in crate::text_scale::MAX_SIZES {
            let near = self.text_scales.near().iter();
            let texts = near.map(|near| crate::resources::ScaledText::of(snapshot, near));
            if self.uploads.fit(texts, max_size, fonts, dpr)? {
                fitting = max_size;
                break;
            }
        }
        Ok(self.text_scales.assign(snapshot, fitting, &size))
    }

    /// Lays the whole document out on every update, to compare with what
    /// the incremental path gives.
    pub fn with_full_layout(mut self, full: bool) -> Self {
        self.full_layout = full;
        self
    }

    /// Lets fragments that nothing needs yet come later. The painter that takes
    /// the snapshots has to ask for those in its reach, see
    /// [`DocumentEngine::make_late_fragments`].
    pub fn with_late_fragments(mut self, late: bool) -> Self {
        self.late_fragments = late;
        self
    }

    /// Has the next update start with these scrollbars, the horizontal one of
    /// each box first, to compare a new document with an edited one.
    #[doc(hidden)]
    pub fn start_with_scrollbars(
        &mut self,
        bars: impl IntoIterator<Item = (NodeId, vellium_types::fragment::FragmentKind, [bool; 2])>,
    ) {
        self.layout.start = Some(crate::scrollbars::Carried::new(bars));
    }

    /// Settles the scrollbars of boxes in each other together and asks boxes once for
    /// all heights that change nothing, as by default, or not, to compare what both
    /// give.
    pub fn with_nesting_shortcuts(mut self, shortcuts: bool) -> Self {
        self.layout.without_shortcuts = !shortcuts;
        self
    }

    /// Lets other threads help to shape much new text, as by default, or not,
    /// to compare what both give.
    pub fn with_text_threads(mut self, threads: bool) -> Self {
        self.layout.one_text_thread = !threads;
        self
    }

    /// Gives other threads this many bytes of text at once, so that small pages
    /// go the way of long ones.
    #[doc(hidden)]
    pub fn with_text_parts(mut self, bytes: usize) -> Self {
        self.layout.text_part = Some(bytes);
        self
    }

    /// Lays long block stacks out in segments, or flat to compare with.
    pub fn with_stack_segments(mut self, segments: bool) -> Self {
        self.layout.flat_stacks = !segments;
        self
    }

    /// Lets a box keep the `position-try-fallbacks` option it had for as long as
    /// that fits, or goes through them anew in each layout, to compare an edited
    /// document with a new one.
    pub fn with_kept_fallbacks(mut self, keeps: bool) -> Self {
        self.layout.forgets_fallbacks = !keeps;
        self
    }

    /// What the last layout pass did. Updates and queries that change
    /// nothing run none.
    pub fn layout_counts(&self) -> crate::LayoutCounts {
        self.layout.counts
    }

    /// How often the last update went back to the styles in containers.
    #[doc(hidden)]
    pub fn container_passes(&self) -> usize {
        self.container_passes
    }

    /// How many blocks were looked at so far to place the inline boxes around
    /// them.
    #[doc(hidden)]
    pub fn blocks_looked_at(&self) -> usize {
        self.boxes.looked.get()
    }

    /// How much text the last caret move indexed, in characters.
    #[doc(hidden)]
    pub fn caret_index_size(&self) -> usize {
        self.layout.out.flows.indexed()
    }

    fn resolve_viewport_units(&mut self) {
        let gutter = if self.layout.hide_scrollbars {
            vellium_types::Size::default()
        } else {
            crate::scrollbars::viewport_unit_gutter(
                &self.document,
                &self.cascade,
                self.layout.scrollbar_theme,
            )
        };
        self.cascade
            .set_viewport_scrollbars(&mut self.document, gutter);
    }

    fn advance_animation_time(&mut self, input: &FrameInput<'_>) -> (Instant, bool) {
        let origin = *self.time_origin.get_or_insert(input.tick.vsync);
        let animated = self.document.set_animation_time(
            input
                .tick
                .vsync
                .saturating_duration_since(origin)
                .as_secs_f64(),
        );
        (origin, animated)
    }

    /// Brings all styles up to date. Those in containers need a layout first.
    fn update_computed_style(&mut self, input: &FrameInput<'_>) -> Result<(), EngineError> {
        if self.document.has_containers() {
            return self.update_layout(input);
        }
        self.set_media_state(&input.tick.viewport, &input.media);
        self.collect_fonts();
        let (_, animated) = self.advance_animation_time(input);
        // Sampling consumes this tick. Keep layout pending for the next
        // geometry query or frame even if no more mutations arrive.
        self.changed |= animated;
        self.cascade_dirty |= animated;
        if self.cascade_dirty {
            self.restyle_before_read()?;
            self.restyle_for_font_metrics()?;
        }
        if self.document.awaits_containers() {
            return self.update_layout(input);
        }
        Ok(())
    }

    fn restyle_before_read(&mut self) -> Result<(), EngineError> {
        if self.cascade_dirty {
            self.cascade
                .restyle(&mut self.document)
                .map_err(|error| EngineError::Resource(error.to_string()))?;
            self.resolve_viewport_units();
            self.cascade_dirty = false;
        }
        Ok(())
    }

    /// Recomputes every style when the web fonts in effect change the
    /// primary fonts that font-relative units resolved against, as when a
    /// web font loads after the first frame.
    fn restyle_for_font_metrics(&mut self) -> Result<(), EngineError> {
        self.layout.sync_fonts(&self.document, &self.cascade);
        if self.layout.fonts.metrics_source().revalidate() {
            self.cascade.invalidate_font_metrics();
            self.cascade
                .restyle(&mut self.document)
                .map_err(|error| EngineError::Resource(error.to_string()))?;
        }
        Ok(())
    }

    /// Downloads and decodes the fonts that new styles ask for.
    fn start_fonts(&mut self, changes: &LayoutChanges) -> Result<(), EngineError> {
        self.font_loads
            .start_used(&self.document, changes, self.cascade.resources())?;
        if self.layout.fonts.has_waiting_fonts() {
            let styles: Vec<_> = changes
                .styles
                .iter()
                .filter_map(|&node| self.document.computed_style(node))
                .collect();
            self.layout
                .fonts
                .decode_ahead(styles.iter().map(|style| style.get_font()));
        }
        Ok(())
    }

    /// Restyles what is in containers that came out of the layout with another
    /// size, and lays that out, until all of them have the size that the styles
    /// in them went by. Adds to the changes that the first layout was for.
    /// How far scrolling moves boxes from where the layout has them.
    fn scrolled_shifts(&self) -> FxHashMap<Shifted, Point> {
        let back = |by: Point| Point { x: -by.x, y: -by.y };
        let scrolled = self.scroll.scrolled();
        let inside = scrolled.map(|(owner, by)| (Shifted::Inside(owner), back(by)));
        let geometry = self.geometry();
        let sticky = self.layout.sticky_owners().filter_map(|owner| {
            let by = geometry.sticky(geometry.boxes(owner).next()?);
            (by != Point::default()).then_some((Shifted::Sticky(owner), by))
        });
        inside.chain(sticky).collect()
    }

    /// Places the boxes again whose anchors scrolled away from them.
    fn follow_scrolled_anchors(
        &mut self,
        input: &FrameInput<'_>,
        origin: Instant,
    ) -> Result<(), EngineError> {
        if !self.layout.has_anchored_boxes() {
            return Ok(());
        }
        // A box that is placed elsewhere can change how far others scroll.
        for _ in 0..4 {
            let shifts = self.scrolled_shifts();
            if !self.layout.scroll_anchors(shifts) {
                break;
            }
            let changes = LayoutChanges::default();
            self.lay_out(input.tick.viewport.css, &changes, !self.full_layout);
            self.publish_fragments(input, origin, &Edits::new(&changes))?;
            self.repaint = true;
            if let Some(cache) = &mut self.accessibility {
                cache.semantics.pending = true;
            }
        }
        Ok(())
    }

    fn settle_containers(
        &mut self,
        viewport: Viewport,
        changes: &mut LayoutChanges,
    ) -> Result<(), EngineError> {
        self.container_passes = 0;
        while self.document.has_containers() {
            // Containers in each other settle from the outside in. A size that
            // hangs on what is inside could go back and forth for ever. Once one
            // does, scrollbars only come and no longer go, as in Chromium. Later
            // on only new containers get their size.
            let settled = self.container_passes >= MAX_CONTAINER_PASSES;
            let sizes = self
                .layout
                .container_sizes(&self.document, &self.snapshot, settled);
            if !self.cascade.resize_containers(&mut self.document, sizes) {
                break;
            }
            self.container_passes += 1;
            self.document.follow_containers(true);
            self.layout.keep_scrollbars = self.document.containers_repeat();
            self.cascade
                .restyle(&mut self.document)
                .map_err(|error| EngineError::Resource(error.to_string()))?;
            self.restyle_for_font_metrics()?;
            self.resolve_viewport_units();
            let later = self.document.take_layout_changes();
            self.start_fonts(&later)?;
            self.lay_out(viewport.css, &later, !self.full_layout);
            changes.extend(later);
        }
        self.document.follow_containers(false);
        self.layout.keep_scrollbars = false;
        Ok(())
    }

    fn field_client_rect(&self, field: &crate::editing::Field, rect: Rect) -> Rect {
        self.content_client_rect(field.fragment, rect)
    }

    /// Maps a rect in a box's unscrolled content to client coordinates.
    fn content_client_rect(&self, fragment: FragmentId, rect: Rect) -> Rect {
        let fragment = &self.snapshot.nodes[&fragment];
        let scroll = fragment
            .scroll
            .as_deref()
            .map_or(Point::default(), |frame| frame.offset);
        let rect = crate::editing::place(
            Point {
                x: -scroll.x,
                y: -scroll.y,
            },
            rect,
        );
        self.geometry().client_rect(fragment, rect)
    }

    fn ime_area(&self) -> Option<Rect> {
        let Some(field) = self
            .document
            .focused()
            .and_then(|owner| self.layout.out.editing.get(&owner))
        else {
            let (fragment, rect) = self.layout.out.document_caret?;
            return Some(self.content_client_rect(fragment, rect));
        };
        let preedit = field.positions.preedit(&field.layout);
        Some(if preedit.is_empty() {
            self.field_client_rect(field, field.active_caret())
        } else {
            query::bounding(
                preedit
                    .into_iter()
                    .map(|(rect, _)| self.field_client_rect(field, field.fit(rect))),
            )
        })
    }

    fn reveal_document_caret(&mut self, host: NodeId, focus: (NodeId, u32)) -> bool {
        let Some((id, caret)) = self.layout.out.document_caret else {
            return false;
        };
        if self.document.focused() != Some(host)
            || !self
                .document
                .document_selection()
                .is_some_and(|s| s.host == Some(host) && s.focus == focus)
        {
            return false;
        }
        let mut current = Some(id);
        let mut changed = false;
        while let Some(ancestor_id) = current {
            let ancestor = &self.snapshot.nodes[&ancestor_id];
            current = ancestor.parent;
            if ancestor.style.stacking.position == vellium_types::fragment::PositionKind::Fixed
                && ancestor.containing_block == Some(self.snapshot.root)
            {
                current = None;
            }
            let Some(scroll) = ancestor.scroll.as_deref() else {
                continue;
            };
            let source = &self.snapshot.nodes[&id];
            let own_scroll = source
                .scroll
                .as_deref()
                .map_or(Point::default(), |s| s.offset);
            let geometry = self.geometry();
            let Some(inverse) = geometry.client_plane(ancestor).inverse() else {
                continue;
            };
            let relative = geometry.client_plane(source).then(&inverse);
            let local = euclid::rect(
                caret.origin.x - own_scroll.x,
                caret.origin.y - own_scroll.y,
                caret.size.width,
                caret.size.height,
            );
            let Some(bounds) = relative.outer_transformed_rect(&local) else {
                continue;
            };
            let port = scroll.scrollport;
            let delta = |start: f32, end: f32, min: f32, max: f32| {
                if start < min {
                    start - min
                } else {
                    (end - max).max(0.)
                }
            };
            let offset = crate::scroll::clamp(
                scroll,
                Point {
                    x: scroll.offset.x
                        + delta(bounds.min_x(), bounds.max_x(), port.origin.x, port.max_x()),
                    y: scroll.offset.y
                        + delta(bounds.min_y(), bounds.max_y(), port.origin.y, port.max_y()),
                },
            );
            if offset != scroll.offset {
                let owner = scroll.owner;
                self.scroll.scroll_to(&mut self.snapshot, owner, offset);
                changed = true;
            }
        }
        changed
    }

    /// Applies scroll offsets, caret reveals and scroll commands to the
    /// tree, and tells whether any of them changed it.
    fn apply_scroll_commands(
        &mut self,
        input: &FrameInput<'_>,
        new_layout: bool,
    ) -> Result<bool, EngineError> {
        let mut changed = self
            .scroll
            .apply_compositor(&mut self.snapshot, input.scroll.offsets);
        if new_layout {
            self.scroll.restore_offsets(&mut self.snapshot);
        }
        if let Some(node) = self.document.focused()
            && let Some(&centered) = self.reveal_caret.get(&node)
            && let Some(field) = self.layout.out.editing.get(&node)
            // As in Chromium, a focus shows a caret but not a selection.
            && (!centered || field.positions.is_collapsed())
            && let Some(fragment) = self.snapshot.nodes.get(&field.fragment)
            && let Some(scroll) = fragment.scroll.as_deref()
        {
            let caret = field.active_caret();
            let view = if self.document.html_element(node) == Some("textarea") {
                crate::fragments::inset(scroll.scrollport, fragment.padding)
            } else {
                scroll.scrollport
            };
            let reveal = |start, end, view_start, view_end, offset: f32| {
                let hidden = start < view_start + offset || end > view_end + offset;
                if hidden && centered {
                    f32::midpoint(start, end) - f32::midpoint(view_start, view_end)
                } else if start < view_start + offset {
                    start - view_start
                } else if end > view_end + offset {
                    end - view_end
                } else {
                    offset
                }
            };
            let offset = Point {
                x: reveal(
                    caret.origin.x,
                    caret.max_x(),
                    view.origin.x,
                    view.max_x(),
                    scroll.offset.x,
                ),
                y: reveal(
                    caret.origin.y,
                    caret.max_y(),
                    view.origin.y,
                    view.max_y(),
                    scroll.offset.y,
                ),
            };
            self.scroll
                .scroll_to_pixel(&mut self.snapshot, node, offset);
            changed = true;
        }
        self.reveal_caret.clear();
        for command in self.document.take_scroll_commands() {
            changed = true;
            match command {
                ScrollCommand::To(mut owner, offset) => {
                    let element = self.document.html_element(owner);
                    if (element == Some("html")
                        && self.document.parent(owner) == Some(self.document.root()))
                        || (element == Some("body")
                            && self.document.quirks() == style::context::QuirksMode::Quirks)
                    {
                        owner = self.document.root();
                    }
                    self.make_boxes_of(vec![owner]);
                    self.scroll
                        .scroll_to_pixel(&mut self.snapshot, owner, offset);
                }
                ScrollCommand::Focus(node) => {
                    let offsets = self.complete(|engine| engine.geometry().focus_scroll(node))?;
                    for (owner, offset) in offsets {
                        self.scroll
                            .scroll_to_pixel(&mut self.snapshot, owner, offset);
                    }
                }
            }
        }
        let ime_area = self.ime_area();
        changed |= ime_area != self.snapshot.ime_area;
        self.snapshot.ime_area = ime_area;
        if changed && let Some(cache) = &mut self.accessibility {
            cache.semantics.pending = true;
        }
        Ok(changed)
    }
}

/// A fragment tree generation no other tree in the process has had.
/// How many released nodes to free between two looks at the clock.
const NODES_AT_ONCE: usize = 128;

fn next_generation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

enum ResourceMutation<'a> {
    CanvasSize(NodeId, [u32; 2]),
    CanvasSubmit(NodeId, CanvasSubmit<'a>),
    Font(FontMutation),
}

impl DocumentEngine for StaticDocument<'_> {
    fn flush(&mut self, batch: DecodedBatch<'_>) -> Result<FlushReport, EngineError> {
        let mutations = self.resource_mutations(&batch)?;
        let report =
            self.document
                .apply_decoded(batch)
                .map_err(|error| EngineError::InvalidBatch {
                    record: None,
                    reason: error.to_string(),
                })?;
        // A batch that only touched detached nodes, or reverted its own
        // writes, leaves style and layout as they were. Font faces change
        // the engine's fonts rather than the mirror.
        let rendered = self.document.batch_rendered();
        let focused = self.document.focused();
        let focused_host = focused.filter(|&node| {
            self.document
                .document_selection()
                .is_some_and(|s| s.host == Some(node))
        });
        let mut restart_blink = false;
        for record in batch.records {
            let owner = NodeId::from_raw(record.a);
            let edit = matches!(
                record.op,
                Opcode::SetValue | Opcode::SetSelection | Opcode::SetPreedit
            );
            restart_blink |= match record.op {
                // Multiple moves before a single frame can end where they began.
                Opcode::SetSelection | Opcode::Focus => focused == Some(owner),
                Opcode::DocumentSelection => focused_host.is_some(),
                Opcode::SetValue | Opcode::SetPreedit => rendered && focused == Some(owner),
                Opcode::SetText | Opcode::Insert | Opcode::Remove if rendered && !restart_blink => {
                    focused_host.is_some_and(|host| {
                        std::iter::successors(Some(owner), |&n| self.document.flat_parent(n))
                            .any(|n| n == host)
                    })
                }
                _ => false,
            };
            let textarea = edit && self.document.html_element(owner) == Some("textarea");
            if textarea {
                self.edited_textareas.insert(owner);
            } else if record.op == Opcode::Listeners && owner.is_none() {
                // Hit regions combine the window's listeners with the target's.
                self.repaint = true;
            } else if record.op == Opcode::FontFace {
                self.changed = true;
                self.cascade_dirty = true;
            } else if rendered && !matches!(record.op, Opcode::CanvasSubmit | Opcode::DefineAtom) {
                // A canvas's drawing reaches paint as a resource update, and
                // an atom only names later records. Neither changes style or
                // layout, so a page that redraws a canvas every frame does
                // not restyle and lay out every frame.
                self.changed |= record.op != Opcode::ScrollTo;
                self.cascade_dirty |= !matches!(
                    record.op,
                    Opcode::ScrollTo
                        | Opcode::SetSelection
                        | Opcode::SetPreedit
                        | Opcode::DocumentSelection
                );
            }
            match record.op {
                Opcode::SetSelection if record.flags & SELECTION_KEEP_SCROLL != 0 => {
                    // The caret was elsewhere when the focus came.
                    if self.reveal_caret.get(&owner) == Some(&true) {
                        self.reveal_caret.remove(&owner);
                    }
                }
                Opcode::SetSelection | Opcode::SetPreedit => {
                    self.reveal_caret.insert(owner, false);
                }
                Opcode::Focus if record.b & (FOCUS_BLUR | FOCUS_PREVENT_SCROLL) == 0 => {
                    self.reveal_caret.insert(owner, true);
                }
                _ => {}
            }
        }
        if restart_blink {
            self.caret_edit_revision = self.caret_edit_revision.wrapping_add(1);
            if let Some(caret) = &mut self.snapshot.caret {
                caret.edit_revision = self.caret_edit_revision;
                self.repaint = true;
            }
        }
        let moves = |record: &Record| matches!(record.op, Opcode::Insert | Opcode::Remove);
        let moves_paths = |record: &Record| {
            matches!(
                record.op,
                Opcode::Insert
                    | Opcode::Remove
                    | Opcode::Release
                    | Opcode::Listeners
                    | Opcode::AttachShadow
                    | Opcode::AssignSlot
            )
        };
        let paths = &mut self.snapshot.nodes.event_paths;
        if paths.is_none() || batch.records.iter().any(moves_paths) {
            *paths = Some(next_generation());
        }
        if self.scroll.remembers() {
            let records = batch.records.iter();
            let moved = records.filter(|record| moves(record));
            let moved: FxHashSet<_> = moved.map(|record| NodeId::from_raw(record.b)).collect();
            if !moved.is_empty() {
                self.scroll.start_over(&self.document, &moved);
            }
        }
        self.start_image_sources();
        self.publish_resources(mutations)?;
        // A canvas can be drawn, sampled and released in one journal batch.
        for &owner in &report.released {
            self.uploads.release_canvas(owner)?;
            self.scroll.forget(owner);
            self.observers.forget(owner);
        }
        Ok(report)
    }

    fn update_layout(&mut self, input: &FrameInput<'_>) -> Result<(), EngineError> {
        self.start_image_sources();
        self.collect_fonts();
        if self.image_loads.complete(self.layout.images_mut()) {
            self.layout.invalidate();
            self.changed = true;
        }
        let (origin, animated) = self.advance_animation_time(input);
        let viewport = input.tick.viewport;
        let layout_input = (viewport, input.media);
        // Typing in a textarea changes neither styles nor the area's size.
        let only_fields = !animated && !self.changed && self.layout_input == Some(layout_input);
        if only_fields && self.edited_textareas.is_empty() {
            // A scroll alone keeps the generation, so a painter moves the
            // scroll nodes of what it built instead of building again.
            let scrolled = self.apply_scroll_commands(input, false)?;
            if scrolled {
                self.snapshot.scroll_revision = self.snapshot.scroll_revision.wrapping_add(1);
                self.follow_scrolled_anchors(input, origin)?;
            }
            if scrolled || self.uploads.is_enlarging() {
                // Scaled text can have come near the screen.
                self.repaint |=
                    self.publish_resources_of(&Default::default(), &[], viewport.scale)?;
            }
            if std::mem::take(&mut self.repaint) {
                self.snapshot.generation = next_generation();
            }
            return Ok(());
        }
        self.svg_maps.clear();
        let media = viewport_media(&viewport, &input.media);
        let style_start = self.measure_timings.then(Instant::now);
        self.document
            .follow_containers(self.document.has_containers());
        if !self.cascade_dirty && !animated && self.layout_input == Some(layout_input) {
            // Only the selection, the focus or a field's value changed.
        } else if animated && !self.changed && self.layout_input == Some(layout_input) {
            self.cascade.sample_animations(&mut self.document);
        } else {
            self.cascade.set_preferences(&input.media);
            self.cascade
                .update(&mut self.document, media)
                .map_err(|error| EngineError::Resource(error.to_string()))?;
        }
        self.cascade_dirty = false;
        self.restyle_for_font_metrics()?;
        self.layout.scrollbar_theme = input.media.scrollbars.theme;
        self.resolve_viewport_units();
        let mut changes = self.document.take_layout_changes();
        self.start_fonts(&changes)?;
        let layout_start = self.measure_timings.then(Instant::now);
        // The user can have scrolled what the last layout made.
        self.scroll
            .apply_compositor(&mut self.snapshot, input.scroll.offsets);
        let anchors = self.complete(|engine| {
            engine.scroll.choose_anchors(&Anchoring {
                geometry: engine.geometry(),
                anonymous: &engine.layout.out.anonymous,
                edits: &Edits::new(&changes),
            })
        })?;
        self.scroll.hold(anchors);
        self.layout.fonts.outline_scale = viewport.scale as f32;
        // A window of another size keeps its boxes and lays them out again.
        let keep = !self.full_layout
            && self
                .layout_input
                .is_some_and(|(old, media)| old.scale == viewport.scale && media == input.media);
        self.lay_out(viewport.css, &changes, keep);
        self.settle_containers(viewport, &mut changes)?;
        let edits = Edits::new(&changes);
        if let (Some(style_start), Some(layout_start)) = (style_start, layout_start) {
            eprintln!(
                "vellium-engine frame={} style_us={} layout_us={} fragments={}",
                input.tick.sequence,
                (layout_start - style_start).as_micros(),
                layout_start.elapsed().as_micros(),
                self.snapshot.nodes.len()
            );
        }
        let images = self.layout.images_mut();
        self.image_loads.fetch(images, self.cascade.resources());
        self.layout_input = Some(layout_input);
        self.publish_fragments(input, origin, &edits)?;
        self.follow_scrolled_anchors(input, origin)?;
        if let Some(caret) = &mut self.snapshot.caret {
            caret.edit_revision = self.caret_edit_revision;
        }
        if let Some(cache) = &mut self.accessibility
            && !only_fields
        {
            cache.semantics.pending = true;
        }
        self.changed = false;
        self.edited_textareas.clear();
        self.snapshot.generation = next_generation();
        self.repaint = false;
        Ok(())
    }

    fn snapshot(&self) -> (&FragmentTree, &dyn MirrorRead) {
        (&self.snapshot, &self.document)
    }

    fn has_late_fragments(&self) -> bool {
        !self.layout.out.late.is_empty()
    }

    fn has_idle_work(&self) -> bool {
        self.has_late_fragments() || !self.layout.leftovers.is_empty() || self.document.has_gone()
    }

    fn make_late_fragments(&mut self, groups: Option<&[FragmentId]>) -> Result<(), EngineError> {
        self.make(Wanted {
            all: groups.is_none(),
            groups: groups.unwrap_or_default().to_vec(),
            ..Default::default()
        })?;
        Ok(())
    }

    fn do_idle_work(&mut self) -> Result<bool, EngineError> {
        // An update can come before all of it is free.
        if !self.layout.leftovers.is_empty() {
            self.layout.leftovers.free_part();
            return Ok(self.has_idle_work());
        }
        if self.document.has_gone() {
            self.document.free_gone(NODES_AT_ONCE);
            return Ok(self.has_idle_work());
        }
        let is_done = !self.changed && !self.cascade_dirty && !self.layout.outdated;
        let Some(first) = self.layout.out.late.first().filter(|_| is_done) else {
            return Ok(false);
        };
        self.make_late_fragments(Some(&[first]))?;
        Ok(self.has_idle_work())
    }

    fn scroll_offsets(&self) -> Vec<ScrollerOffset> {
        self.scroll.offsets(&self.snapshot)
    }

    fn take_scroll_changes(&mut self) -> bool {
        self.scroll.take_changes()
    }

    fn set_document_fallback_base(&mut self, url: &str) -> bool {
        let launch = self.cascade.resources().document_url;
        if self.fallback_base.as_ref().unwrap_or(launch).as_str() != url {
            self.fallback_base = Url::parse(url).ok().filter(|base| base != launch);
            let active = self.accessibility.is_some();
            self.clear_accessibility_cache();
            return active;
        }
        false
    }

    fn accessibility_document(
        &mut self,
        id: vellium_types::DocumentId,
        ids: &mut vellium_types::a11y::A11yNodeIds,
    ) -> Result<vellium_types::a11y::AccessibleDocument, EngineError> {
        self.make_late_fragments(None)?;
        let (mut tree, ..) = self.build_accessibility(id, ids, None, &mut Default::default())?;
        tree.nodes.sort_unstable_by_key(|p| p.0);
        Ok(tree)
    }

    fn clear_accessibility_cache(&mut self) {
        self.document.set_accessibility_tracking(false);
        self.layout.out.flows.follow(false);
        self.accessibility = None;
    }
    fn accessibility_dirty(&self) -> bool {
        self.accessibility
            .as_ref()
            .is_none_or(|c| c.semantics.pending)
            || self
                .document
                .accessibility_changes()
                .is_some_and(|c| c.pending)
    }
    fn project_accessibility(
        &mut self,
        id: vellium_types::DocumentId,
        ids: &mut vellium_types::a11y::A11yNodeIds,
        plane: vellium_types::a11y::accesskit::Affine,
    ) -> Result<vellium_types::a11y::AccessibleDocument, EngineError> {
        self.make_late_fragments(None)?;
        self.document.set_accessibility_tracking(true);
        self.layout.out.flows.follow(true);
        let mut cache = self.accessibility.take().unwrap_or_default();
        cache.semantics.measure_timings = self.measure_timings;
        let changes = self
            .document
            .take_accessibility_changes()
            .unwrap_or_default();
        cache.semantics.apply_changes(changes);
        let mut stages = crate::accessibility::Stages::new(self.measure_timings);
        let (mut tree, placement, attached) =
            self.build_accessibility(id, ids, Some(&mut cache.semantics), &mut stages)?;
        let geometry = self.geometry();
        cache
            .view
            .project(&mut tree, plane, &placement.places(&geometry), |node| {
                placement.space(ids, node)
            });
        stages.end("view");
        cache.projection = Some(crate::accessibility::Projection::new(
            id,
            &tree,
            placement,
            attached,
            ids,
            &geometry,
            &self.layout,
        ));
        tree.nodes.sort_unstable_by_key(|p| p.0);
        stages.end("keep");
        stages.print("projection", tree.nodes.len());
        self.accessibility = Some(cache);
        Ok(tree)
    }

    fn accessibility_patch(
        &mut self,
        ids: &mut vellium_types::a11y::A11yNodeIds,
    ) -> Result<Option<vellium_types::a11y::A11yPatch>, EngineError> {
        let Some(mut cache) = self.accessibility.take() else {
            return Ok(None);
        };
        let changes = self
            .document
            .take_accessibility_changes()
            .unwrap_or_default();
        cache.semantics.apply_changes(changes);
        let touched = self.layout.out.flows.take_touched();
        let mut stages = crate::accessibility::Stages::new(self.measure_timings);
        let base = self
            .fallback_base
            .as_ref()
            .unwrap_or(self.cascade.resources().document_url);
        if let Some(mut projection) = cache.projection.take()
            && projection.knows_changes(&self.snapshot)
            && let Some(edited) =
                cache
                    .semantics
                    .edited(&self.document, projection.document(), ids, base)?
        {
            stages.end("semantics");
            let patch = projection.patch(
                &mut cache.view,
                &cache.semantics,
                edited,
                touched,
                ids,
                &self.geometry(),
                &self.layout,
                &mut stages,
            )?;
            if let Some(patch) = patch {
                stages.print("patch", patch.nodes.len() + patch.bounds.len());
                cache.semantics.settle(&self.document);
                cache.projection = Some(projection);
                self.accessibility = Some(cache);
                return Ok(Some(patch));
            }
        }
        self.accessibility = Some(cache);
        Ok(None)
    }

    fn embedded_viewport(&self, owner: NodeId) -> Option<Rect> {
        self.geometry()
            .boxes(owner)
            .find_map(|f| f.embedded_viewport())
    }

    fn resize_entries(&mut self, deeper_than: u32) -> ResizeDelivery {
        let observed = self.observers.resize.iter();
        self.make_boxes_of(observed.map(|observed| observed.target).collect());
        let geometry = Geometry {
            document: &self.document,
            tree: &self.snapshot,
            index: &self.boxes,
        };
        let scale = self
            .layout_input
            .map_or(1.0, |(viewport, _)| viewport.scale);
        let parts = &self.layout.out.table_parts;
        self.observers
            .resize_entries(&geometry, scale, deeper_than, |owner| {
                part_fragment(parts, owner)
            })
    }

    fn intersection_embedding(&self, owner: NodeId) -> Option<IntersectionEmbedding> {
        Some(crate::observers::embedding(&self.geometry(), owner))
    }
    fn observes_outer_viewport(&self) -> bool {
        self.observers
            .intersection
            .iter()
            .any(|obs| obs.options.root.is_none())
    }
    fn intersection_entries(&mut self, now: Instant) -> Vec<IntersectionEntry> {
        self.embedded_intersections(self.time_origin.unwrap_or(now), now, &[])
    }
    fn embedded_intersections(
        &mut self,
        time_origin: Instant,
        now: Instant,
        ancestors: &[IntersectionEmbedding],
    ) -> Vec<IntersectionEntry> {
        let observed = self.observers.intersection.iter();
        let nodes = observed
            .flat_map(|observed| observed.options.root.into_iter().chain([observed.target]));
        self.make_boxes_of(nodes.collect());
        let geometry = Geometry {
            document: &self.document,
            tree: &self.snapshot,
            index: &self.boxes,
        };
        let parts = &self.layout.out.table_parts;
        self.observers
            .intersection_entries(&geometry, time_origin, now, ancestors, |owner| {
                part_fragment(parts, owner)
            })
    }

    fn observe_resize(&mut self, observer: u32, target: NodeId, kind: ResizeBox) {
        self.observers.observe_resize(observer, target, kind);
    }

    fn unobserve_resize(&mut self, observer: u32, target: NodeId) {
        self.observers
            .resize
            .retain(|r| r.observer != observer || r.target != target);
    }

    fn disconnect_resize(&mut self, observer: u32) {
        self.observers.resize.retain(|r| r.observer != observer);
    }

    fn observe_intersection(
        &mut self,
        observer: u32,
        target: NodeId,
        options: IntersectionOptions,
    ) {
        self.observers
            .observe_intersection(observer, target, options);
    }

    fn unobserve_intersection(&mut self, observer: u32, target: NodeId) {
        self.observers
            .intersection
            .retain(|r| r.observer != observer || r.target != target);
    }

    fn disconnect_intersection(&mut self, observer: u32) {
        self.observers
            .intersection
            .retain(|r| r.observer != observer);
    }

    fn auto_cursor(&mut self, hit: NodeId, point: Point) -> Cursor {
        // What the painter knows as one box can be an SVG.
        let inside = self.svg_hits(hit, point).first().copied();
        let flows = &self.layout.out.flows;
        let cursor = flows.auto_cursor(&self.geometry(), inside.unwrap_or(hit), point);
        self.boxes.missing.take();
        cursor
    }

    fn query(
        &mut self,
        input: &FrameInput<'_>,
        query: Query<'_>,
    ) -> Result<QueryValue, EngineError> {
        let node = match query {
            Query::BoundingRect(id)
            | Query::ClientRects(id)
            | Query::Scrollport(id)
            | Query::ScrollProgress { document: id, .. }
            | Query::BoxMetrics(id)
            | Query::Transform(id)
            | Query::SvgHits(id, _)
            | Query::SvgBBox(id)
            | Query::SvgLength(id)
            | Query::SvgPointAt(id, _)
            | Query::SvgComputedTextLength(id)
            | Query::SvgCharacters(id)
            | Query::SvgCovers { shape: id, .. }
            | Query::FocusScroll(id)
            | Query::CaretRect(id, _)
            | Query::ResizeGrip(id, _)
            | Query::CaretInField(id, _) => id,
            Query::ComputedStyle { node, .. } | Query::TextRects { node, .. } => node,
            Query::Selector { scope, .. } => scope,
            Query::SelectionText { anchor, .. } => anchor.0,
            Query::CaretMove(_) => self.document.root(),
            Query::RevealCaret { host, .. } => host,
            Query::CaretAtHit { hit, .. } | Query::SelectionAtHit { hit, .. } => hit,
            // The document-thread bridge owns FramePainter, and handles these
            // queries against the fresh snapshot without reversing the
            // engine-to-paint seam. It asks for CaretAtHit with the hit element.
            Query::ElementFromPoint(_) | Query::ElementsFromPoint(_) | Query::CaretFromPoint(_) => {
                return Err(EngineError::Unsupported("hit test without a frame painter"));
            }
            Query::SheetRules(id)
            | Query::SheetLoaded(id)
            | Query::CssAnimations(id)
            | Query::TimelineAnimations(id)
            | Query::LayoutMoment(id)
            | Query::Length { document: id, .. } => id,
            Query::Animate { target, .. } | Query::CommitStyles { target, .. } => target,
            Query::SetHighlights { document, .. } => document,
        };
        if !self.document.contains(node) {
            return Err(EngineError::MissingNode(node));
        }
        if let Query::SheetRules(id) = query {
            self.restyle_before_read()?;
            return Ok(QueryValue::Strings(
                self.cascade.sheet_rules(&self.document, id),
            ));
        }
        if let Query::SheetLoaded(id) = query {
            self.restyle_before_read()?;
            return Ok(QueryValue::Bool(self.cascade.has_sheet(id)));
        }
        if let Query::Animate { target, command } = query {
            crate::script_animations::apply(&mut self.document, &self.cascade, target, command)?;
            self.changed = true;
            self.cascade_dirty = true;
            return Ok(QueryValue::Void);
        }
        if let Query::CommitStyles { target, id } = query {
            self.update_computed_style(input)?;
            let values = crate::script_animations::committed(&self.document, target, id);
            return Ok(QueryValue::String(values));
        }
        if let Query::SetHighlights { ranges, .. } = query {
            self.document.highlights = crate::highlights::parse(ranges)?;
            self.changed = true;
            return Ok(QueryValue::Void);
        }
        if let Query::CssAnimations(_) = query {
            self.update_computed_style(input)?;
            let running = crate::script_animations::running(&self.document, &self.cascade);
            return Ok(QueryValue::String(running));
        }
        if let Query::TimelineAnimations(_) = query {
            self.update_computed_style(input)?;
            let changed = crate::script_animations::on_timelines(&mut self.document);
            return Ok(QueryValue::String(changed));
        }
        if let Query::Length { css, whole, .. } = query {
            let length = self.cascade.length(&self.document, css, whole);
            return Ok(QueryValue::Number(length.unwrap_or_default().into()));
        }
        if let Query::Selector { selector, mode, .. } = query {
            self.restyle_before_read()?;
            // A batch that only changed detached elements skips the restyle
            // that would cache their ids and classes.
            self.document.refresh_selectors();
            return self.document.select(
                node,
                selector,
                mode,
                &self.cascade.resources().document_url.clone().into(),
            );
        }
        if let Query::LayoutMoment(_) = query {
            self.update_layout(input)?;
            let mut offsets = rustc_hash::FxHasher::default();
            for (owner, by) in self.scroll.scrolled() {
                (owner, by.x.to_bits(), by.y.to_bits()).hash(&mut offsets);
            }
            // A number holds 53 bits.
            let layout = f64::from(self.layout_revision % (1 << 21));
            let offsets = f64::from((offsets.finish() >> 32) as u32);
            return Ok(QueryValue::Number(layout * 4_294_967_296.0 + offsets));
        }
        let style_only = matches!(query, Query::ComputedStyle { property, .. }
            if !query::needs_used_value(property));
        if style_only {
            self.update_computed_style(input)?;
        } else {
            self.update_layout(input)?;
        }
        self.boxes.missing.take();
        let value = match query {
            Query::BoundingRect(_) | Query::ClientRects(_) => {
                let svg = (self.geometry().boxes(node).next().is_none()
                    && crate::svg::element_name(&self.document, node).is_some())
                .then(|| self.svg_bounds(node))
                .flatten();
                let is_break = self.document.html_element(node) == Some("br");
                let strut = is_break.then(|| self.strut_around(node));
                let geometry = self.geometry();
                let rects: Vec<_> = if let Some((_, rect, root)) = svg {
                    geometry
                        .boxes(root)
                        .next()
                        .map(|f| geometry.client_rect(f, rect))
                        .into_iter()
                        .collect()
                } else if let Some(&(table, rect)) = self.layout.out.table_parts.get(&node) {
                    vec![geometry.client_rect(&self.snapshot.nodes[&table], rect)]
                } else if let Some(strut) = strut {
                    self.layout
                        .out
                        .flows
                        .break_rect(node, strut)
                        .map(|(fragment, rect)| self.content_client_rect(fragment, rect))
                        .into_iter()
                        .collect()
                } else {
                    let areas = geometry.areas(node).into_iter();
                    areas
                        .map(|(f, area)| geometry.client_rect(f, area))
                        .collect()
                };
                match query {
                    Query::BoundingRect(_) => QueryValue::Rect(query::bounding(rects.into_iter())),
                    _ => QueryValue::Rects(rects),
                }
            }
            Query::Scrollport(_) => {
                let geometry = self.geometry();
                let fragment = if node == self.document.root() {
                    Some(geometry.viewport())
                } else {
                    geometry.boxes(node).next()
                };
                fragment
                    .and_then(|f| {
                        f.scroll
                            .as_deref()
                            .filter(|s| s.scroll_x || s.scroll_y)
                            .map(|s| geometry.client_rect(f, s.scrollport))
                    })
                    .map_or(QueryValue::Void, QueryValue::Rect)
            }
            Query::ScrollProgress { asked, .. } => {
                let answers = asked.iter().map(|&request| self.scroll_progress(request));
                QueryValue::ScrollProgress(answers.collect())
            }
            Query::BoxMetrics(_) => {
                let part = self.part_fragment(node).map(|mut part| {
                    let (around, rect) = (part.id, part.border_box);
                    part.scrollable_overflow = self.geometry().part_overflow(node, around, rect);
                    part
                });
                QueryValue::BoxMetrics(self.geometry().box_metrics(node, part.as_ref()))
            }
            Query::ComputedStyle {
                pseudo, property, ..
            } => QueryValue::String(query::computed_style(
                &self.document,
                &self.cascade,
                (
                    (!style_only).then(|| self.geometry()).as_ref(),
                    self.part_fragment(node).filter(|_| !style_only).as_ref(),
                    pseudo
                        .is_none()
                        .then(|| self.layout.anchored_insets(node))
                        .flatten(),
                ),
                node,
                pseudo,
                property,
            )),
            Query::Transform(_) => {
                let css = self.document.computed_style(node);
                let used = css
                    .zip(self.geometry().boxes(node).next())
                    .and_then(|(css, part)| query::used_transform(&css, part, |n| n.to_string()));
                QueryValue::String(used.unwrap_or_else(|| "none".into()))
            }
            Query::SvgHits(_, point) => QueryValue::Nodes(self.svg_hits(node, point)),
            Query::SvgBBox(_) => QueryValue::Rect(
                self.svg_bounds(node)
                    .map_or(Rect::default(), |(local, _, _)| local),
            ),
            Query::SvgLength(_) => {
                let map = self.svg_map(node);
                QueryValue::Number(map.map_or(0.0, |(_, _, map)| map.length(node)))
            }
            Query::SvgPointAt(_, length) => {
                let map = self.svg_map(node);
                let point = map.and_then(|(_, _, map)| map.point_at(node, length));
                let point = point.unwrap_or_default();
                QueryValue::Rect(Rect::new(point.x, point.y, 0.0, 0.0))
            }
            Query::SvgCovers {
                point, is_stroke, ..
            } => {
                let css = self.document.computed_style(node);
                let map = self.svg_map(node).map(|(_, _, map)| map);
                QueryValue::Bool(
                    css.zip(map)
                        .is_some_and(|(css, map)| map.covers(node, &css, point, is_stroke)),
                )
            }
            Query::SvgComputedTextLength(_) => {
                let runs = crate::svg_text::runs(self.svg_sources(), node);
                let own = crate::svg_text::within(&self.document, &runs, node);
                QueryValue::Number(own.map(|run| run.length).sum())
            }
            Query::SvgCharacters(_) => {
                let runs = crate::svg_text::runs(self.svg_sources(), node);
                let own = crate::svg_text::within(&self.document, &runs, node);
                let fonts = &mut self.layout.fonts;
                let each = own.flat_map(|run| run.characters(fonts, &self.document));
                QueryValue::Numbers(each.flatten().collect())
            }
            Query::FocusScroll(_) => QueryValue::Void,
            Query::RevealCaret { host, focus } => {
                let changed = self.reveal_document_caret(host, focus);
                if changed {
                    if let Some(cache) = &mut self.accessibility {
                        cache.semantics.pending = true;
                    }
                    self.snapshot.ime_area = self.ime_area();
                    self.snapshot.generation = next_generation();
                }
                QueryValue::Bool(changed)
            }
            Query::CaretMove(request)
                if let Some(field) = self.layout.out.editing.get(&request.from.node) =>
            {
                QueryValue::CaretMove(field.move_caret(request.from.node, request))
            }
            Query::CaretMove(request) => {
                let geometry = Geometry {
                    document: &self.document,
                    tree: &self.snapshot,
                    index: &self.boxes,
                };
                QueryValue::CaretMove(self.layout.out.flows.move_caret(
                    &geometry,
                    self.editing_platform,
                    request,
                    self.full_layout,
                ))
            }
            Query::SelectionText { anchor, focus } => {
                QueryValue::String(self.layout.selection_text(&self.document, anchor, focus))
            }
            Query::CaretRect(_, offset) => {
                let rect = if let Some(field) = self.layout.out.editing.get(&node) {
                    self.field_client_rect(field, field.caret(offset))
                } else if self
                    .document
                    .document_selection()
                    .is_some_and(|sel| sel.focus == (node, offset))
                    && let Some((fragment, rect)) = self.layout.out.document_caret
                {
                    self.content_client_rect(fragment, rect)
                } else {
                    let caret = self.layout.inline_caret(
                        &self.document,
                        (node, offset),
                        crate::Affinity::Downstream,
                    );
                    if caret.is_none() && self.make_missing()? {
                        return self.query(input, query);
                    }
                    let (fragment, rect) =
                        caret.ok_or(EngineError::Unsupported("caret geometry for this node"))?;
                    self.content_client_rect(fragment, rect)
                };
                QueryValue::Rect(rect)
            }
            Query::ResizeGrip(_, point) => {
                QueryValue::String(self.geometry().resize_grip(node, point).unwrap_or_default())
            }
            Query::CaretInField(_, point) => {
                let field = self
                    .layout
                    .out
                    .editing
                    .get(&node)
                    .ok_or(EngineError::Unsupported("text position for this node"))?;
                let fragment = &self.snapshot.nodes[&field.fragment];
                let point = self
                    .geometry()
                    .document_point(fragment, point)
                    .ok_or(EngineError::Unsupported("non-invertible text geometry"))?;
                let scroll = fragment
                    .scroll
                    .as_deref()
                    .map_or(Point::default(), |frame| frame.offset);
                let point = Point {
                    x: point.x + scroll.x,
                    y: point.y + scroll.y,
                };
                let caret = field.caret_at(point, self.editing_platform);
                let caret = crate::editing::position(node, caret);
                QueryValue::HitSelection(Some(vellium_types::engine::HitSelection {
                    start: caret,
                    end: caret,
                }))
            }
            Query::TextRects {
                start_utf16,
                end_utf16,
                ..
            } => {
                let rects = if self.document.is_text(node) {
                    self.layout
                        .out
                        .flows
                        .text_rects(node, start_utf16, end_utf16)
                } else {
                    Vec::new()
                };
                QueryValue::Rects(
                    rects
                        .into_iter()
                        .map(|(fragment, rect)| self.content_client_rect(fragment, rect))
                        .collect(),
                )
            }
            Query::SelectionAtHit {
                point,
                unit,
                anchor,
                ..
            } => QueryValue::HitSelection(self.selection_at_hit(node, point, unit, anchor)),
            Query::CaretAtHit { point, .. } => QueryValue::Caret(self.layout.out.flows.caret_at(
                &self.geometry(),
                node,
                point,
                self.editing_platform,
            )),
            Query::ElementFromPoint(_)
            | Query::ElementsFromPoint(_)
            | Query::CaretFromPoint(_)
            | Query::Selector { .. }
            | Query::SheetRules(_)
            | Query::SheetLoaded(_)
            | Query::Animate { .. }
            | Query::CssAnimations(_)
            | Query::TimelineAnimations(_)
            | Query::LayoutMoment(_)
            | Query::Length { .. }
            | Query::CommitStyles { .. }
            | Query::SetHighlights { .. } => {
                unreachable!()
            }
        };
        if self.make_missing()? {
            return self.query(input, query);
        }
        Ok(value)
    }

    fn css_supports(&self, condition: &[u16]) -> bool {
        StaticDocument::css_supports(self, condition)
    }

    fn register_property(
        &mut self,
        name: &str,
        syntax: &str,
        inherits: bool,
        initial: Option<&str>,
    ) -> Result<(), RegistrationError> {
        self.cascade
            .register_property(name, syntax, inherits, initial)?;
        self.changed = true;
        self.cascade_dirty = true;
        Ok(())
    }

    fn take_image_events(&mut self) -> Vec<ImageEvent> {
        StaticDocument::take_image_events(self)
    }

    fn specified_value(&self, name: &str, value: &str) -> Option<String> {
        self.cascade.specified_value(&self.document, name, value)
    }

    fn parse_rule(&self, text: &[u16]) -> Option<Vec<u16>> {
        self.cascade.parse_rule(&self.document, text)
    }

    fn imported_rules(&self, url: &str) -> Option<Vec<String>> {
        self.cascade.imported_rules(&self.document, url)
    }

    fn missing_imports(&self, owner: NodeId, nested: bool) -> Vec<String> {
        self.cascade.missing_imports(owner, nested)
    }

    fn add_import(&mut self, url: &str, css: String) {
        self.cascade.add_import(url, css);
        self.document.read_sheets_again();
        self.changed = true;
        self.cascade_dirty = true;
    }

    fn set_time_origin(&mut self, origin: Instant) {
        self.time_origin = Some(origin);
    }

    fn has_running_animations(&self) -> bool {
        self.document.has_running_animations()
    }

    fn take_timeline_changes(&mut self) -> bool {
        let moved = self.measured_layout != self.layout_revision && self.document.uses_timelines();
        self.measured_layout = self.layout_revision;
        moved || self.document.has_changed_timelines()
    }

    fn take_animation_events(&mut self) -> Vec<AnimationEvent> {
        self.document.take_animation_events()
    }

    fn set_media_state(&mut self, viewport: &Viewport, media: &MediaState) {
        let device_changed = self
            .cascade
            .set_media(&self.document, viewport_media(viewport, media));
        let preferences_changed = self.cascade.set_preferences(media);
        let theme_changed = self.layout.scrollbar_theme != media.scrollbars.theme;
        self.layout.scrollbar_theme = media.scrollbars.theme;
        if device_changed || preferences_changed || theme_changed {
            self.changed = true;
            self.cascade_dirty = true;
        }
    }

    fn evaluate_media(&self, query: &[u16]) -> (Vec<u16>, bool) {
        self.cascade.evaluate_media(query)
    }

    fn parse_fragment(
        &self,
        context: FragmentContext<'_>,
        html: &[u16],
    ) -> Result<Vec<ParsedNode>, EngineError> {
        crate::html_fragment::parse(&self.document, context, html, self.measure_timings)
    }

    fn parse_and_keep(
        &mut self,
        context: FragmentContext<'_>,
        html: &[u16],
        plain: &PlainNames,
    ) -> Result<KeptFragment, EngineError> {
        let (fragment, kept) = crate::html_fragment::parse_and_keep(
            &self.document,
            context,
            html,
            plain,
            self.measure_timings,
        )?;
        self.kept = kept;
        Ok(fragment)
    }

    fn create_kept(&mut self, ids: &[NodeId], atoms: &[u32]) -> Result<(), EngineError> {
        let kept = self
            .kept
            .take()
            .ok_or(EngineError::Unsupported("no nodes were kept"))?;
        let (nodes, atoms) = kept.nodes(atoms);
        self.document
            .create_plain(nodes, ids, &atoms)
            .map_err(|error| EngineError::InvalidBatch {
                record: None,
                reason: error.to_string(),
            })
    }

    fn parse_html_document(&self, html: &[u16]) -> Result<ParsedDocument, EngineError> {
        crate::html_fragment::parse_document(html, self.measure_timings)
    }

    fn build_detached(
        &mut self,
        root: NodeId,
        quirks: vellium_types::pack::QuirksMode,
        is_html: bool,
        batches: &[DecodedBatch<'_>],
    ) -> Result<u32, EngineError> {
        let quirks = match quirks {
            vellium_types::pack::QuirksMode::Standards => style::context::QuirksMode::NoQuirks,
            vellium_types::pack::QuirksMode::LimitedQuirks => {
                style::context::QuirksMode::LimitedQuirks
            }
            vellium_types::pack::QuirksMode::Quirks => style::context::QuirksMode::Quirks,
        };
        let to_engine_error = |error: vellium_mirror::ReplayError| EngineError::InvalidBatch {
            record: None,
            reason: error.to_string(),
        };
        let mut document =
            Document::new_with_mode(root, quirks, is_html).map_err(to_engine_error)?;
        for &batch in batches {
            document.apply_decoded(batch).map_err(to_engine_error)?;
        }
        document.refresh_selectors();
        while self.next_detached == 0 || self.detached.contains_key(&self.next_detached) {
            self.next_detached = self.next_detached.wrapping_add(1);
        }
        let handle = self.next_detached;
        self.next_detached = handle.wrapping_add(1);
        self.detached.insert(handle, document);
        Ok(handle)
    }

    fn select_detached(
        &self,
        handle: u32,
        scope: NodeId,
        selector: &str,
        mode: SelectMode,
    ) -> Result<QueryValue, EngineError> {
        let document = self
            .detached
            .get(&handle)
            .ok_or(EngineError::Unsupported("freed detached document"))?;
        document.select(
            scope,
            selector,
            mode,
            &self.cascade.resources().document_url.clone().into(),
        )
    }

    fn drop_detached(&mut self, handle: u32) {
        self.detached.remove(&handle);
    }

    fn measure_text(&mut self, request: MeasureText<'_>) -> Result<TextMetrics, EngineError> {
        self.restyle_before_read()?;
        self.collect_fonts();
        self.layout.sync_fonts(&self.document, &self.cascade);
        let font = self
            .cascade
            .canvas_font(
                &self.document,
                request.font_environment,
                request.font_css,
                request.letter_spacing,
            )
            .or_else(|| {
                self.cascade.canvas_font(
                    &self.document,
                    request.font_environment,
                    "10px sans-serif",
                    request.letter_spacing,
                )
            })
            .expect("default Canvas font parses");
        self.font_loads
            .start_matching(&font, request.text, self.cascade.resources())?;
        Ok(self.layout.fonts.measure_canvas(request, &font))
    }

    fn parse_color(&self, canvas: NodeId, text: &[u16]) -> Option<[u8; 4]> {
        StaticDocument::parse_color(self, canvas, text)
    }

    fn parse_canvas_font(&self, canvas: NodeId, css: &[u16]) -> Option<Vec<u16>> {
        StaticDocument::parse_canvas_font(self, canvas, css)
    }

    fn parse_letter_spacing(&self, css: &[u16]) -> Option<Vec<u16>> {
        self.cascade.canvas_letter_spacing(css)
    }

    fn validate_filter(&self, text: &[u16]) -> bool {
        StaticDocument::validate_filter(self, text)
    }

    fn font_load(&mut self, face: FaceId) -> Result<(), EngineError> {
        self.font_loads.start(face, self.cascade.resources())
    }

    fn take_font_load_starts(&mut self) -> Vec<FaceId> {
        self.font_loads.drain_starts()
    }

    fn take_font_completions(&mut self) -> Vec<FontCompletion> {
        StaticDocument::take_font_completions(self)
    }

    fn match_font_faces(&self, font: &[u16], text: &[u16]) -> Result<Vec<FaceId>, EngineError> {
        let font = String::from_utf16_lossy(font);
        let font = self
            .cascade
            .canvas_font(&self.document, None, &font, "")
            .ok_or_else(|| EngineError::Resource("invalid CSS font shorthand".into()))?;
        Ok(self.font_loads.matches(&font, text))
    }

    fn resend_resources(&mut self) -> Result<Vec<NodeId>, EngineError> {
        let document = &self.document;
        let canvases = self
            .uploads
            .restart(|canvas| document.canvas_bitmap_size(canvas))?;
        self.layout.images.restart();
        self.image_loads
            .renew(&self.layout.images, self.cascade.resources());
        self.resend = true;
        self.changed = true;
        self.layout.invalidate();
        Ok(canvases)
    }

    fn drag_image_fallback(
        &mut self,
        target: vellium_types::DocumentNode,
    ) -> Option<vellium_types::render::DragImageFallback> {
        use vellium_assets::ElementImage;
        use vellium_types::{Size, render::DragImageFallback};

        if target.document != self.uploads.document() {
            return None;
        }
        let node = target.node;
        if let Some([width, height]) = self.document.canvas_bitmap_size(node) {
            return (width > 0 && height > 0).then_some(DragImageFallback::Canvas {
                id: target,
                size: Size {
                    width: width as f32,
                    height: height as f32,
                },
            });
        }
        let src = self.document.image_src(node)?;
        if src.trim().is_empty() {
            return None;
        }
        let url = self.cascade.resources().resolve(src)?;
        let ElementImage::Finished(Some([width, height])) =
            self.layout.images().element_state(&url)?
        else {
            return None;
        };
        if width == 0 || height == 0 {
            return None;
        }
        let key = self.layout.images().decoded_element_key(&url)?;
        self.uploads
            .canvas_images(&mut self.layout.images, self.cascade.resources(), vec![key])
            .ok()?;
        Some(DragImageFallback::Image {
            document: target.document,
            key,
            size: Size {
                width: width as f32,
                height: height as f32,
            },
        })
    }
}

fn viewport_media(viewport: &Viewport, state: &MediaState) -> MediaData {
    let mut media = screen(
        viewport.css.width,
        viewport.css.height,
        viewport.scale as f32,
    );
    media.prefers_color_scheme = match state.color_scheme {
        ColorScheme::Light => PrefersColorScheme::Light,
        ColorScheme::Dark => PrefersColorScheme::Dark,
    };
    media.primary_pointer_capabilities = match state.primary_pointer {
        PointerMedia::None => PointerCapabilities::empty(),
        PointerMedia::Coarse => PointerCapabilities::COARSE,
        PointerMedia::Fine => PointerCapabilities::FINE,
    };
    media
        .primary_pointer_capabilities
        .set(PointerCapabilities::HOVER, state.primary_hover);
    media.all_pointer_capabilities = media.primary_pointer_capabilities;
    if state.any_coarse_pointer {
        media
            .all_pointer_capabilities
            .insert(PointerCapabilities::COARSE);
    }
    if state.any_fine_pointer {
        media
            .all_pointer_capabilities
            .insert(PointerCapabilities::FINE);
    }
    if state.any_hover {
        media
            .all_pointer_capabilities
            .insert(PointerCapabilities::HOVER);
    }
    media
}

/// What the box of a table row or row group without one would be.
fn part_fragment(parts: &crate::table::Parts, owner: NodeId) -> Option<Fragment> {
    let &(around, rect) = parts.get(&owner)?;
    let mut style = PaintValues::default();
    style.stacking.display = DisplayKind::Block;
    Some(crate::fragments::simple_fragment(
        around,
        owner,
        FragmentKind::Box,
        around,
        rect,
        0.0,
        style.into(),
    ))
}
