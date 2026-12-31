// SPDX-License-Identifier: MIT

use std::{
    sync::{Arc, mpsc},
    time::Instant,
};

use vellium_compositor::{
    Compositor, DragOverlaySlot, FrameMailbox, HitSnapshots, Painter, ScrollOffsets,
};
use vellium_gpu::StaticRenderer;
use vellium_js::document::{DocumentError, DocumentTask, InputResult};
use vellium_paint::{CommittedFrame, Damage, HitSnapshot};
use vellium_types::{
    host::InputTask,
    render::{FrameId, FrameTick, ResourceMessage, ResourceSender, ResourceSeq, resource_channel},
};
use winit::dpi::PhysicalPosition;

use crate::canvas::{Backend, PendingCanvasRequests, ReadCanvas};
use crate::{HostError, failure, input::PresentedMouse, wheel::InputQueue};

pub(crate) fn deliver_canvas_losses(
    renderer: &mut StaticRenderer,
    tasks: &mpsc::Sender<DocumentTask>,
) {
    for target in renderer.take_lost_canvases() {
        let _ = tasks.send(DocumentTask::CanvasLost(target));
    }
}

pub(crate) enum StartupReplay {
    Disabled,
    UntilFirstPresent,
}

pub(crate) fn connect(
    startup: StartupReplay,
) -> (DocumentPipeline, RenderPipeline, Arc<HitSnapshots>) {
    connect_with(startup, Arc::default())
}

/// [`connect`] with the window's developer overlay state, which both threads
/// read.
pub(crate) fn connect_with(
    startup: StartupReplay,
    overlays: Arc<vellium_types::render::DebugOverlayState>,
) -> (DocumentPipeline, RenderPipeline, Arc<HitSnapshots>) {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, receiver) = resource_channel();
    let hits = Arc::new(HitSnapshots::default());
    let scroll = Arc::new(ScrollOffsets::default());
    let drag_overlay = Arc::new(DragOverlaySlot::default());
    let document = DocumentPipeline {
        painter: Painter::new(mailbox.clone(), sender.clone())
            .with_scroll_offsets(Arc::clone(&scroll))
            .with_hit_snapshots(Arc::clone(&hits))
            .with_drag_overlay(Arc::clone(&drag_overlay))
            .with_debug_overlays(Arc::clone(&overlays)),
        resources: sender,
        canvas: None,
        pending_canvas: Arc::new(PendingCanvasRequests::default()),
    };
    let render = RenderPipeline {
        compositor: Compositor::new(mailbox, Arc::clone(&hits))
            .with_scroll_offsets(Arc::clone(&scroll))
            .with_drag_overlay(drag_overlay)
            .with_debug_overlays(overlays),
        hits: Arc::clone(&hits),
        mouse: PresentedMouse::default(),
        receiver,
        startup_resources: match startup {
            StartupReplay::Disabled => None,
            StartupReplay::UntilFirstPresent => Some(Vec::new()),
        },
        first_resources: ResourceSeq(0),
        bars: crate::scrollbar_input::ScrollbarInput::new(Arc::clone(&scroll)),
        input: InputQueue::new(scroll),
    };
    (document, render, hits)
}

pub(crate) struct DocumentPipeline {
    pub painter: Painter,
    pub resources: ResourceSender,
    pub canvas: Option<Backend>,
    pending_canvas: Arc<PendingCanvasRequests>,
}

impl DocumentPipeline {
    pub fn pending_canvas(&self) -> Arc<PendingCanvasRequests> {
        Arc::clone(&self.pending_canvas)
    }

    pub fn with_canvas(
        mut self,
        send: impl Fn(ReadCanvas) -> bool + Send + Sync + 'static,
    ) -> Self {
        self.canvas = Some(Backend::new(
            self.resources.clone(),
            Arc::clone(&self.pending_canvas),
            send,
        ));
        self
    }
}

pub(crate) struct RenderPipeline {
    compositor: Compositor,
    hits: Arc<HitSnapshots>,
    mouse: PresentedMouse,
    receiver: mpsc::Receiver<ResourceMessage>,
    /// Resources drained before the first frame presents, retained briefly so
    /// a pre-first-frame GPU backend fallback can replay them onto a new device.
    startup_resources: Option<Vec<ResourceMessage>>,
    /// The first prefix whose frames the renderer has the resources of.
    first_resources: ResourceSeq,
    pub input: InputQueue,
    bars: crate::scrollbar_input::ScrollbarInput,
}

pub(crate) struct LatchedFrame<'a> {
    pub frame: &'a CommittedFrame,
    pub changed: bool,
    pub animating: bool,
    /// The earlier frame this adoption shows pixel for pixel: the document
    /// found no damage since that commit, and the compositor latched the same
    /// scroll offsets onto both.
    pub repaints: Option<FrameId>,
}

impl LatchedFrame<'_> {
    /// Whether the scene rendered for `rendered` already shows this frame, so
    /// encoding it again would draw the same pixels. Compositor animations are
    /// sampled here, outside the document's damage, so a frame that animates,
    /// or one shown after a frame that did, is always drawn.
    pub fn shows_rendered(&self, rendered: Option<FrameId>, rendered_animating: bool) -> bool {
        !self.changed
            && !self.animating
            && !rendered_animating
            && self.repaints.is_some()
            && self.repaints == rendered
    }
}

#[derive(Default)]
pub(crate) struct Presentation {
    pub published_hits: bool,
    pub scrolled: bool,
    pub boundary_updated: bool,
}

impl RenderPipeline {
    pub fn has_pending_frame(&self) -> bool {
        self.compositor.has_pending_frame()
    }

    pub fn clear_startup_resources(&mut self) {
        self.startup_resources = None;
    }

    pub fn replay_startup_resources(&self, renderer: &mut StaticRenderer) -> Result<(), HostError> {
        if let Some(resources) = &self.startup_resources
            && !resources.is_empty()
        {
            renderer
                .apply_resources(resources.iter().cloned())
                .map_err(|error| failure("GpuError", error))?;
        }
        Ok(())
    }

    pub fn read_canvas(
        &mut self,
        renderer: &mut StaticRenderer,
        request: ReadCanvas,
        tasks: Option<&mpsc::Sender<DocumentTask>>,
    ) {
        let pending = request
            .through
            .0
            .saturating_sub(renderer.applied_resources().0);
        // ResourceSender publishes its watermark after enqueuing. The
        // captured prefix is already readable, even while the document is
        // blocked inside its readback call and has no committed frame.
        let batch: Vec<ResourceMessage> = self.receiver.try_iter().take(pending as usize).collect();
        if let Some(log) = &mut self.startup_resources {
            log.extend(batch.iter().cloned());
        }
        let pixels = renderer
            .apply_resources(batch)
            .and_then(|_| {
                renderer.read_document_canvas(
                    request.document,
                    request.id,
                    request.through,
                    request.region,
                )
            })
            .map_err(|error| error.to_string());
        let _ = request.reply.send(pixels);
        if let Some(tasks) = tasks {
            deliver_canvas_losses(renderer, tasks);
        }
    }

    /// Adopt the newest commit without a renderer, for tests that compare
    /// what the painter built. It drains the resource stream, so a renderer
    /// that needs the resources must not follow.
    #[cfg(test)]
    pub(crate) fn adopt_without_renderer(
        &mut self,
        viewport: vellium_types::render::Viewport,
    ) -> Option<&CommittedFrame> {
        self.receiver.try_iter().for_each(drop);
        self.compositor
            .adopt_latest(viewport, vellium_types::render::ResourceSeq(u64::MAX))?;
        self.compositor.current()
    }

    pub fn current(&self) -> Option<&CommittedFrame> {
        self.compositor.current()
    }

    /// The current frame, unless it is one from before the device was lost.
    pub fn drawable(&self) -> Option<&CommittedFrame> {
        self.current()
            .filter(|frame| frame.frame.resource_updates >= self.first_resources)
    }

    /// Has the document send its resources to a renderer that takes over from
    /// one whose device is lost, which had applied them up to `applied`.
    pub fn replace_device(
        &mut self,
        renderer: &mut StaticRenderer,
        applied: ResourceSeq,
        tasks: &mpsc::Sender<DocumentTask>,
    ) {
        renderer.await_restart(applied);
        self.first_resources = ResourceSeq(u64::MAX);
        let _ = tasks.send(DocumentTask::DeviceLost);
    }

    /// Brings the current frame's developer-overlay view up to date with the
    /// mask, for a render that no frame tick asked for.
    pub fn latch_debug(&mut self, now: Instant) {
        self.compositor.latch_debug(now);
    }

    /// Tells the document where `tick` scrolls to, ahead of the tick itself.
    /// What its scroll events change can then be in the same frame. Returns
    /// whether anything scrolled.
    pub fn announce_scroll(
        &mut self,
        tick: &FrameTick,
        tasks: &mpsc::Sender<DocumentTask>,
    ) -> Result<bool, HostError> {
        self.compositor
            .advance_scroll(tick.vsync, tick.viewport.scale as f32);
        let offsets = self.compositor.announce_scroll();
        let Some(frame) = self.compositor.current().filter(|_| !offsets.is_empty()) else {
            return Ok(false);
        };
        tasks
            .send(DocumentTask::ScrollSync {
                frame: frame.id,
                tick: tick.sequence,
                offsets: offsets.into_boxed_slice(),
            })
            .map_err(|_| failure("DocumentError", "document thread closed"))?;
        Ok(true)
    }

    pub fn mark_presented(
        &mut self,
        tick: u64,
        time: Instant,
        tasks: &mpsc::Sender<DocumentTask>,
    ) -> Result<Presentation, HostError> {
        if !self.compositor.mark_presented() {
            return Ok(Presentation::default());
        }
        let offsets = self.compositor.take_scroll_echo();
        let scrolled = !offsets.is_empty();
        if scrolled {
            tasks
                .send(DocumentTask::ScrollSync {
                    frame: self.compositor.current().unwrap().id,
                    tick,
                    offsets: offsets.into_boxed_slice(),
                })
                .map_err(|_| failure("DocumentError", "document thread closed"))?;
        }
        let snapshot = self
            .hits
            .latest()
            .expect("a presentation published its hits");
        let bar_changed = self.bars.presented(&snapshot);
        let (hover, press) = self.bars.targets();
        self.compositor.set_scrollbar_targets(hover, press);
        let boundary = if press.is_some() {
            None
        } else {
            self.mouse.boundary_update(&snapshot, time)
        };
        let boundary_updated = boundary.is_some() || bar_changed;
        if let Some(task) = boundary {
            self.input.dispatch(tasks, task, Some(snapshot), None)?;
        }
        Ok(Presentation {
            published_hits: true,
            scrolled,
            boundary_updated,
        })
    }

    pub fn dispatch_input(
        &mut self,
        tasks: &mpsc::Sender<DocumentTask>,
        mut task: InputTask,
        mouse: Option<PhysicalPosition<f64>>,
        snapshot: Option<Arc<HitSnapshot>>,
        decision: Option<mpsc::Sender<Result<InputResult, DocumentError>>>,
    ) -> Result<(), HostError> {
        if matches!(task.input, vellium_types::host::Input::Pointer { .. })
            && let Some(hits) = snapshot.clone().or_else(|| self.hits.latest())
        {
            let outside_menu = hits
                .regions
                .active_menu
                .is_some_and(|menu| menu != task.document);
            let deliver = outside_menu || self.bars.pointer(&mut task, mouse.is_some(), &hits);
            let (hover, pressed) = self.bars.targets();
            self.compositor.set_scrollbar_targets(hover, pressed);
            if !deliver {
                return Ok(());
            }
        }
        self.mouse.record(&mut task, mouse);
        self.input.dispatch(tasks, task, snapshot, decision)
    }

    pub fn adopt(
        &mut self,
        renderer: &mut StaticRenderer,
        tick: FrameTick,
        paced: bool,
    ) -> Result<Option<LatchedFrame<'_>>, HostError> {
        let viewport = tick.viewport;
        let deadline = (paced
            && self
                .current()
                .is_some_and(|frame| frame.viewport == viewport))
        .then_some(tick.commit_deadline);
        let prefix = self.compositor.latch_prefix(viewport, deadline);
        let count = prefix.0.saturating_sub(renderer.applied_resources().0);
        let batch = self.receiver.try_iter().take(count as usize);
        let applied = if let Some(log) = &mut self.startup_resources {
            let batch: Vec<_> = batch.collect();
            log.extend(batch.iter().cloned());
            renderer.apply_resources(batch)
        } else if count > 1 && self.compositor.can_batch_frame(prefix) {
            renderer.apply_frame_resources(batch)
        } else {
            renderer.apply_resources(batch)
        }
        .map_err(|error| failure("GpuError", error))?;
        self.first_resources = renderer.first_resources().unwrap_or(ResourceSeq(u64::MAX));
        let gliding = self
            .compositor
            .advance_scroll(tick.vsync, viewport.scale as f32);
        let mut repaints = None;
        if let Some(adoption) = self.compositor.adopt_before(viewport, applied, deadline) {
            if adoption.frame.frame.resource_updates >= self.first_resources {
                renderer
                    .retire_resources(adoption.frame.frame.resource_updates)
                    .map_err(|error| failure("GpuError", error))?;
            }
            if let Damage::Rects { base, rects } = adoption.damage
                && rects.is_empty()
            {
                repaints = Some(*base);
            }
        }
        if self
            .drawable()
            .is_none_or(|frame| frame.viewport != viewport)
        {
            return Ok(None);
        }
        let repeat = self
            .hits
            .latest()
            .is_some_and(|snapshot| self.bars.repeat(&snapshot, tick.vsync));
        let scrolled = self.compositor.latch_scroll();
        let animation = self.compositor.latch_animations(tick.vsync);
        let overlay_changed = self.compositor.latch_overlay(applied);
        Ok(self.current().map(|frame| LatchedFrame {
            frame,
            changed: scrolled || animation.changed || overlay_changed,
            animating: animation.running || repeat || gliding,
            repaints,
        }))
    }
}

#[cfg(test)]
mod random_pages;

#[cfg(test)]
mod tests {
    use std::path::Path;

    use vellium_layout::StaticDocument;
    use vellium_types::{
        Point, Size,
        engine::{DocumentEngine, FrameInput},
        host::{Input, PointerKind},
        render::FramePainter,
    };
    use winit::event::{DeviceId, WindowEvent};

    use super::*;
    use crate::{control, input::InputRouter};

    #[test]
    fn only_window_startup_keeps_a_resource_replay_log() {
        let (_, headless, _) = connect(StartupReplay::Disabled);
        assert!(headless.startup_resources.is_none());
        let (_, mut window, _) = connect(StartupReplay::UntilFirstPresent);
        assert!(window.startup_resources.is_some());
        window.clear_startup_resources();
        assert!(window.startup_resources.is_none());
    }

    #[test]
    fn an_unchanged_commit_shows_the_scene_already_rendered() {
        let (mut document, mut render, _) = connect(StartupReplay::Disabled);
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime-control.velpak");
        let pack = crate::document::open_pack(&fixture).unwrap();
        let url = url::Url::parse("http://vellium.invalid/").unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, document.resources.clone()).unwrap();
        let viewport = |epoch, width| vellium_types::render::Viewport {
            css: Size {
                width,
                height: 60.0,
            },
            device: [width as u32, 60],
            scale: 1.0,
            epoch,
        };
        let mut commit = |viewport| {
            let tick = crate::static_tick(viewport);
            engine
                .update_layout(&FrameInput {
                    tick,
                    media: Default::default(),
                    scroll: Default::default(),
                })
                .unwrap();
            let (tree, mirror) = engine.snapshot();
            let id = document.painter.commit(&tick, tree, mirror).unwrap();
            (tick, id)
        };
        let latch = |render: &mut RenderPipeline, tick: FrameTick| {
            let latched = render
                .compositor
                .adopt_latest(tick.viewport, document.resources.watermark())
                .map(|adoption| match adoption.damage {
                    Damage::Rects { base, rects } if rects.is_empty() => Some(*base),
                    _ => None,
                })
                .unwrap();
            let frame = render.compositor.current().unwrap();
            LatchedFrame {
                frame,
                changed: false,
                animating: false,
                repaints: latched,
            }
            .shows_rendered(Some(FrameId(frame.id.0 - 1)), false)
        };

        let (first, first_id) = commit(viewport(1, 80.0));
        assert!(
            !latch(&mut render, first),
            "the first frame has nothing to reuse"
        );
        let (second, second_id) = commit(viewport(1, 80.0));
        assert_eq!(second_id.0, first_id.0 + 1);
        assert!(latch(&mut render, second), "an identical commit repaints");
        let (resized, _) = commit(viewport(2, 90.0));
        assert!(!latch(&mut render, resized), "a new viewport renders again");

        let frame = render.compositor.current().unwrap();
        let unchanged = LatchedFrame {
            frame,
            changed: false,
            animating: false,
            repaints: Some(first_id),
        };
        assert!(unchanged.shows_rendered(Some(first_id), false));
        assert!(!unchanged.shows_rendered(Some(second_id), false));
        assert!(!unchanged.shows_rendered(Some(first_id), true));
        assert!(
            !LatchedFrame {
                animating: true,
                ..unchanged
            }
            .shows_rendered(Some(first_id), false)
        );
        assert!(
            !LatchedFrame {
                changed: true,
                frame,
                animating: false,
                repaints: Some(first_id),
            }
            .shows_rendered(Some(first_id), false)
        );
    }

    #[test]
    fn held_button_repeats_on_the_frame_clock_and_blur_releases_capture() {
        use std::time::Duration;
        use vellium_types::{engine::ScrollbarTheme, fragment::FragmentKind};
        let (mut document, mut render, hits) = connect(StartupReplay::Disabled);
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime-control.velpak");
        let pack = crate::document::open_pack(&fixture).unwrap();
        let mut engine = StaticDocument::from_pack(
            &pack,
            url::Url::parse("http://vellium.invalid/").unwrap(),
            document.resources.clone(),
        )
        .unwrap()
        .with_visible_scrollbars(true);
        let viewport = vellium_types::render::Viewport {
            css: Size {
                width: 160.,
                height: 120.,
            },
            device: [160, 120],
            scale: 1.,
            epoch: 1,
        };
        let tick = crate::static_tick(viewport);
        let mut input = FrameInput {
            tick,
            media: Default::default(),
            scroll: Default::default(),
        };
        input.media.scrollbars.theme = ScrollbarTheme::Fluent;
        engine.update_layout(&input).unwrap();
        let (tree, mirror) = engine.snapshot();
        let mut tree = tree.clone();
        let owner_id = tree
            .nodes
            .values()
            .find(|n| n.kind != FragmentKind::Viewport && n.style.box_paint.scrollbars.is_some())
            .unwrap()
            .id;
        let owner = tree.nodes.get_mut(&owner_id).unwrap();
        // Give the fixture enough button travel to exercise multiple repeats.
        let scroll = owner.scroll.as_mut().unwrap();
        scroll.scrollport.size.height = 100.;
        scroll.content.size.height = 500.;
        let point = Point {
            x: scroll.scrollport.max_x() + 5.,
            y: scroll.scrollport.max_y() - 6.,
        };
        let commit = |render: &mut RenderPipeline, doc: &mut DocumentPipeline, tree: &_| {
            doc.painter.commit(&tick, tree, mirror).unwrap();
            render
                .compositor
                .adopt_latest(viewport, doc.resources.watermark())
                .unwrap();
        };
        commit(&mut render, &mut document, &tree);
        // Keep the receiver alive for real dispatch and presented scroll echoes.
        let (tasks, received) = mpsc::channel();
        let now = tick.vsync;
        render.mark_presented(1, now, &tasks).unwrap();
        let snapshot = hits.latest().unwrap();
        let hit = snapshot.scrollbar_at(point).unwrap();
        assert_eq!(
            hit.part,
            Some(vellium_types::fragment::ScrollbarPart::EndIncrement)
        );
        let id = hit.node.owner;
        let mut router = InputRouter::default();
        let mut press = |render: &mut RenderPipeline| {
            let snap = hits.latest().unwrap();
            let task = router.synthetic(
                control::Request::Pointer(control::Pointer {
                    kind: control::PointerKind::Down,
                    x: point.x,
                    y: point.y,
                    button: 0,
                    buttons: 1,
                    modifiers: 0,
                    pointer_id: 1,
                    click_count: None,
                }),
                now,
                viewport,
                Some(&snap),
            );
            render
                .dispatch_input(&tasks, task, router.mouse_position(), Some(snap), None)
                .unwrap();
        };
        press(&mut render);
        let advance = |render: &mut RenderPipeline, ms| {
            let at = now + Duration::from_millis(ms);
            render.bars.repeat(&hits.latest().unwrap(), at);
            render.compositor.latch_scroll();
            render.compositor.latch_animations(at);
            render.mark_presented(ms, at, &tasks).unwrap();
            hits.latest()
                .unwrap()
                .scrolls
                .iter()
                .find(|n| n.owner == id)
                .unwrap()
                .initial_offset
                .y
        };
        assert_eq!(advance(&mut render, 1), 40.);
        assert_eq!(advance(&mut render, 200), 40.);
        assert_eq!(advance(&mut render, 270), 56.);
        assert_eq!(advance(&mut render, 330), 104.);
        let snap = hits.latest().unwrap();
        let cancel = router
            .event(
                &WindowEvent::Focused(false),
                now + Duration::from_millis(340),
                Some(viewport),
                Some(&snap),
            )
            .unwrap();
        render
            .dispatch_input(&tasks, cancel, router.mouse_position(), Some(snap), None)
            .unwrap();
        assert!(render.bars.targets().1.is_none());
        assert_eq!(advance(&mut render, 500), 104.);
        assert!(
            received
                .try_iter()
                .any(|task| matches!(task, DocumentTask::ScrollSync { .. }))
        );

        // Removing only the bar from a new document commit cancels its grab.
        let snap = hits.latest().unwrap();
        let down = router.synthetic(
            control::Request::Pointer(control::Pointer {
                kind: control::PointerKind::Down,
                x: point.x,
                y: point.y,
                button: 0,
                buttons: 1,
                modifiers: 0,
                pointer_id: 1,
                click_count: None,
            }),
            now + Duration::from_millis(510),
            viewport,
            Some(&snap),
        );
        render
            .dispatch_input(&tasks, down, router.mouse_position(), Some(snap), None)
            .unwrap();
        assert!(render.bars.targets().1.is_some());
        tree.generation = 0;
        Arc::make_mut(&mut tree.nodes.get_mut(&owner_id).unwrap().style)
            .box_paint
            .scrollbars = None;
        commit(&mut render, &mut document, &tree);
        render
            .mark_presented(520, now + Duration::from_millis(520), &tasks)
            .unwrap();
        assert!(render.bars.targets().1.is_none());
    }

    /// Paging repeats from the offset the compositor shows next, which can
    /// be ahead of the presented one, and stops where the thumb meets the
    /// pointer.
    #[test]
    fn track_paging_steps_from_the_compositors_offset() {
        use std::time::Duration;
        use vellium_types::{engine::ScrollbarTheme, fragment::FragmentKind};
        let (mut document, mut render, hits) = connect(StartupReplay::Disabled);
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime-control.velpak");
        let pack = crate::document::open_pack(&fixture).unwrap();
        let mut engine = StaticDocument::from_pack(
            &pack,
            url::Url::parse("http://vellium.invalid/").unwrap(),
            document.resources.clone(),
        )
        .unwrap()
        .with_visible_scrollbars(true);
        let viewport = vellium_types::render::Viewport {
            css: Size {
                width: 160.,
                height: 120.,
            },
            device: [160, 120],
            scale: 1.,
            epoch: 1,
        };
        let tick = crate::static_tick(viewport);
        let mut input = FrameInput {
            tick,
            media: Default::default(),
            scroll: Default::default(),
        };
        input.media.scrollbars.theme = ScrollbarTheme::Fluent;
        engine.update_layout(&input).unwrap();
        let (tree, mirror) = engine.snapshot();
        let mut tree = tree.clone();
        let owner = tree
            .nodes
            .values()
            .find(|n| n.kind != FragmentKind::Viewport && n.style.box_paint.scrollbars.is_some())
            .unwrap()
            .id;
        let scroll = tree.nodes.get_mut(&owner).unwrap().scroll.as_mut().unwrap();
        scroll.scrollport.size.height = 100.;
        scroll.content.size.height = 2000.;
        let port = scroll.scrollport;
        document.painter.commit(&tick, &tree, mirror).unwrap();
        render
            .compositor
            .adopt_latest(viewport, document.resources.watermark())
            .unwrap();
        let (tasks, _received) = mpsc::channel();
        let now = tick.vsync;
        render.mark_presented(1, now, &tasks).unwrap();
        let snapshot = hits.latest().unwrap();
        let point = Point {
            x: port.max_x() + 5.,
            y: port.origin.y + port.size.height * 0.6,
        };
        let hit = snapshot.scrollbar_at(point).unwrap();
        assert_eq!(
            hit.part,
            Some(vellium_types::fragment::ScrollbarPart::Track)
        );
        let geometry = hit.geometry.unwrap();
        let stop = geometry
            .drag_offset(
                point.y,
                vellium_paint::ScrollAxis::Vertical.length(geometry.thumb),
            )
            .ceil();
        let id = hit.node.owner;
        let mut router = InputRouter::default();
        let down = router.synthetic(
            control::Request::Pointer(control::Pointer {
                kind: control::PointerKind::Down,
                x: point.x,
                y: point.y,
                button: 0,
                buttons: 1,
                modifiers: 0,
                pointer_id: 1,
                click_count: None,
            }),
            now,
            viewport,
            Some(&snapshot),
        );
        render
            .dispatch_input(&tasks, down, router.mouse_position(), Some(snapshot), None)
            .unwrap();
        // Repeats with no frame presented in between.
        for ms in [300, 600, 900, 1200, 1500] {
            render
                .bars
                .repeat(&hits.latest().unwrap(), now + Duration::from_millis(ms));
        }
        render.compositor.latch_scroll();
        render.mark_presented(2, now, &tasks).unwrap();
        let shown = hits
            .latest()
            .unwrap()
            .scrolls
            .iter()
            .find(|n| n.owner == id)
            .unwrap()
            .initial_offset
            .y;
        assert!(0. < stop && stop < 1900., "{stop}");
        assert_eq!(shown, stop);
    }

    #[test]
    fn scroll_presentation_reports_one_boundary_change_at_the_stationary_mouse() {
        let (mut document, mut render, hits) = connect(StartupReplay::Disabled);
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/runtime-control.velpak");
        let pack = crate::document::open_pack(&fixture).unwrap();
        let url = url::Url::parse("http://vellium.invalid/").unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, document.resources.clone()).unwrap();
        let viewport = vellium_types::render::Viewport {
            css: Size {
                width: 80.0,
                height: 60.0,
            },
            device: [160, 120],
            scale: 2.0,
            epoch: 1,
        };
        let tick = crate::static_tick(viewport);
        engine
            .update_layout(&FrameInput {
                tick,
                media: Default::default(),
                scroll: Default::default(),
            })
            .unwrap();
        let (tree, mirror) = engine.snapshot();
        document.painter.commit(&tick, tree, mirror).unwrap();
        render
            .compositor
            .adopt_latest(viewport, document.resources.watermark())
            .unwrap();
        let (tasks, received) = mpsc::channel();
        let now = Instant::now();
        assert!(
            !render
                .mark_presented(1, now, &tasks)
                .unwrap()
                .boundary_updated
        );
        let first_hit = hits.latest().unwrap();
        let mut input = InputRouter::default();
        let movement = input
            .event(
                &WindowEvent::CursorMoved {
                    device_id: DeviceId::dummy(),
                    position: PhysicalPosition::new(16.0, 20.0),
                },
                now,
                Some(viewport),
                Some(&first_hit),
            )
            .unwrap();
        let before = movement.target;
        render
            .dispatch_input(
                &tasks,
                movement,
                input.mouse_position(),
                Some(first_hit.clone()),
                None,
            )
            .unwrap();
        assert!(matches!(
            received.try_recv().unwrap(),
            DocumentTask::Input { .. }
        ));

        let wheel = input.synthetic(
            control::Request::Wheel(control::Wheel {
                x: 8.0,
                y: 10.0,
                dx: 0.0,
                dy: 20.0,
                modifiers: 0,
            }),
            now,
            viewport,
            Some(&first_hit),
        );
        render
            .dispatch_input(
                &tasks,
                wheel,
                input.mouse_position(),
                Some(first_hit.clone()),
                None,
            )
            .unwrap();
        assert!(matches!(
            received.try_recv().unwrap(),
            DocumentTask::Input { .. }
        ));
        assert!(render.compositor.latch_scroll());
        assert!(Arc::ptr_eq(&first_hit, &hits.latest().unwrap()));
        assert!(received.try_recv().is_err());

        let presented = render.mark_presented(2, now, &tasks).unwrap();
        assert!(presented.scrolled && presented.boundary_updated);
        let scrolled_hit = hits.latest().unwrap();
        assert_eq!(first_hit.frame, scrolled_hit.frame);
        assert!(matches!(
            received.try_recv().unwrap(),
            DocumentTask::ScrollSync { .. }
        ));
        let DocumentTask::Input {
            task, reply: None, ..
        } = received.try_recv().unwrap()
        else {
            panic!("expected a one-way boundary update");
        };
        let point = Point { x: 8.0, y: 10.0 };
        assert_eq!(
            task.target,
            vellium_paint::hit_test(&scrolled_hit, point)
                .unwrap()
                .target
        );
        assert_ne!(task.target, before);
        assert_eq!(task.related, before);
        assert_eq!(task.time, now);
        assert!(matches!(task.input, Input::Pointer {
            kind: PointerKind::Move, boundary_update: true, css, button: -1, buttons: 0, samples, ..
        } if css == point && samples.is_empty()));
        assert!(
            !render
                .mark_presented(2, now, &tasks)
                .unwrap()
                .boundary_updated
        );
        assert!(received.try_recv().is_err());
    }

    /// Damage is as large as the glyphs reach. Glyphs that leave their line, that
    /// lean out of their boxes or that are turned must leave nothing behind.
    /// `VELLIUM_TEXT_SEEDS=0..500` runs other seeds than the usual few.
    #[test]
    fn text_drawn_over_the_last_frame_matches_a_whole_draw() {
        if std::env::var("VELLIUM_GPU_TESTS").as_deref() != Ok("1") {
            return;
        }
        let seeds = std::env::var("VELLIUM_TEXT_SEEDS").unwrap_or_else(|_| "0..6".into());
        let (from, to) = seeds.split_once("..").unwrap();
        let seeds = from.parse::<u64>().unwrap()..to.parse().unwrap();
        crate::parallel::map(seeds, crate::parallel::drawing_threads(), type_at_random);
    }

    fn type_at_random(seed: u64) {
        const PIECES: [&str; 14] = [
            "a",
            "W",
            "fj",
            "g\u{303}\u{303}\u{303}\u{303}\u{303}",
            "\u{327}\u{327}\u{327}",
            " ",
            "yQ/",
            "\u{5d0}\u{5d1}",
            "\u{1f600}",
            "\u{4e2d}\u{6587}",
            "f",
            "\u{645}\u{631}\u{62d}",
            "|",
            "long words here ",
        ];
        const STYLES: [&str; 10] = [
            "font: 16px serif",
            "font: italic 28px serif",
            "font: bold italic 21px/0.5 sans-serif",
            "font: 40px/12px serif",
            "font: 9px monospace; letter-spacing: -3px",
            "font: 17px cursive; text-shadow: 3px -9px 4px red",
            "font: 18px sans-serif; transform: rotate(7deg)",
            "font: 15px serif; transform: scale(1.7); transform-origin: 0 0",
            "font: 19px sans-serif; direction: rtl",
            "font: 13px serif; position: relative; left: .3px; top: .4px; text-decoration: underline wavy",
        ];
        let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
        let mut random = |below: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 33) as usize % below
        };
        let mut html = String::from("<!doctype html><body style='margin: 9px'>");
        for _ in 0..7 {
            let style = STYLES[random(STYLES.len())];
            html += &format!("<p style='margin: 3px; {style}'>start</p>");
        }
        let compiled = vellium_packer::compile_html_to_document_bin(&html, "/index.html").unwrap();
        let mut pack = vellium_packer::PackBuilder::new();
        let mime = vellium_packer::MimeSpec::Builtin(0);
        pack.add_entry(vellium_types::pack::DOCUMENT_PATH, mime, compiled.bytes)
            .unwrap();
        let pack = vellium_assets::Pack::from_bytes(pack.build().unwrap().into()).unwrap();
        let mut renderer = pollster::block_on(StaticRenderer::headless_on(
            vellium_gpu::AdapterPreference::Software,
        ))
        .unwrap();
        let (mut document, mut render, _) = connect(StartupReplay::Disabled);
        let url = url::Url::parse("http://vellium.invalid/").unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, document.resources.clone()).unwrap();
        let scale = [1.0, 1.25, 1.5, 2.0][random(4)];
        let viewport = vellium_types::render::Viewport {
            css: Size {
                width: 320.0,
                height: 260.0,
            },
            device: [320.0, 260.0].map(|side: f64| (side * scale) as u32),
            scale,
            epoch: 1 + seed,
        };
        let mut texts: Vec<Vec<&str>> = Vec::new();
        let mut nodes = Vec::new();
        for step in 0..12 {
            if step > 0 {
                let at = random(nodes.len());
                let text = &mut texts[at];
                for _ in 0..1 + random(2) {
                    if random(3) > 0 || text.is_empty() {
                        text.insert(random(text.len() + 1), PIECES[random(PIECES.len())]);
                    } else {
                        text.remove(random(text.len()));
                    }
                }
                let text: Vec<u16> = text.concat().encode_utf16().collect();
                engine
                    .flush(vellium_types::engine::DecodedBatch {
                        records: &[vellium_types::journal::Record {
                            op: vellium_types::journal::Opcode::SetText,
                            flags: 0,
                            a: nodes[at],
                            b: 0,
                            c: 0,
                        }],
                        strings: &[&text],
                        staged_bytes: &[],
                    })
                    .unwrap();
            }
            let tick = crate::static_tick(viewport);
            engine
                .update_layout(&FrameInput {
                    tick,
                    media: Default::default(),
                    scroll: Default::default(),
                })
                .unwrap();
            let (tree, mirror) = engine.snapshot();
            if step == 0 {
                let kind = vellium_types::fragment::FragmentKind::Text;
                let shown = tree.nodes.values().filter(|fragment| fragment.kind == kind);
                nodes = shown.map(|fragment| fragment.owner.raw()).collect();
                texts = vec![vec!["start"]; nodes.len()];
            }
            document.painter.commit(&tick, tree, mirror).unwrap();
            let latched = render.adopt(&mut renderer, tick, false).unwrap().unwrap();
            let over = renderer.render_cached_rgba(latched.frame).unwrap();
            let whole = renderer.render_rgba(latched.frame).unwrap();
            let pixels = |rgba: &[u8]| rgba.as_chunks::<4>().0.to_vec();
            let (over, whole) = (pixels(&over), pixels(&whole));
            let wrong = over.iter().zip(&whole).filter(|(a, b)| a != b).count();
            assert_eq!(wrong, 0, "seed {seed}, step {step}: {html} {texts:?}");
        }
    }
}
