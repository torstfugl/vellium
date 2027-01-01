// SPDX-License-Identifier: MIT

//! Synchronous document-thread calls from the vellium-dom prelude into the engine.

use std::{cell::RefCell, ptr::NonNull};

use v8::{Local, PinScope, Value};
use vellium_journal::BatchDecoder;
use vellium_types::{
    NodeId, Point, Rect, ScrollOffset,
    engine::{
        self, Direction, DocumentEngine, EngineError, FrameInput, MeasureText, MediaState,
        ParsedName, ParsedNode, ProgressOf, ProgressRequest, Pseudo, Query, QueryValue,
        ScrollProgress, SelectMode,
    },
    fragment::{Cursor, FragmentTree, MirrorRead},
    journal::Opcode,
    render::{DragImageSpec, FrameId, FramePainter, FrameTick},
};

use crate::{
    DocumentShutdown, canvas::Staging, context_slots::ContextSlots, document::DocumentError,
    fragment, scroll::ScrollState,
};

pub(crate) struct Bridge<'engine> {
    pub shutdown: DocumentShutdown,
    pub engine: Box<dyn DocumentEngine + 'engine>,
    pub painter: Box<dyn FramePainter + 'engine>,
    pub decoder: BatchDecoder,
    pub input: FrameState,
    pub dirty: bool,
    pub overlay_dirty: bool,
    pub staging: Staging,
    pub scroll_dirty: bool,
    /// Whether the image of a drag follows the pointer.
    pub dragging: bool,
    pub scroll_delivery: Vec<ScrollOffset>,
    pub tap: Option<Tap>,
    pub parsed: fragment::Parsed,
}

/// A journal tap and the instant its frame times count from.
pub(crate) struct Tap {
    pub sink: std::sync::Arc<dyn vellium_journal::JournalTap>,
    pub origin: Option<std::time::Instant>,
}

pub(crate) struct FrameState {
    pub tick: FrameTick,
    pub media: MediaState,
    pub scroll: ScrollState,
}

impl Tap {
    /// Record the frame the engine and painter are about to commit.
    pub fn frame(
        &mut self,
        document: vellium_types::DocumentId,
        tick: &FrameTick,
        input: &FrameState,
        focus: vellium_types::render::FrameFocus,
        embedded: bool,
    ) {
        use vellium_journal::{TapFrame, TapScroll, tap_flags};
        if embedded {
            self.sink.note(tap_flags::EMBEDDED_DOCUMENTS);
        }
        let origin = *self.origin.get_or_insert(tick.vsync);
        let since = |at: std::time::Instant| {
            u64::try_from(at.saturating_duration_since(origin).as_nanos()).unwrap_or(u64::MAX)
        };
        let viewport = tick.viewport;
        let scroll = input.scroll.as_input();
        self.sink.frame(TapFrame {
            document: document.0,
            sequence: tick.sequence,
            vsync_ns: since(tick.vsync),
            present_ns: since(tick.present_at),
            deadline_ns: since(tick.commit_deadline),
            css: [viewport.css.width, viewport.css.height],
            device: viewport.device,
            scale: viewport.scale,
            epoch: viewport.epoch,
            media: input.media.into(),
            scroll_frame: scroll.frame,
            scroll_tick: scroll.tick,
            scroll: scroll.offsets.iter().map(TapScroll::from).collect(),
            active_document: focus.active_document.0,
            window_active: focus.window_active,
        });
    }
}

impl FrameState {
    fn as_input(&self) -> FrameInput<'_> {
        FrameInput {
            tick: self.tick,
            media: self.media,
            scroll: self.scroll.as_input(),
        }
    }
}

/// Asks the painter what is at a point, until the fragments that it needs for
/// that are there.
fn hit_test<T>(
    engine: &mut dyn DocumentEngine,
    painter: &dyn FramePainter,
    test: impl Fn(&dyn FramePainter, &FragmentTree, &dyn MirrorRead) -> T,
) -> Result<T, EngineError> {
    loop {
        let (fragments, mirror) = engine.snapshot();
        let found = test(painter, fragments, mirror);
        let late = painter.take_late();
        if late.is_empty() {
            return Ok(found);
        }
        engine.make_late_fragments(Some(&late))?;
    }
}

impl Bridge<'_> {
    fn hit(&mut self, point: Point) -> Result<Option<NodeId>, DocumentError> {
        let hit = hit_test(
            &mut *self.engine,
            &*self.painter,
            |painter, tree, mirror| painter.hit_test(tree, mirror, point),
        );
        self.shutdown.engine(hit)
    }

    /// What `cursor: auto` is at a point of the last layout, on `target` or what
    /// the painter finds there.
    pub fn auto_cursor(
        &mut self,
        target: Option<NodeId>,
        point: Point,
    ) -> Result<Cursor, DocumentError> {
        if self.dragging {
            return Ok(Cursor::Default);
        }
        let target = match target {
            Some(target) => target,
            None => self.hit(point)?.unwrap_or(NodeId::NONE),
        };
        Ok(self.engine.auto_cursor(target, point))
    }

    /// What the painter knows as one box can be an SVG, whose parts the engine finds.
    fn svg_hits(&mut self, hit: NodeId, point: Point) -> Result<Vec<NodeId>, DocumentError> {
        match self.query(Query::SvgHits(hit, point))? {
            QueryValue::Nodes(nodes) => Ok(nodes),
            _ => Ok(Vec::new()),
        }
    }

    pub fn query(&mut self, query: Query<'_>) -> Result<QueryValue, DocumentError> {
        if let Query::ElementFromPoint(point) = query {
            self.layout()?;
            let hit = self.hit(point)?;
            let inside = hit.map(|hit| self.svg_hits(hit, point)).transpose()?;
            self.shutdown.check()?;
            let inside = inside.and_then(|inside| inside.first().copied());
            return Ok(QueryValue::Node(inside.or(hit)));
        }
        if let Query::ElementsFromPoint(point) = query {
            self.layout()?;
            let hits = hit_test(
                &mut *self.engine,
                &*self.painter,
                |painter, tree, mirror| painter.hit_test_all(tree, mirror, point),
            );
            let hits = self.shutdown.engine(hits)?;
            let mut all = Vec::with_capacity(hits.len());
            for hit in hits {
                all.extend(self.svg_hits(hit, point)?);
                all.push(hit);
            }
            self.shutdown.check()?;
            return Ok(QueryValue::Nodes(all));
        }
        if let Query::CaretFromPoint(point) = query {
            // The painter finds the element under the point and the engine
            // maps the point inside that element's layout. A point inside
            // the viewport that misses every element resolves against the
            // document, as Chromium's does.
            self.layout()?;
            let hit = self.hit(point)?;
            let (fragments, mirror) = self.engine.snapshot();
            let inside = fragments
                .nodes
                .get(&fragments.root)
                .is_some_and(|root| root.border_box.contains(point));
            let hit = hit.or_else(|| inside.then(|| mirror.document()));
            self.shutdown.check()?;
            let Some(hit) = hit else {
                return Ok(QueryValue::Caret(None));
            };
            return self.shutdown.engine(
                self.engine
                    .query(&self.input.as_input(), Query::CaretAtHit { hit, point }),
            );
        }
        self.update_scroll()?;
        let value = self
            .shutdown
            .engine(self.engine.query(&self.input.as_input(), query))?;
        if matches!(query, Query::RevealCaret { .. }) && matches!(value, QueryValue::Bool(true)) {
            self.scroll_dirty = true;
        }
        self.dirty |= matches!(query, Query::Animate { .. } | Query::SetHighlights { .. });
        Ok(value)
    }

    pub fn layout(&mut self) -> Result<(), DocumentError> {
        self.shutdown.check()?;
        self.shutdown
            .engine(self.engine.update_layout(&self.input.as_input()))?;
        // A box that starts or stops scrolling changes its offset without a
        // scroll request, so the engine tells when to sync.
        if self.engine.take_scroll_changes() | std::mem::take(&mut self.scroll_dirty) {
            let document = self.painter.document_id();
            let samples = self
                .engine
                .scroll_offsets()
                .into_iter()
                .map(|scroller| ScrollOffset {
                    owner: document.node(scroller.owner),
                    offset: scroller.offset,
                    generation: scroller.generation,
                })
                .collect::<Vec<_>>();
            self.scroll_delivery
                .extend(self.input.scroll.update(FrameId(0), 0, &samples));
        }
        Ok(())
    }

    pub fn update_scroll(&mut self) -> Result<(), DocumentError> {
        self.shutdown.check()?;
        if self.scroll_dirty {
            self.layout()?;
        }
        Ok(())
    }

    pub fn set_drag_image(&mut self, raw_id: u32, hotspot: Point, pointer: Point) {
        let node = NodeId::from_raw(raw_id);
        self.dragging = !node.is_none();
        if node.is_none() {
            let (fragments, mirror) = self.engine.snapshot();
            self.painter.set_drag_image(fragments, mirror, None, None);
            self.overlay_dirty = true;
            return;
        }
        if self.layout().is_err() {
            return;
        }
        let target = self.painter.document_id().node(node);
        let fallback = self.engine.drag_image_fallback(target);
        let dpr = self.input.tick.viewport.scale;
        // The image has all that is in the element.
        if self
            .shutdown
            .engine(self.engine.make_late_fragments(None))
            .is_err()
        {
            return;
        }
        let (fragments, mirror) = self.engine.snapshot();
        self.painter.set_drag_image(
            fragments,
            mirror,
            Some(DragImageSpec {
                target,
                hotspot,
                pointer,
                dpr,
            }),
            fallback,
        );
        self.overlay_dirty = true;
    }

    pub fn move_drag_image(&mut self, pointer: Point) {
        self.painter.move_drag_image(pointer);
        self.overlay_dirty = true;
    }

    fn flush(&mut self, bytes: &[u8]) -> Result<(u32, i64), String> {
        self.shutdown.check().map_err(|error| error.to_string())?;
        let batch = self
            .decoder
            .validate(bytes)
            .map_err(|error| error.to_string())?;
        let records: Vec<_> = batch.records().collect();
        let scroll = records
            .iter()
            .any(|record| matches!(record.op, Opcode::ScrollTo | Opcode::Focus));
        let table = batch.strings();
        let strings: Vec<_> = (0..table.len())
            .map(|index| native_units(table.get(index as u32).unwrap()))
            .collect();
        let units: Vec<_> = strings.iter().map(AsRef::as_ref).collect();
        let staged = self.staging.resolve(&records, &units)?;
        let report = self
            .shutdown
            .engine(apply_batch(&mut *self.engine, &records, &units, &staged))
            .map_err(|error| error.to_string())?;
        if let Some(tap) = &self.tap {
            tap.sink.batch(self.painter.document_id(), bytes, &staged);
        }
        let used = staged.iter().map(|(id, _)| *id).collect();
        batch.commit();
        self.staging.consume(used);
        // Only nodes that are out of the document are released.
        self.dirty |= records
            .iter()
            .any(|record| !matches!(record.op, Opcode::Release));
        self.scroll_dirty |= scroll;
        let delta = self.staging.bitmap_delta(&records, &report.released);
        Ok((report.applied, delta))
    }
}

fn native_units(text: vellium_journal::Utf16<'_>) -> std::borrow::Cow<'_, [u16]> {
    #[cfg(target_endian = "little")]
    {
        // SAFETY: Every two-byte pattern is a valid u16. align_to checks
        // alignment and preserves the lifetime of the immutable batch.
        let (prefix, units, suffix) = unsafe { text.le_units().align_to::<u16>() };
        if prefix.is_empty() && suffix.is_empty() {
            return std::borrow::Cow::Borrowed(units);
        }
    }
    std::borrow::Cow::Owned(text.units().collect())
}

struct BridgePointer(NonNull<()>);

/// # Safety
/// The cell must stay at the same address until the context slots are cleared
/// or its isolate is disposed.
pub(crate) unsafe fn register(scope: &mut PinScope<'_, '_>, bridge: &RefCell<Bridge<'_>>) {
    scope.set_context_slot(BridgePointer(NonNull::from(bridge).cast()));
}

pub(crate) fn with_bridge<R>(
    scope: &PinScope<'_, '_>,
    f: impl for<'engine> FnOnce(&mut Bridge<'engine>) -> R,
) -> R {
    let address = scope
        .context_slot::<BridgePointer>()
        .expect("document bindings installed")
        .0;
    // SAFETY: DocumentIsolate keeps the registered cell pinned while its
    // context can reach it. RefCell checks the borrow, which cannot escape.
    let bridge = unsafe { address.cast::<RefCell<Bridge<'_>>>().as_ref() };
    f(&mut bridge.borrow_mut())
}

pub(crate) fn adjust_external_memory(scope: &mut PinScope<'_, '_>, mut delta: i64) {
    // V8 checks the size of each individual adjustment. A single flush
    // or navigation may account for many very large canvases at once.
    const CHUNK: i64 = 1 << 30;
    while delta != 0 {
        let amount = delta.clamp(-CHUNK, CHUNK);
        scope.adjust_amount_of_external_allocated_memory(amount);
        delta -= amount;
    }
}

pub(crate) fn release_external_memory(scope: &mut PinScope<'_, '_>) {
    if scope.context_slot::<BridgePointer>().is_some() {
        let bytes = with_bridge(scope, |bridge| bridge.staging.release_bitmaps());
        adjust_external_memory(scope, -bytes);
        fragment::forget(scope);
    }
}

fn apply_batch(
    engine: &mut dyn DocumentEngine,
    records: &[vellium_types::journal::Record],
    strings: &[&[u16]],
    staged_bytes: &[(u32, &[u8])],
) -> Result<engine::FlushReport, EngineError> {
    let report = engine.flush(engine::DecodedBatch {
        records,
        strings,
        staged_bytes,
    })?;
    if report.applied as usize != records.len() {
        return Err(EngineError::InvalidBatch {
            record: None,
            reason: format!(
                "engine acknowledged {} of {} records",
                report.applied,
                records.len()
            ),
        });
    }
    Ok(report)
}

pub(crate) fn install(
    scope: &mut PinScope<'_, '_>,
    host: Local<'_, v8::Object>,
    console: bool,
    forced_layout: bool,
) -> Option<()> {
    for (name, value) in [
        ("os", std::env::consts::OS),
        ("arch", std::env::consts::ARCH),
    ] {
        let value = v8::String::new(scope, value)?;
        set(scope, host, name, value.into())?;
    }
    for (name, callback) in [
        ("flush", v8::Function::new(scope, flush)),
        ("query", v8::Function::new(scope, query)),
        ("scrollOffset", v8::Function::new(scope, scroll_offset)),
        ("queryNumber", v8::Function::new(scope, query_number)),
        ("parseFragment", v8::Function::new(scope, fragment::parse)),
        ("deferNodes", v8::Function::new(scope, fragment::defer)),
        ("createParsed", v8::Function::new(scope, fragment::create)),
        (
            "parsedChildren",
            v8::Function::new(scope, fragment::children),
        ),
        ("parsedIds", v8::Function::new(scope, fragment::ids)),
        ("parsedGone", v8::Function::new(scope, fragment::gone)),
        (
            "parsedAncestors",
            v8::Function::new(scope, fragment::ancestors),
        ),
        ("parseHtml", v8::Function::new(scope, parse_html)),
        ("parseXml", v8::Function::new(scope, parse_xml)),
        ("buildDetached", v8::Function::new(scope, build_detached)),
        ("selectDetached", v8::Function::new(scope, select_detached)),
        ("dropDetached", v8::Function::new(scope, drop_detached)),
        ("measureText", v8::Function::new(scope, measure_text)),
        ("logError", v8::Function::new(scope, log_error)),
        (
            "locateError",
            v8::Function::new(scope, crate::errors::locate_error),
        ),
        (
            "callListener",
            v8::Function::new(scope, crate::errors::call_listener),
        ),
        (
            "notifyScriptError",
            v8::Function::new(scope, crate::errors::notify_script_error),
        ),
        (
            "setRejectionDispatcher",
            v8::Function::new(scope, crate::rejections::set_dispatcher),
        ),
    ] {
        set(scope, host, name, callback?.into())?;
    }
    if forced_layout {
        let generation = v8::Function::new(scope, layout_generation)?;
        set(scope, host, "layoutGeneration", generation.into())?;
    }
    if console {
        let write = v8::Function::new(scope, console_write)?;
        set(scope, host, "consoleWrite", write.into())?;
    }
    Some(())
}

/// Whether `console.*` reaches stderr: dev packs, test control, or
/// `VELLIUM_CONSOLE=1`. Shipped apps stay silent unless the user opts in.
pub(crate) fn console_enabled(dev: bool, test_control: bool) -> bool {
    dev || test_control
        || std::env::var_os("VELLIUM_CONSOLE")
            .is_some_and(|value| !value.is_empty() && value != "0")
}

pub(crate) fn console_write(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<'_>,
) {
    let (Some(level), Some(text)) = (string(scope, args.get(0)), string(scope, args.get(1))) else {
        return;
    };
    let prefix = match level.as_str() {
        "error" | "warn" | "info" | "debug" | "trace" => level.as_str(),
        _ => "log",
    };
    eprintln!("console.{prefix}: {text}");
}

pub(crate) fn log_error(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments<'_>,
    _: v8::ReturnValue<'_>,
) {
    if let Some(message) = string(scope, args.get(0)) {
        eprintln!("JavaScript error: {message}");
    }
}

fn flush(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let value = (|| {
        let buffer = Local::<v8::ArrayBuffer>::try_from(args.get(0)).ok()?;
        let length = unsigned(args.get(1))? as usize;
        let store = buffer.get_backing_store();
        if buffer.was_detached() || store.is_shared() || length > store.byte_length() {
            return None;
        }
        let data = store.data()?;
        // SAFETY: The ordinary ArrayBuffer cannot be shared with another isolate.
        // Its backing store is held for this borrow, length is bounded by it, and
        // validation and engine.flush do not execute JS or retain the slice.
        let bytes = unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), length) };
        Some(with_bridge(scope, |bridge| bridge.flush(bytes)))
    })();
    match value {
        Some(Ok((count, delta))) => {
            // Adjusting can trigger GC. Release the bridge borrow and the
            // journal backing store before entering V8 again.
            adjust_external_memory(scope, delta);
            result.set_uint32(count);
        }
        Some(Err(error)) => throw(scope, &error, false),
        None => throw(scope, "invalid journal buffer or length", false),
    }
}

fn query(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let Some(request) = prepare_query(scope, &args) else {
        throw(scope, "invalid query arguments", false);
        return;
    };
    let response = with_bridge(scope, |bridge| bridge.query(request.borrow()));
    match response {
        Ok(response) => match query_value(scope, response) {
            Some(value) => result.set(value),
            None => throw(scope, "could not build query result", false),
        },
        Err(error) => throw_document(scope, error),
    }
}

/// The fragment tree's generation: it moves when the engine lays out again.
fn layout_generation(
    scope: &mut PinScope<'_, '_>,
    _: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let generation = with_bridge(scope, |bridge| bridge.engine.snapshot().0.generation);
    result.set_double(generation as f64);
}

fn scroll_offset(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let Some(owner) = unsigned(args.get(0)).map(NodeId::from_raw) else {
        throw(scope, "invalid scroll owner", false);
        return;
    };
    let offset = with_bridge(scope, |bridge| {
        bridge.layout()?;
        Ok::<_, DocumentError>(
            bridge
                .input
                .scroll
                .offset(owner)
                .map_or_else(Point::default, |entry| entry.offset),
        )
    });
    match offset {
        Ok(offset) => {
            if let Some(value) =
                numbers(scope, [("left", offset.x.into()), ("top", offset.y.into())])
            {
                result.set(value.into());
            }
        }
        Err(error) => throw_document(scope, error),
    }
}

// Stores the decoded arguments independently of the V8 scope so layout can
// run after all reads of JS properties have finished.
enum Request {
    Plain(Query<'static>),
    Selector(NodeId, String, SelectMode),
    Style(NodeId, String, Option<Pseudo>),
    Animate(NodeId, String),
    Length(NodeId, String, f32),
    Progress(NodeId, Vec<ProgressRequest>),
    Highlights(NodeId, String),
}

impl Request {
    fn borrow(&self) -> Query<'_> {
        match self {
            Self::Plain(query) => *query,
            Self::Selector(scope, selector, mode) => Query::Selector {
                scope: *scope,
                selector,
                mode: *mode,
            },
            Self::Style(node, property, pseudo) => Query::ComputedStyle {
                node: *node,
                property,
                pseudo: *pseudo,
            },
            Self::Highlights(document, ranges) => Query::SetHighlights {
                document: *document,
                ranges,
            },
            Self::Animate(target, command) => Query::Animate {
                target: *target,
                command,
            },
            Self::Progress(document, asked) => Query::ScrollProgress {
                document: *document,
                asked,
            },
            Self::Length(document, css, whole) => Query::Length {
                document: *document,
                css,
                whole: *whole,
            },
        }
    }
}

fn prepare_query(
    scope: &mut PinScope<'_, '_>,
    args: &v8::FunctionCallbackArguments,
) -> Option<Request> {
    let kind = unsigned(args.get(0))?;
    let id = NodeId::from_raw(unsigned(args.get(1))?);
    let arg = args.get(2);
    let plain = match kind {
        1 => Query::BoundingRect(id),
        2 => Query::ClientRects(id),
        3 => Query::BoxMetrics(id),
        4 => {
            let arg = Local::<v8::Object>::try_from(arg).ok()?;
            let property = get(scope, arg, "property")?;
            let property = string(scope, property)?;
            let pseudo = get(scope, arg, "pseudo")?;
            let pseudo = if pseudo.is_null_or_undefined() {
                None
            } else {
                let name = string(scope, pseudo)?;
                Some(match name.trim_start_matches(':') {
                    "before" => Pseudo::Before,
                    "after" => Pseudo::After,
                    "marker" => Pseudo::Marker,
                    "backdrop" => Pseudo::Backdrop,
                    "placeholder" => Pseudo::Placeholder,
                    "first-letter" => Pseudo::FirstLetter,
                    "first-line" => Pseudo::FirstLine,
                    "-webkit-scrollbar" => Pseudo::WebkitScrollbar,
                    "-webkit-scrollbar-track" => Pseudo::WebkitScrollbarTrack,
                    "-webkit-scrollbar-track-piece" => Pseudo::WebkitScrollbarTrackPiece,
                    "-webkit-scrollbar-thumb" => Pseudo::WebkitScrollbarThumb,
                    "-webkit-scrollbar-button" => Pseudo::WebkitScrollbarButton,
                    "-webkit-scrollbar-corner" => Pseudo::WebkitScrollbarCorner,
                    _ => return None,
                })
            };
            return Some(Request::Style(id, property, pseudo));
        }
        5 => {
            let arg = Local::<v8::Object>::try_from(arg).ok()?;
            let selector = get(scope, arg, "selector")?;
            let selector = string(scope, selector)?;
            let mode = get(scope, arg, "mode")?;
            let mode = match string(scope, mode)?.as_str() {
                "first" => SelectMode::First,
                "all" => SelectMode::All,
                "match" => SelectMode::Match,
                "closest" => SelectMode::Closest,
                _ => return None,
            };
            return Some(Request::Selector(id, selector, mode));
        }
        22 => return Some(Request::Animate(id, string(scope, arg)?)),
        23 => Query::CssAnimations(id),
        25 => Query::CommitStyles {
            target: id,
            id: unsigned(arg)?,
        },
        24 => return Some(Request::Highlights(id, string(scope, arg)?)),
        6 | 12 | 20 | 21 | 26 | 27 | 31 | 32 => {
            let arg = Local::<v8::Object>::try_from(arg).ok()?;
            let x = Local::<v8::Number>::try_from(get(scope, arg, "x")?)
                .ok()?
                .value() as f32;
            let y = Local::<v8::Number>::try_from(get(scope, arg, "y")?)
                .ok()?
                .value() as f32;
            let point = Point { x, y };
            if kind == 6 {
                Query::ElementFromPoint(point)
            } else if kind == 21 {
                Query::ElementsFromPoint(point)
            } else if !x.is_finite() || !y.is_finite() {
                return None;
            } else if kind == 12 {
                Query::CaretInField(id, point)
            } else if kind == 26 {
                Query::ResizeGrip(id, point)
            } else if kind == 27 {
                Query::SvgHits(id, point)
            } else if matches!(kind, 31 | 32) {
                Query::SvgCovers {
                    shape: id,
                    point,
                    is_stroke: kind == 32,
                }
            } else {
                use vellium_types::engine::PointerUnit;
                let unit = match unsigned(get(scope, arg, "clickCount")?)? {
                    0 | 1 => PointerUnit::Character,
                    2 if get(scope, arg, "spaces")?.is_true() => PointerUnit::WordAndSpaces,
                    2 => PointerUnit::Word,
                    _ => PointerUnit::Paragraph,
                };
                let node = NodeId::from_raw(unsigned(get(scope, arg, "anchor")?)?);
                let offset = unsigned(get(scope, arg, "anchorOffset")?)?;
                Query::SelectionAtHit {
                    hit: id,
                    point,
                    unit,
                    anchor: (node != NodeId::NONE).then_some((node, offset)),
                }
            }
        }
        7 => Query::SvgBBox(id),
        8 => Query::SvgComputedTextLength(id),
        9 => Query::FocusScroll(id),
        28 => Query::SvgLength(id),
        29 => {
            let length = Local::<v8::Number>::try_from(arg).ok()?.value();
            Query::SvgPointAt(id, length)
        }
        30 => Query::SvgCharacters(id),
        10 => Query::SheetRules(id),
        11 => Query::CaretRect(id, unsigned(arg)?),
        13 => Query::SheetLoaded(id),
        16 => Query::Scrollport(id),
        33 => {
            // A node, and what of it along which axis, for each.
            let words = crate::fragment::numbers(arg)?;
            let asked = words.as_chunks::<2>().0.iter().map(|&[node, what]| {
                let pseudo = match what & 12 {
                    4 => Some(Pseudo::Before),
                    8 => Some(Pseudo::After),
                    _ => None,
                };
                ProgressRequest {
                    node: NodeId::from_raw(node),
                    of: match (what & 3, pseudo) {
                        (0, _) => ProgressOf::Scroller,
                        (1, None) => ProgressOf::Subject,
                        (1, Some(pseudo)) => ProgressOf::Part(pseudo),
                        (_, pseudo) => ProgressOf::Around(pseudo),
                    },
                    horizontal: what & 16 != 0,
                }
            });
            return Some(Request::Progress(id, asked.collect()));
        }
        34 => Query::TimelineAnimations(id),
        36 => Query::LayoutMoment(id),
        37 => Query::Transform(id),
        35 => {
            let args = Local::<v8::Array>::try_from(arg).ok()?;
            let css = args.get_index(scope, 0)?;
            let css = string(scope, css)?;
            let whole = args.get_index(scope, 1)?.number_value(scope)? as f32;
            return Some(Request::Length(id, css, whole));
        }
        19 => Query::CaretMove(caret_move(scope, id, arg)?),
        17 => {
            let args = Local::<v8::Array>::try_from(arg).ok()?;
            let focus = NodeId::from_raw(unsigned(args.get_index(scope, 0)?)?);
            let offset = unsigned(args.get_index(scope, 1)?)?;
            Query::RevealCaret {
                host: id,
                focus: (focus, offset),
            }
        }
        18 => {
            let args = Local::<v8::Array>::try_from(arg).ok()?;
            let start = unsigned(args.get_index(scope, 0)?)?;
            let focus = NodeId::from_raw(unsigned(args.get_index(scope, 1)?)?);
            let end = unsigned(args.get_index(scope, 2)?)?;
            Query::SelectionText {
                anchor: (id, start),
                focus: (focus, end),
            }
        }
        14 => {
            let range = Local::<v8::Array>::try_from(arg).ok()?;
            let start = unsigned(range.get_index(scope, 0)?)?;
            let end = unsigned(range.get_index(scope, 1)?)?;
            Query::TextRects {
                node: id,
                start_utf16: start,
                end_utf16: end,
            }
        }
        15 => {
            let point = Local::<v8::Array>::try_from(arg).ok()?;
            let coordinate = |index| {
                let value = Local::<v8::Number>::try_from(point.get_index(scope, index)?).ok()?;
                Some(value.value() as f32).filter(|value| value.is_finite())
            };
            Query::CaretFromPoint(Point {
                x: coordinate(0)?,
                y: coordinate(1)?,
            })
        }
        _ => return None,
    };
    Some(Request::Plain(plain))
}

fn caret_move(
    scope: &mut PinScope<'_, '_>,
    node: NodeId,
    arg: Local<'_, Value>,
) -> Option<vellium_types::engine::CaretMove> {
    use vellium_types::engine::{
        Affinity, CaretAlter, CaretDirection as D, CaretGranularity as G, CaretMove, CaretPosition,
    };
    let object = Local::<v8::Object>::try_from(arg).ok()?;
    let mut number = |key| unsigned(get(scope, object, key)?);
    let anchor = NodeId::from_raw(number("anchor")?);
    let anchor_offset = number("anchorOffset")?;
    let offset = number("offset")?;
    let host = NodeId::from_raw(number("scope")?);
    let mut text = |key| {
        let v = get(scope, object, key)?;
        string(scope, v)
    };
    let alter = match text("alter")?.as_str() {
        "move" => CaretAlter::Move,
        "extend" => CaretAlter::Extend,
        _ => return None,
    };
    let direction = match text("direction")?.as_str() {
        "forward" => D::Forward,
        "backward" => D::Backward,
        "left" => D::Left,
        "right" => D::Right,
        "up" => D::Up,
        "down" => D::Down,
        _ => return None,
    };
    let granularity = match text("granularity")?.as_str() {
        "character" => G::Character,
        "word" => G::Word,
        "line" => G::Line,
        "sentence" => G::Sentence,
        "paragraph" => G::Paragraph,
        "lineboundary" => G::LineBoundary,
        "sentenceboundary" => G::SentenceBoundary,
        "paragraphboundary" => G::ParagraphBoundary,
        "documentboundary" => G::DocumentBoundary,
        _ => return None,
    };
    let mut affinity = |key| {
        Some(
            if Local::<v8::Boolean>::try_from(get(scope, object, key)?)
                .ok()?
                .value()
            {
                Affinity::Upstream
            } else {
                Affinity::Downstream
            },
        )
    };
    let anchor = CaretPosition {
        node: anchor,
        offset: anchor_offset,
        affinity: affinity("anchorUpstream")?,
    };
    let from = CaretPosition {
        node,
        offset,
        affinity: affinity("upstream")?,
    };
    let hint = get(scope, object, "xHint")?;
    let x_hint = if hint.is_null_or_undefined() {
        None
    } else {
        let x = Local::<v8::Number>::try_from(hint).ok()?.value() as f32;
        if !x.is_finite() {
            return None;
        }
        Some(x)
    };
    Some(CaretMove {
        anchor,
        from,
        scope: (host != NodeId::NONE).then_some(host),
        alter,
        direction,
        granularity,
        x_hint,
    })
}

fn query_number(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let (Some(3), Some(id), Some(field @ 1..=10)) = (
        unsigned(args.get(0)),
        unsigned(args.get(1)),
        unsigned(args.get(2)),
    ) else {
        throw(scope, "invalid numeric query arguments", false);
        return;
    };
    match with_bridge(scope, |bridge| {
        bridge.query(Query::BoxMetrics(NodeId::from_raw(id)))
    }) {
        Ok(QueryValue::BoxMetrics(metrics)) => result.set_int32(metrics.number(field).unwrap()),
        Ok(_) => throw(scope, "expected box metrics", false),
        Err(error) => throw_document(scope, error),
    }
}

const METRICS: [&str; 10] = [
    "offsetTop",
    "offsetLeft",
    "offsetWidth",
    "offsetHeight",
    "clientTop",
    "clientLeft",
    "clientWidth",
    "clientHeight",
    "scrollWidth",
    "scrollHeight",
];

fn caret_object<'s>(
    scope: &mut PinScope<'s, '_>,
    caret: engine::CaretPosition,
) -> Option<Local<'s, v8::Object>> {
    let object = v8::Object::new(scope);
    let node = node_value(scope, Some(caret.node));
    set(scope, object, "node", node)?;
    let offset = v8::Integer::new_from_unsigned(scope, caret.offset);
    set(scope, object, "offset", offset.into())?;
    let upstream = v8::Boolean::new(scope, caret.affinity == engine::Affinity::Upstream);
    set(scope, object, "upstream", upstream.into())?;
    Some(object)
}

fn query_value<'s>(scope: &mut PinScope<'s, '_>, response: QueryValue) -> Option<Local<'s, Value>> {
    Some(match response {
        QueryValue::Rect(value) => rect(scope, value)?.into(),
        QueryValue::Rects(values) => array(scope, values, |scope, value| {
            Some(rect(scope, value)?.into())
        })?
        .into(),
        QueryValue::String(value) => v8::String::new(scope, &value)?.into(),
        QueryValue::Strings(values) => array(scope, values, |scope, value| {
            Some(v8::String::new(scope, &value)?.into())
        })?
        .into(),
        QueryValue::Bool(value) => v8::Boolean::new(scope, value).into(),
        QueryValue::Node(value) => node_value(scope, value),
        QueryValue::Nodes(values) => array(scope, values, |scope, node| {
            Some(node_value(scope, Some(node)))
        })?
        .into(),
        QueryValue::Number(value) => v8::Number::new(scope, value).into(),
        QueryValue::Numbers(values) => array(scope, values, |scope, value| {
            Some(v8::Number::new(scope, f64::from(value)).into())
        })?
        .into(),
        QueryValue::Caret(Some((node, offset))) => {
            let node = v8::Integer::new_from_unsigned(scope, node.raw());
            let offset = v8::Integer::new_from_unsigned(scope, offset);
            v8::Array::new_with_elements(scope, &[node.into(), offset.into()]).into()
        }
        QueryValue::Caret(None) | QueryValue::CaretMove(None) | QueryValue::HitSelection(None) => {
            v8::null(scope).into()
        }
        QueryValue::HitSelection(Some(hit)) => {
            array(scope, vec![hit.start, hit.end], |scope, point| {
                let node = node_value(scope, Some(point.node));
                let offset = v8::Integer::new_from_unsigned(scope, point.offset);
                let upstream = v8::Boolean::new(
                    scope,
                    point.affinity == vellium_types::engine::Affinity::Upstream,
                );
                Some(
                    v8::Array::new_with_elements(scope, &[node, offset.into(), upstream.into()])
                        .into(),
                )
            })?
            .into()
        }
        QueryValue::CaretMove(Some(moved)) => {
            let object = caret_object(scope, moved.focus)?;
            if let Some(anchor) = moved.canonical_anchor {
                let anchor = caret_object(scope, anchor)?;
                set(scope, object, "canonicalAnchor", anchor.into())?;
            }
            let hint = match moved.x_hint {
                Some(x) => v8::Number::new(scope, f64::from(x)).into(),
                None => v8::null(scope).into(),
            };
            set(scope, object, "xHint", hint)?;
            object.into()
        }
        QueryValue::ScrollProgress(answers) => {
            // The scroller or -1, then the axis and how the subject sticks.
            let mut numbers = Vec::with_capacity(answers.len() * 11);
            for answer in answers {
                let Some(ScrollProgress { scroller, axis }) = answer else {
                    numbers.push(-1.0);
                    numbers.extend([0.0; 10]);
                    continue;
                };
                let room = axis.sticky.unwrap_or_default();
                // JavaScript compares nothing with what is no number.
                let [start, end] = room.insets.map(|inset| inset.unwrap_or(f32::NAN));
                let axis = [axis.offset, axis.range, axis.port, axis.start, axis.size];
                numbers.push(f64::from(scroller.raw()));
                numbers.extend(axis.map(f64::from));
                numbers.extend([start, end, room.size, room.back, room.forth].map(f64::from));
            }
            let count = numbers.len();
            let bytes = numbers.iter().flat_map(|number| number.to_ne_bytes());
            let bytes: Vec<u8> = bytes.collect();
            let store = v8::ArrayBuffer::new_backing_store_from_vec(bytes).make_shared();
            let buffer = v8::ArrayBuffer::with_backing_store(scope, &store);
            v8::Float64Array::new(scope, buffer, 0, count)?.into()
        }
        QueryValue::Void => v8::undefined(scope).into(),
        QueryValue::BoxMetrics(metrics) => {
            let object = v8::Object::new(scope);
            for (index, name) in METRICS.into_iter().enumerate() {
                let value = v8::Integer::new(scope, metrics.number(index as u32 + 1)?);
                set(scope, object, name, value.into())?;
            }
            let parent = node_value(scope, metrics.offset_parent);
            set(scope, object, "offsetParent", parent)?;
            object.into()
        }
    })
}

fn node_value<'s>(scope: &mut PinScope<'s, '_>, id: Option<NodeId>) -> Local<'s, Value> {
    match id {
        Some(id) => v8::Integer::new_from_unsigned(scope, id.raw()).into(),
        None => v8::null(scope).into(),
    }
}

pub(crate) fn rect<'s>(scope: &mut PinScope<'s, '_>, rect: Rect) -> Option<Local<'s, v8::Object>> {
    numbers(
        scope,
        [
            ("x", rect.origin.x.into()),
            ("y", rect.origin.y.into()),
            ("width", rect.size.width.into()),
            ("height", rect.size.height.into()),
        ],
    )
}

pub(crate) fn internalized<'s>(
    scope: &mut PinScope<'s, '_>,
    value: &str,
) -> Option<Local<'s, Value>> {
    let kind = v8::NewStringType::Internalized;
    Some(v8::String::new_from_utf8(scope, value.as_bytes(), kind)?.into())
}

fn parse_html(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let Some(html) = utf16(scope, args.get(0)) else {
        throw(scope, "invalid HTML document argument", false);
        return;
    };
    let parsed = with_bridge(scope, |bridge| bridge.engine.parse_html_document(&html));
    match parsed {
        Ok(document) => {
            let object = v8::Object::new(scope);
            let quirks = v8::Integer::new_from_unsigned(scope, document.quirks_mode.to_flags());
            let Some(nodes) = array(scope, document.nodes, parsed_node) else {
                throw(scope, "could not build HTML document result", false);
                return;
            };
            if set(scope, object, "quirksMode", quirks.into()).is_none()
                || set(scope, object, "nodes", nodes.into()).is_none()
            {
                throw(scope, "could not build HTML document result", false);
                return;
            }
            result.set(object.into());
        }
        Err(error) => throw_engine(scope, error),
    }
}

fn parse_xml(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let Some(xml) = utf16(scope, args.get(0)) else {
        throw(scope, "invalid XML document argument", false);
        return;
    };
    match crate::xml::parse_xml(&xml) {
        Ok(nodes) => match array(scope, nodes, parsed_node) {
            Some(nodes) => result.set(nodes.into()),
            None => throw(scope, "could not build XML document result", false),
        },
        Err(err) => {
            let object = v8::Object::new(scope);
            let Some(message) = v8::String::new(scope, &err.message) else {
                throw(scope, "could not build XML error result", false);
                return;
            };
            let line = v8::Integer::new_from_unsigned(scope, err.line);
            let column = v8::Integer::new_from_unsigned(scope, err.column);
            if set(scope, object, "error", message.into()).is_none()
                || set(scope, object, "line", line.into()).is_none()
                || set(scope, object, "column", column.into()).is_none()
            {
                throw(scope, "could not build XML error result", false);
                return;
            }
            result.set(object.into());
        }
    }
}

fn build_detached(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let parsed = (|| {
        let batches_array = Local::<v8::Array>::try_from(args.get(0)).ok()?;
        let root = NodeId::from_raw(unsigned(args.get(1))?);
        let quirks = vellium_types::pack::QuirksMode::from_flags(unsigned(args.get(2))?).ok()?;
        let is_html = args.get(3).boolean_value(scope);
        let mut owned_batches = Vec::with_capacity(batches_array.length() as usize);
        for index in 0..batches_array.length() {
            let entry = batches_array.get_index(scope, index)?;
            let buffer = Local::<v8::ArrayBuffer>::try_from(entry).ok()?;
            let store = buffer.get_backing_store();
            if buffer.was_detached() || store.is_shared() {
                return None;
            }
            let len = store.byte_length();
            let bytes = if len == 0 {
                Vec::new()
            } else {
                let data = store.data()?;
                // SAFETY: The ArrayBuffer is unshared and live for this copy.
                unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), len) }.to_vec()
            };
            owned_batches.push(bytes);
        }
        Some((owned_batches, root, quirks, is_html))
    })();
    let Some((owned_batches, root, quirks, is_html)) = parsed else {
        throw(scope, "invalid detached document arguments", false);
        return;
    };
    let mut decoder = match vellium_journal::BatchDecoder::new(root) {
        Ok(decoder) => decoder,
        Err(error) => {
            throw(scope, &error.to_string(), false);
            return;
        }
    };
    struct OwnedBatch {
        records: Vec<vellium_types::journal::Record>,
        strings: Vec<Vec<u16>>,
    }
    let mut decoded_owned = Vec::with_capacity(owned_batches.len());
    for bytes in &owned_batches {
        let batch = match decoder.validate(bytes) {
            Ok(batch) => batch,
            Err(error) => {
                throw(scope, &error.to_string(), false);
                return;
            }
        };
        let records = batch.records().collect();
        let table = batch.strings();
        let strings = (0..table.len())
            .map(|i| table.get(i as u32).unwrap().units().collect())
            .collect();
        batch.commit();
        decoded_owned.push(OwnedBatch { records, strings });
    }
    let string_slices: Vec<Vec<&[u16]>> = decoded_owned
        .iter()
        .map(|batch| batch.strings.iter().map(Vec::as_slice).collect())
        .collect();
    let engine_batches: Vec<engine::DecodedBatch<'_>> = decoded_owned
        .iter()
        .zip(&string_slices)
        .map(|(batch, strings)| engine::DecodedBatch {
            records: &batch.records,
            strings,
            staged_bytes: &[],
        })
        .collect();
    let response = with_bridge(scope, |bridge| {
        bridge
            .engine
            .build_detached(root, quirks, is_html, &engine_batches)
    });
    match response {
        Ok(handle) => result.set(v8::Integer::new_from_unsigned(scope, handle).into()),
        Err(error) => throw_engine(scope, error),
    }
}

fn select_detached(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let parsed = (|| {
        let handle = unsigned(args.get(0))?;
        let scope_id = NodeId::from_raw(unsigned(args.get(1))?);
        let selector = string(scope, args.get(2))?;
        let mode = match string(scope, args.get(3))?.as_str() {
            "first" => SelectMode::First,
            "all" => SelectMode::All,
            "match" => SelectMode::Match,
            "closest" => SelectMode::Closest,
            _ => return None,
        };
        Some((handle, scope_id, selector, mode))
    })();
    let Some((handle, scope_id, selector, mode)) = parsed else {
        throw(scope, "invalid detached selector arguments", false);
        return;
    };
    let response = with_bridge(scope, |bridge| {
        bridge
            .engine
            .select_detached(handle, scope_id, &selector, mode)
    });
    match response {
        Ok(response) => match query_value(scope, response) {
            Some(value) => result.set(value),
            None => throw(scope, "could not build selector result", false),
        },
        Err(error) => throw_engine(scope, error),
    }
}

fn drop_detached(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    _result: v8::ReturnValue,
) {
    let Some(handle) = unsigned(args.get(0)) else {
        throw(scope, "invalid detached document handle", false);
        return;
    };
    with_bridge(scope, |bridge| bridge.engine.drop_detached(handle));
}

fn parsed_node<'s>(scope: &mut PinScope<'s, '_>, node: ParsedNode) -> Option<Local<'s, Value>> {
    let object = v8::Object::new(scope);
    let kind = match node {
        ParsedNode::Element {
            name,
            attrs,
            children,
        } => {
            parsed_name(scope, object, &name)?;
            let attributes = array(scope, attrs, |scope, (name, value)| {
                let attribute = v8::Object::new(scope);
                parsed_name(scope, attribute, &name)?;
                let value = two_byte(scope, &value)?;
                set(scope, attribute, "value", value.into())?;
                Some(attribute.into())
            })?;
            set(scope, object, "attrs", attributes.into())?;
            let children = array(scope, children, parsed_node)?;
            set(scope, object, "children", children.into())?;
            "element"
        }
        ParsedNode::Text(ref value) | ParsedNode::Comment(ref value) => {
            let value = two_byte(scope, value)?;
            set(scope, object, "value", value.into())?;
            if matches!(node, ParsedNode::Text(_)) {
                "text"
            } else {
                "comment"
            }
        }
        // Only a fragment has them.
        ParsedNode::Kept(_) => return None,
        ParsedNode::Doctype {
            ref name,
            ref public_id,
            ref system_id,
        } => {
            let name = two_byte(scope, name)?;
            let public_id = two_byte(scope, public_id)?;
            let system_id = two_byte(scope, system_id)?;
            set(scope, object, "name", name.into())?;
            set(scope, object, "publicId", public_id.into())?;
            set(scope, object, "systemId", system_id.into())?;
            "doctype"
        }
    };
    let kind = v8::String::new(scope, kind)?;
    set(scope, object, "kind", kind.into())?;
    Some(object.into())
}

fn parsed_name(
    scope: &mut PinScope<'_, '_>,
    object: Local<'_, v8::Object>,
    name: &ParsedName,
) -> Option<()> {
    for (key, value) in [
        (
            "namespace",
            Some(&*name.namespace).filter(|value| !value.is_empty()),
        ),
        ("localName", Some(&*name.local)),
        ("prefix", name.prefix.as_deref()),
    ] {
        let value = match value {
            Some(value) => v8::String::new(scope, value)?.into(),
            None => v8::null(scope).into(),
        };
        set(scope, object, key, value)?;
    }
    Some(())
}

fn measure_text(
    scope: &mut PinScope<'_, '_>,
    args: v8::FunctionCallbackArguments,
    mut result: v8::ReturnValue,
) {
    let (Some(font), Some(text)) = (string(scope, args.get(0)), utf16(scope, args.get(1))) else {
        throw(scope, "invalid text measurement arguments", false);
        return;
    };
    let letter_spacing = string(scope, args.get(2)).unwrap_or_default();
    let metrics = with_bridge(scope, |bridge| {
        bridge.engine.measure_text(MeasureText {
            font_css: &font,
            text: &text,
            direction: Direction::Ltr,
            letter_spacing: &letter_spacing,
            word_spacing: 0.0,
            font_environment: None,
        })
    });
    match metrics {
        Ok(m) => {
            let object = numbers(
                scope,
                [
                    ("width", m.width),
                    ("actualBoundingBoxLeft", m.actual_left),
                    ("actualBoundingBoxRight", m.actual_right),
                    ("actualBoundingBoxAscent", m.actual_ascent),
                    ("actualBoundingBoxDescent", m.actual_descent),
                    ("fontBoundingBoxAscent", m.font_ascent),
                    ("fontBoundingBoxDescent", m.font_descent),
                    ("emHeightAscent", m.em_ascent),
                    ("emHeightDescent", m.em_descent),
                    ("alphabeticBaseline", m.alphabetic_baseline),
                    ("hangingBaseline", m.hanging_baseline),
                    ("ideographicBaseline", m.ideographic_baseline),
                ],
            );
            if let Some(object) = object {
                result.set(object.into());
            } else {
                throw(scope, "could not build text metrics", false);
            }
        }
        Err(error) => throw_engine(scope, error),
    }
}

pub(crate) fn two_byte<'s>(
    scope: &mut PinScope<'s, '_>,
    value: &[u16],
) -> Option<Local<'s, v8::String>> {
    v8::String::new_from_two_byte(scope, value, v8::NewStringType::Normal)
}

pub(crate) fn utf16(scope: &mut PinScope<'_, '_>, value: Local<'_, Value>) -> Option<Vec<u16>> {
    let value = Local::<v8::String>::try_from(value).ok()?;
    let mut units = vec![0; value.length()];
    value.write_v2(scope, 0, &mut units, v8::WriteFlags::empty());
    Some(units)
}

pub(crate) fn string(scope: &mut PinScope<'_, '_>, value: Local<'_, Value>) -> Option<String> {
    Some(
        Local::<v8::String>::try_from(value)
            .ok()?
            .to_rust_string_lossy(scope),
    )
}

pub(crate) fn unsigned(value: Local<'_, Value>) -> Option<u32> {
    Some(Local::<v8::Uint32>::try_from(value).ok()?.value())
}

fn numbers<'s>(
    scope: &mut PinScope<'s, '_>,
    entries: impl IntoIterator<Item = (&'static str, f64)>,
) -> Option<Local<'s, v8::Object>> {
    let object = v8::Object::new(scope);
    for (key, value) in entries {
        let value = v8::Number::new(scope, value);
        set(scope, object, key, value.into())?;
    }
    Some(object)
}

pub(crate) fn array<'s, T>(
    scope: &mut PinScope<'s, '_>,
    data: Vec<T>,
    mut encode: impl FnMut(&mut PinScope<'s, '_>, T) -> Option<Local<'s, Value>>,
) -> Option<Local<'s, v8::Array>> {
    let values = data
        .into_iter()
        .map(|item| encode(scope, item))
        .collect::<Option<Vec<_>>>()?;
    Some(v8::Array::new_with_elements(scope, &values))
}

pub(crate) fn get<'s>(
    scope: &mut PinScope<'s, '_>,
    object: Local<'_, v8::Object>,
    key: &str,
) -> Option<Local<'s, Value>> {
    let key = v8::String::new(scope, key)?;
    object.get(scope, key.into())
}

pub(crate) fn set(
    scope: &mut PinScope<'_, '_>,
    object: Local<'_, v8::Object>,
    key: &str,
    value: Local<'_, Value>,
) -> Option<()> {
    let key = v8::String::new(scope, key)?;
    (object.create_data_property(scope, key.into(), value) == Some(true)).then_some(())
}

pub(crate) fn throw_engine(scope: &mut PinScope<'_, '_>, error: EngineError) {
    throw(
        scope,
        &error.to_string(),
        error == EngineError::InvalidSelector,
    );
}

fn throw_document(scope: &mut PinScope<'_, '_>, error: DocumentError) {
    match error {
        DocumentError::Engine(error) => throw_engine(scope, error),
        error => throw(scope, &error.to_string(), false),
    }
}

pub(crate) fn throw(scope: &mut PinScope<'_, '_>, error: &str, syntax: bool) {
    if scope.is_execution_terminating() {
        return;
    }
    if let Some(message) = v8::String::new(scope, error) {
        let exception = if syntax {
            v8::Exception::syntax_error(scope, message)
        } else {
            v8::Exception::type_error(scope, message)
        };
        scope.throw_exception(exception);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn native_utf16_units_preserve_aligned_and_unaligned_strings() {
        #[repr(align(2))]
        struct Aligned([u8; 13]);
        let mut bytes = Aligned([0; 13]);
        for start in [0, 1] {
            let batch = &mut bytes.0[start..start + 12];
            batch.copy_from_slice(&[0, 0, 0, 0, 2, 0, 0, 0, 0x41, 0, 0, 0xd8]);
            let table = vellium_journal::StringTable::new(batch, 1, 2).unwrap();
            let units = super::native_units(table.get(0).unwrap());
            assert_eq!(units.as_ref(), &[0x41, 0xd800]);
            assert_eq!(
                matches!(units, std::borrow::Cow::Borrowed(_)),
                cfg!(target_endian = "little") && start == 0,
            );
        }
    }
}
