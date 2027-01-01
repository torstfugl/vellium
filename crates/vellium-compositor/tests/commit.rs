// SPDX-License-Identifier: MIT

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use vellium_compositor::{Compositor, FrameMailbox, HitSnapshots, Painter, ScrollOffsets};
use vellium_paint::{Damage, hit_test};
use vellium_types::{
    NodeId, Point, Rect, ScrollOffset, Size,
    fragment::{
        AnimatedValue, AnimationDirection, AnimationFill, AnimationKeyframe, ArtValues, AtomId,
        CompositorAnimation, Easing, Filter, Fragment, FragmentContent, FragmentId, FragmentKind,
        FragmentTree, LengthPercentage, MirrorRead, NodeKind, NodeRead, PaintColor, PaintValues,
        Position2D, ScrollFrame, Transform,
    },
    host::DeltaMode,
    render::{
        FrameId, FramePainter, FrameTick, PaintError, ResourceSeq, ResourceUpdate, Viewport,
        resource_channel,
    },
};

const ROOT: FragmentId = FragmentId(1);
const BOX: FragmentId = FragmentId(2);
const TARGET: NodeId = NodeId::from_raw(0x2_000002);

struct Mirror;

impl MirrorRead for Mirror {
    fn document(&self) -> NodeId {
        NodeId::NONE
    }
    fn node(&self, id: NodeId) -> Option<NodeRead<'_>> {
        (id == TARGET || id.raw() >= block(0).raw()).then(|| NodeRead {
            kind: NodeKind::Element,
            links: Default::default(),
            name: None,
            attrs: Vec::new(),
            text: None,
            state: Default::default(),
            own: Default::default(),
            descendants: Default::default(),
            listeners: Default::default(),
        })
    }
    fn atom(&self, _: AtomId) -> Option<&[u16]> {
        None
    }
}

fn tree(x: f32) -> FragmentTree {
    let viewport = Fragment {
        id: ROOT,
        owner: NodeId::NONE,
        kind: FragmentKind::Viewport,
        parent: None,
        containing_block: None,
        children: Box::new([BOX]),
        border_box: Rect::new(0.0, 0.0, 200.0, 200.0),
        padding: Default::default(),
        margin: Default::default(),
        border: Default::default(),
        first_baseline: None,
        last_baseline: None,
        scrollable_overflow: Rect::default(),
        scroll: None,
        sticky: None,
        content: vellium_types::fragment::FragmentContent::None,
        style: Arc::new(PaintValues::default()),
    };
    let child = Fragment {
        id: BOX,
        owner: TARGET,
        kind: FragmentKind::Box,
        parent: Some(ROOT),
        containing_block: Some(ROOT),
        children: Box::new([]),
        border_box: Rect::new(x, 10.0, 20.0, 20.0),
        padding: Default::default(),
        margin: Default::default(),
        border: Default::default(),
        first_baseline: None,
        last_baseline: None,
        scrollable_overflow: Rect::default(),
        scroll: None,
        sticky: None,
        content: vellium_types::fragment::FragmentContent::None,
        style: Arc::new(PaintValues {
            art: ArtValues {
                background_color: PaintColor::srgb(1.0, 0.0, 0.0, 1.0),
                ..Default::default()
            },
            ..PaintValues::default()
        }),
    };
    FragmentTree {
        root: ROOT,
        caret: None,
        ime_area: None,
        nodes: [(ROOT, viewport), (BOX, child)].into(),
        generation: 0,
        scroll_revision: 0,
    }
}

fn tick(sequence: u64, epoch: u64) -> FrameTick {
    let now = Instant::now();
    FrameTick {
        sequence,
        vsync: now,
        present_at: now,
        commit_deadline: now,
        viewport: Viewport {
            css: Size {
                width: 200.0,
                height: 200.0,
            },
            device: [400, 400],
            scale: 2.0,
            epoch,
        },
    }
}

#[test]
fn newest_commit_wins_and_damage_recovers_when_the_base_was_skipped() {
    let mailbox = Arc::new(FrameMailbox::default());
    let snapshots = Arc::new(HitSnapshots::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender);
    let mut compositor = Compositor::new(mailbox, snapshots.clone());

    let tick = tick(10, 1);
    assert_eq!(
        painter.commit(&tick, &tree(10.0), &Mirror).unwrap(),
        FrameId(1)
    );
    assert_eq!(
        compositor
            .adopt_latest(tick.viewport, ResourceSeq(0))
            .unwrap()
            .damage,
        &Damage::Full
    );
    assert!(snapshots.latest().is_none());
    assert!(compositor.mark_presented());
    let first_snapshot = snapshots.latest().unwrap();
    assert_eq!(first_snapshot.frame, FrameId(1));
    assert!(
        compositor
            .adopt_latest(tick.viewport, ResourceSeq(0))
            .is_none()
    );
    assert_eq!(compositor.current().unwrap().id, FrameId(1));

    painter.commit(&tick, &tree(30.0), &Mirror).unwrap();
    painter.commit(&tick, &tree(60.0), &Mirror).unwrap();
    let adoption = compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    assert_eq!(adoption.frame.id, FrameId(3));
    assert_eq!(adoption.damage, &Damage::Full);
    assert!(matches!(
        adoption.frame.frame.damage,
        Damage::Rects {
            base: FrameId(2),
            ..
        }
    ));

    painter.commit(&tick, &tree(80.0), &Mirror).unwrap();
    assert_eq!(
        compositor
            .adopt_latest(tick.viewport, ResourceSeq(0))
            .unwrap()
            .damage,
        &Damage::Rects {
            base: FrameId(3),
            rects: Box::new([
                Rect::new(59.5, 9.5, 21.0, 21.0),
                Rect::new(79.5, 9.5, 21.0, 21.0)
            ]),
        },
    );
    assert_eq!(snapshots.latest().unwrap().frame, FrameId(1));
    assert!(compositor.mark_presented());
    assert!(!compositor.mark_presented());
    let latest_snapshot = snapshots.latest().unwrap();
    assert_eq!(latest_snapshot.frame, FrameId(4));
    assert_eq!(
        hit_test(&first_snapshot, Point { x: 15.0, y: 15.0 })
            .unwrap()
            .target,
        TARGET
    );
    assert_eq!(
        hit_test(&latest_snapshot, Point { x: 85.0, y: 15.0 })
            .unwrap()
            .target,
        TARGET
    );
    assert!(hit_test(&latest_snapshot, Point { x: 15.0, y: 15.0 }).is_none());
}

#[test]
fn only_a_compatible_viewport_and_applied_resources_can_publish_a_hit_snapshot() {
    let mailbox = Arc::new(FrameMailbox::default());
    let snapshots = Arc::new(HitSnapshots::default());
    let (sender, resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender.clone());
    let mut compositor = Compositor::new(mailbox, snapshots.clone());

    let original = tick(1, 1);
    let resized = tick(2, 2);
    sender
        .send(ResourceUpdate::ResizeCanvas {
            id: TARGET,
            size: [200, 200],
        })
        .unwrap();
    painter.commit(&original, &tree(10.0), &Mirror).unwrap();
    sender
        .send(ResourceUpdate::ResizeCanvas {
            id: TARGET,
            size: [300, 300],
        })
        .unwrap();
    painter.commit(&resized, &tree(30.0), &Mirror).unwrap();

    assert!(
        compositor
            .adopt_latest(original.viewport, ResourceSeq(2))
            .is_none()
    );
    let applied = resources.try_recv().unwrap().seq;
    assert_eq!(applied, ResourceSeq(1));
    assert!(compositor.adopt_latest(resized.viewport, applied).is_none());
    assert!(snapshots.latest().is_none());
    let applied = resources.try_recv().unwrap().seq;
    assert_eq!(applied, ResourceSeq(2));
    let adoption = compositor.adopt_latest(resized.viewport, applied).unwrap();
    assert_eq!(adoption.frame.id, FrameId(2));
    assert_eq!(adoption.damage, &Damage::Full);
    assert!(compositor.mark_presented());
    assert_eq!(snapshots.latest().unwrap().viewport, resized.viewport);
    assert_eq!(
        painter.hit_test(&tree(30.0), &Mirror, Point { x: 35.0, y: 15.0 }),
        Some(TARGET)
    );
}

#[test]
fn a_rejected_commit_leaves_the_previous_commit_available() {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender);
    let tick = tick(1, 1);
    painter.commit(&tick, &tree(10.0), &Mirror).unwrap();
    let mut invalid = tree(50.0);
    invalid.nodes.remove(&BOX);
    assert!(painter.commit(&tick, &invalid, &Mirror).is_err());
    assert_eq!(mailbox.take_latest().unwrap().id, FrameId(1));
    assert_eq!(
        painter.commit(&tick, &tree(50.0), &Mirror).unwrap(),
        FrameId(2)
    );
}

#[test]
fn late_commit_waits_for_the_following_latch() {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender);
    let mut compositor = Compositor::new(mailbox, Arc::default());
    let tick = tick(1, 1);
    painter.commit(&tick, &tree(10.0), &Mirror).unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();

    let deadline = Instant::now() - Duration::from_millis(1);
    painter.commit(&tick, &tree(30.0), &Mirror).unwrap();
    assert!(
        compositor
            .adopt_before(tick.viewport, ResourceSeq(0), Some(deadline))
            .is_none()
    );
    assert_eq!(compositor.current().unwrap().id, FrameId(1));
    let next = compositor
        .adopt_before(tick.viewport, ResourceSeq(0), Some(Instant::now()))
        .unwrap();
    assert_eq!(next.frame.id, FrameId(2));
}

#[test]
fn retained_animations_publish_the_sampled_transform_and_restore_unfilled_values() {
    let mailbox = Arc::new(FrameMailbox::default());
    let hits = Arc::new(HitSnapshots::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender).with_hit_snapshots(Arc::clone(&hits));
    let mut compositor = Compositor::new(mailbox, Arc::clone(&hits));
    let tick = tick(1, 1);
    let track = |id, from, to| CompositorAnimation {
        id,
        start: tick.vsync,
        delay_seconds: 0.0,
        duration: Duration::from_secs(2),
        iterations: 1.0,
        direction: AnimationDirection::Normal,
        fill: AnimationFill::None,
        keyframes: Box::new([
            AnimationKeyframe {
                offset: 0.0,
                value: from,
                easing: Easing::Linear,
            },
            AnimationKeyframe {
                offset: 1.0,
                value: to,
                easing: Easing::Linear,
            },
        ]),
    };
    let mut tree = tree(10.0);
    Arc::make_mut(&mut tree.nodes.get_mut(&BOX).unwrap().style)
        .properties
        .animations = Box::new([
        track(
            1,
            AnimatedValue::Transform(Box::new([])),
            AnimatedValue::Transform(Box::new([Transform::Translate {
                xy: Position2D {
                    x: LengthPercentage {
                        px: 60.0,
                        fraction: 0.0,
                    },
                    y: Default::default(),
                },
                z: 0.0,
            }])),
        ),
        track(2, AnimatedValue::Opacity(1.0), AnimatedValue::Opacity(0.0)),
        track(
            3,
            AnimatedValue::Filter(Box::new([])),
            AnimatedValue::Filter(Box::new([Filter::Blur(6.0)])),
        ),
    ]);
    let id = painter.commit(&tick, &tree, &Mirror).unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    assert!(compositor.latch_animations(tick.vsync).running);
    assert!(compositor.mark_presented());
    let old = hits.latest().unwrap();
    let point = Point { x: 45.0, y: 15.0 };
    assert!(hit_test(&old, point).is_none());

    let sample = compositor.latch_animations(tick.vsync + Duration::from_secs(1));
    assert!(sample.running && sample.changed);
    let frame = compositor.current().unwrap();
    assert_eq!(frame.id, id);
    let effect = &frame.frame.property_trees.effects[1];
    assert_eq!(effect.opacity, 0.5);
    assert_eq!(&*effect.filters, &[vellium_paint::Filter::Blur(3.0)]);
    assert!(hit_test(&hits.latest().unwrap(), point).is_none());
    assert!(compositor.mark_presented());
    assert_eq!(
        hit_test(&hits.latest().unwrap(), point).unwrap().target,
        TARGET
    );
    assert_eq!(painter.hit_test(&tree, &Mirror, point), Some(TARGET));

    let end = compositor.latch_animations(tick.vsync + Duration::from_secs(2));
    assert!(!end.running && end.changed);
    assert!(compositor.mark_presented());
    let effect = &compositor.current().unwrap().frame.property_trees.effects[1];
    assert_eq!(effect.opacity, 1.0);
    assert!(effect.filters.is_empty());
    assert!(hit_test(&hits.latest().unwrap(), point).is_none());
}

#[test]
fn a_painter_that_keeps_its_inputs_draws_what_a_new_one_does() {
    let painted =
        |painter: &mut Painter, mailbox: &Arc<FrameMailbox>, tree: &FragmentTree, sequence| {
            let tick = tick(sequence, 1);
            painter.commit(&tick, tree, &Mirror).unwrap();
            let mut compositor = Compositor::new(mailbox.clone(), Arc::default());
            compositor
                .adopt_latest(tick.viewport, ResourceSeq(0))
                .unwrap();
            compositor.current().unwrap().frame.clone()
        };
    let painter = || {
        let mailbox = Arc::new(FrameMailbox::default());
        let (sender, _resources) = resource_channel();
        (Painter::new(mailbox.clone(), sender), mailbox)
    };
    let (mut kept, kept_mailbox) = painter();
    let mut tree = tree(10.0);
    const ADDED: FragmentId = FragmentId(3);
    let edits: [&dyn Fn(&mut FragmentTree); 5] = [
        &|_| {},
        &|tree| tree.nodes.get_mut(&BOX).unwrap().border_box.origin.y = 60.0,
        &|tree| {
            let mut added = tree.nodes[&BOX].clone();
            added.id = ADDED;
            added.border_box.origin.x = 90.0;
            tree.nodes.insert(ADDED, added);
            tree.nodes.get_mut(&ROOT).unwrap().children = Box::new([BOX, ADDED]);
        },
        &|tree| {
            let style = &mut tree.nodes.get_mut(&ADDED).unwrap().style;
            Arc::make_mut(style).art.background_color = PaintColor::BLACK;
        },
        &|tree| {
            tree.nodes.remove(&BOX);
            tree.nodes.get_mut(&ROOT).unwrap().children = Box::new([ADDED]);
        },
    ];
    for (index, edit) in edits.into_iter().enumerate() {
        edit(&mut tree);
        let (mut new, new_mailbox) = painter();
        let sequence = index as u64 + 1;
        let a = painted(&mut kept, &kept_mailbox, &tree, sequence);
        let b = painted(&mut new, &new_mailbox, &tree, sequence);
        assert!(!a.display_list.is_empty());
        assert_eq!(a.display_list, b.display_list, "edit {index}");
        assert_eq!(a.property_trees, b.property_trees, "edit {index}");
    }
}

#[test]
fn wheel_presents_new_geometry_without_a_document_commit() {
    let mailbox = Arc::new(FrameMailbox::default());
    let snapshots = Arc::new(HitSnapshots::default());
    let scroll = Arc::new(ScrollOffsets::default());
    let (sender, _resources) = resource_channel();
    let mut painter =
        Painter::new(mailbox.clone(), sender).with_scroll_offsets(Arc::clone(&scroll));
    let mut compositor =
        Compositor::new(mailbox, Arc::clone(&snapshots)).with_scroll_offsets(Arc::clone(&scroll));
    let tick = tick(1, 1);
    let mut tree = tree(10.0);
    let root = tree.nodes.get_mut(&ROOT).unwrap();
    root.scroll = Some(Box::new(ScrollFrame {
        owner: root.owner,
        offset: Point::default(),
        generation: 0,
        moved: Default::default(),
        scrollport: root.border_box,
        content: Rect::new(0.0, 0.0, 200.0, 400.0),
        pixel: [0.0; 2],
        gutter: Default::default(),
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
    }));
    tree.generation = 1;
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
    let frame = painter.commit(&tick, &tree, &Mirror).unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    assert!(compositor.mark_presented());
    let visible = snapshots.latest().unwrap();
    let pointer = Point { x: 15.0, y: 5.0 };
    assert!(hit_test(&visible, pointer).is_none());

    assert!(scroll.wheel(
        &visible.scrolls,
        &[vellium_types::DocumentId::ROOT.node(NodeId::NONE)],
        [0.0, 12.0],
        DeltaMode::Pixel,
        None
    ));
    assert!(
        compositor
            .adopt_latest(tick.viewport, ResourceSeq(0))
            .is_none()
    );
    assert!(compositor.latch_scroll());
    assert!(compositor.take_scroll_echo().is_empty());
    assert!(hit_test(&snapshots.latest().unwrap(), pointer).is_none());
    assert!(compositor.mark_presented());

    let latched = snapshots.latest().unwrap();
    assert_eq!(latched.frame, frame);
    assert_eq!(hit_test(&latched, pointer).unwrap().target, TARGET);
    assert_eq!(painter.hit_test(&tree, &Mirror, pointer), Some(TARGET));
    assert_eq!(
        compositor.take_scroll_echo(),
        [ScrollOffset {
            owner: vellium_types::DocumentId::ROOT.node(NodeId::NONE),
            offset: Point { x: 0.0, y: 12.0 },
            generation: 1,
        }]
    );
    assert!(!compositor.latch_scroll());
    assert!(!compositor.mark_presented());
    let list = Arc::clone(&compositor.current().unwrap().frame.display_list);
    let now = tick.vsync;
    let sample = compositor.latch_animations(now);
    assert!(sample.changed && sample.running);
    assert!(compositor.mark_presented());
    let state = |hits: &HitSnapshots| hits.latest().unwrap().scrolls[1].scrollbar_interaction[1];
    assert_eq!(state(&snapshots).overlay_opacity, 1.);
    assert_eq!(
        snapshots.latest().unwrap().scrolls[1].scrollbar_interaction[0].overlay_opacity,
        0.
    );
    let thumb = vellium_compositor::ScrollbarTarget {
        owner: vellium_types::DocumentId::ROOT.node(NodeId::NONE),
        slot: 1,
        part: vellium_types::fragment::ScrollbarPart::Thumb,
    };
    compositor.set_scrollbar_targets(Some(thumb), Some(thumb));
    let later = |ms| now + std::time::Duration::from_millis(ms);
    assert!(compositor.latch_animations(later(50)).running);
    compositor.latch_animations(later(200));
    assert!(compositor.mark_presented());
    assert_eq!(state(&snapshots).expansion, 1.);
    // The document still has generation zero and the unfaded rest state.
    painter.commit(&tick, &tree, &Mirror).unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    compositor.latch_animations(later(210));
    compositor.mark_presented();
    let stale = snapshots.latest().unwrap();
    assert_eq!(stale.scrolls[1].initial_offset.y, 12.);
    assert_eq!(stale.scrolls[1].generation, 1);
    assert_eq!(
        state(&snapshots).state,
        vellium_types::fragment::ScrollbarPartState::Pressed
    );
    assert!(Arc::ptr_eq(
        &list,
        &compositor.current().unwrap().frame.display_list
    ));
    compositor.set_scrollbar_targets(None, None);
    assert!(compositor.latch_animations(later(300)).running);
    assert!(compositor.latch_animations(later(925)).running);
    compositor.mark_presented();
    assert!((state(&snapshots).overlay_opacity - 0.5).abs() < 0.001);
    let end = compositor.latch_animations(later(1100));
    assert!(end.changed && !end.running);
    compositor.mark_presented();
    assert_eq!(state(&snapshots).overlay_opacity, 0.);
}

#[test]
fn an_unchanged_tree_reuses_its_paint_and_follows_new_resources() {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender.clone());
    let tick = tick(1, 1);
    let generation = |generation| FragmentTree {
        generation,
        ..tree(10.0)
    };
    let mut commit = |tree: &FragmentTree| {
        painter.commit(&tick, tree, &Mirror).unwrap();
        mailbox.take_latest().unwrap()
    };

    let first = commit(&generation(7));
    let same = commit(&generation(7));
    assert!(Arc::ptr_eq(
        &first.frame.display_list,
        &same.frame.display_list
    ));
    assert_eq!(
        same.frame.damage,
        Damage::Rects {
            base: first.id,
            rects: Box::new([]),
        }
    );

    sender
        .send(ResourceUpdate::ResizeCanvas {
            id: TARGET,
            size: [1, 1],
        })
        .unwrap();
    let drawn = commit(&generation(7));
    assert!(Arc::ptr_eq(
        &first.frame.display_list,
        &drawn.frame.display_list
    ));
    assert_eq!(drawn.frame.resource_updates, sender.watermark());
    assert_eq!(drawn.frame.damage, Damage::Full);

    for tree in [generation(8), generation(0), generation(0)] {
        let rebuilt = commit(&tree);
        assert!(!Arc::ptr_eq(
            &first.frame.display_list,
            &rebuilt.frame.display_list
        ));
    }
}

#[test]
fn nested_wheel_hits_latch_and_echo_to_their_own_documents() {
    use vellium_types::{DocumentId, render::EmbeddedDocument};
    let (resources, _updates) = resource_channel();
    let child_resources = resources.child_document().unwrap();
    let child_id = child_resources.document();
    let scroll = Arc::<ScrollOffsets>::default();
    let mailbox = Arc::<FrameMailbox>::default();
    let hits = Arc::<HitSnapshots>::default();
    let mut painter = Painter::new(mailbox.clone(), resources)
        .with_scroll_offsets(scroll.clone())
        .with_hit_snapshots(hits.clone());
    let child_painter = painter.child_painters()(child_resources);
    let mut compositor = Compositor::new(mailbox, hits.clone()).with_scroll_offsets(scroll.clone());
    let port = |size, overflow_y| ScrollFrame {
        owner: NodeId::from_raw(1),
        offset: Point::default(),
        generation: 0,
        moved: Default::default(),
        scrollport: Rect::new(0., 0., size, size),
        content: Rect::new(0., 0., size, size + overflow_y),
        pixel: [0.0; 2],
        gutter: Default::default(),
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
    };
    let mut parent = tree(10.);
    parent.nodes.get_mut(&ROOT).unwrap().scroll = Some(Box::new(port(200., 100.)));
    let iframe = parent.nodes.get_mut(&BOX).unwrap();
    iframe.kind = FragmentKind::EmbeddedDocument;
    iframe.border_box = Rect::new(10., 10., 80., 80.);
    let mut child = tree(10.);
    let child_root = child.nodes.get_mut(&ROOT).unwrap();
    child_root.border_box = Rect::new(0., 0., 80., 80.);
    child_root.scroll = Some(Box::new(port(80., 5.)));
    let tick = tick(1, 1);
    painter
        .commit_documents(
            &tick,
            &parent,
            &Mirror,
            vellium_types::render::WindowDocuments {
                children: &[EmbeddedDocument {
                    id: child_id,
                    owner: DocumentId::ROOT.node(TARGET),
                    fragments: &child,
                    mirror: &Mirror,
                }],
                menu: None,
            },
            Default::default(),
        )
        .unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    assert!(compositor.mark_presented());
    let presented = hits.latest().unwrap();
    let hit = hit_test(&presented, Point { x: 30., y: 30. }).unwrap();
    let local = Point { x: 15., y: 7. };
    assert_eq!(child_painter.hit_test(&child, &Mirror, local), None);
    let node = NodeId::from_raw(1);
    assert_eq!(
        &*hit.scroll_chain,
        &[child_id.node(node), DocumentId::ROOT.node(node)]
    );
    assert!(scroll.wheel(
        &presented.scrolls,
        &hit.scroll_chain,
        [0., 20.],
        DeltaMode::Pixel,
        None
    ));
    assert!(compositor.latch_scroll());
    assert!(compositor.mark_presented());
    assert_eq!(child_painter.hit_test(&child, &Mirror, local), Some(TARGET));
    let echo = compositor.take_scroll_echo();
    assert_eq!(
        echo.iter()
            .map(|o| (o.owner, o.offset.y))
            .collect::<Vec<_>>(),
        [
            (DocumentId::ROOT.node(node), 15.),
            (child_id.node(node), 5.)
        ]
    );
}

#[test]
fn scrollbar_capture_and_generations_belong_to_the_presented_document() {
    use vellium_types::{
        DocumentId, engine::ScrollbarTheme, fragment::ScrollbarAppearance, render::EmbeddedDocument,
    };
    let (resources, _updates) = resource_channel();
    let child_resources = resources.child_document().unwrap();
    let child_id = child_resources.document();
    let mailbox = Arc::new(FrameMailbox::default());
    let snapshots = Arc::new(HitSnapshots::default());
    let offsets = Arc::new(ScrollOffsets::default());
    let mut painter = Painter::new(mailbox.clone(), resources).with_scroll_offsets(offsets.clone());
    let mut compositor =
        Compositor::new(mailbox, snapshots.clone()).with_scroll_offsets(offsets.clone());

    // Both viewport scrollers have the same document-local node ID.
    let viewport_tree = |size| {
        let mut tree = tree(10.);
        let root = tree.nodes.get_mut(&ROOT).unwrap();
        root.border_box = Rect::new(0., 0., size, size);
        root.scroll = Some(Box::new(ScrollFrame {
            owner: TARGET,
            offset: Point::default(),
            generation: 0,
            moved: Default::default(),
            scrollport: Rect::new(0., 0., size - 15., size),
            content: Rect::new(0., 0., size - 15., size + 400.),
            pixel: [0.0; 2],
            gutter: vellium_types::fragment::Edges {
                right: 15.,
                ..Default::default()
            },
            scroll_x: false,
            scroll_y: true,
            clip_x: true,
            clip_y: true,
        }));
        Arc::make_mut(&mut root.style).box_paint.scrollbars = Some(Arc::new(ScrollbarAppearance {
            theme: ScrollbarTheme::Fluent,
            overlay: false,
            left: false,
            thin: false,
            thickness: [0., 15.],
            colors: None,
            custom: None,
        }));
        tree
    };
    let mut parent = viewport_tree(200.);
    let iframe = parent.nodes.get_mut(&BOX).unwrap();
    iframe.kind = FragmentKind::EmbeddedDocument;
    iframe.border_box = Rect::new(10., 60., 80., 80.);
    let child = viewport_tree(80.);
    let embedded = [EmbeddedDocument {
        id: child_id,
        owner: DocumentId::ROOT.node(TARGET),
        fragments: &child,
        mirror: &Mirror,
    }];
    let tick = tick(1, 1);
    let frame = painter
        .commit_documents(
            &tick,
            &parent,
            &Mirror,
            vellium_types::render::WindowDocuments {
                children: &embedded,
                menu: None,
            },
            Default::default(),
        )
        .unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    assert!(compositor.mark_presented());
    let list = compositor.current().unwrap().frame.display_list.clone();
    let outer = DocumentId::ROOT.node(TARGET);
    let inner = child_id.node(TARGET);
    for (point, owner, value, generation) in [
        (Point { x: 192., y: 30. }, outer, 41., 1),
        (Point { x: 84., y: 50. }, inner, 33., 1),
        (Point { x: 192., y: 80. }, outer, 94., 2),
    ] {
        let snapshot = snapshots.latest().unwrap();
        let hit = snapshot
            .scrollbar_at(point)
            .expect("presented vertical scrollbar");
        assert_eq!(hit.node.owner, owner);
        let cursor = hit_test(&snapshot, point).unwrap().cursor;
        assert_eq!(cursor, vellium_types::fragment::Cursor::Default);
        let axis = hit.axis.unwrap();
        let captured = snapshot
            .captured_scrollbar(owner, axis as usize, Point { x: 170., y: 180. })
            .unwrap();
        assert_eq!(captured.node.owner, owner);
        assert!(offsets.scrollbar(captured.node, axis, value, false));
        assert!(compositor.latch_scroll());
        assert!(compositor.take_scroll_echo().is_empty());
        assert!(compositor.mark_presented());
        assert_eq!(snapshots.latest().unwrap().frame, frame);
        assert!(Arc::ptr_eq(
            &list,
            &compositor.current().unwrap().frame.display_list
        ));
        assert_eq!(
            compositor.take_scroll_echo(),
            [ScrollOffset {
                owner,
                offset: Point { x: 0., y: value },
                generation
            }]
        );
    }
    painter
        .commit_documents(
            &tick,
            &parent,
            &Mirror,
            vellium_types::render::WindowDocuments {
                children: &embedded,
                menu: None,
            },
            Default::default(),
        )
        .unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    compositor.mark_presented();
    let stale = snapshots.latest().unwrap();
    for (owner, value, generation) in [(outer, 94., 2), (inner, 33., 1)] {
        let node = stale
            .scrolls
            .iter()
            .find(|node| node.owner == owner && node.axes[1])
            .unwrap();
        assert_eq!(
            (node.initial_offset.y, node.generation),
            (value, generation)
        );
    }
}

#[test]
fn a_private_menu_shares_the_frame_and_offsets_app_hits_and_ime() {
    use vellium_types::{
        DocumentId,
        render::{MenuSnapshot, WindowDocuments},
    };
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _receiver) = resource_channel();
    let menu_sender = sender.child_document().unwrap();
    let menu_id = menu_sender.document();
    let snapshots = Arc::new(HitSnapshots::default());
    let overlay = Arc::new(vellium_compositor::DragOverlaySlot::default());
    let mut compositor = Compositor::new(mailbox.clone(), snapshots.clone());
    let mut painter = Painter::new(mailbox.clone(), sender)
        .with_hit_snapshots(snapshots.clone())
        .with_drag_overlay(overlay.clone());
    let mut app = tree(10.);
    let area = Rect::new(15., 12., 1., 14.);
    app.ime_area = Some(area);
    app.caret = Some(vellium_types::fragment::InsertionCaret {
        fragment: BOX,
        host: TARGET,
        focus: (TARGET, 0),
        upstream: false,
        edit_revision: 0,
    });
    app.nodes.get_mut(&BOX).unwrap().content =
        vellium_types::fragment::FragmentContent::EditingRect(PaintColor::BLACK);
    app.generation = 1;
    let mut menu = tree(10.);
    menu.generation = 1;
    let tick = tick(1, 1);
    let docs = WindowDocuments {
        children: &[],
        menu: Some(MenuSnapshot {
            id: menu_id,
            fragments: &menu,
            mirror: &Mirror,
            app_viewport: Rect::new(0., 24., 200., 176.),
            active: true,
        }),
    };
    painter
        .commit_documents(&tick, &app, &Mirror, docs, Default::default())
        .unwrap();
    let first = compositor
        .adopt_latest(tick.viewport, menu_sender.watermark())
        .unwrap()
        .frame
        .clone();
    compositor.mark_presented();
    assert_eq!(
        first.frame.window_ime_area(),
        Some(Rect::new(15., 36., 1., 14.))
    );
    assert_eq!(first.frame.focus.active_document, DocumentId::ROOT);
    let hits = vellium_paint::HitSnapshot::new(&first);
    assert_eq!(hits.regions.active_menu, Some(menu_id));
    assert_eq!(
        hit_test(&hits, Point { x: 15., y: 15. }).unwrap().document,
        menu_id
    );
    let hit = hit_test(&hits, Point { x: 15., y: 39. }).unwrap();
    assert_eq!(
        (hit.document, hit.local),
        (DocumentId::ROOT, Point { x: 15., y: 15. })
    );
    painter
        .commit_documents(&tick, &app, &Mirror, docs, Default::default())
        .unwrap();
    assert!(Arc::ptr_eq(
        &first.frame.display_list,
        &mailbox.take_latest().unwrap().frame.display_list
    ));
    // Taking keyboard input in the menu preserves the app field's blink
    // deadline and its candidate rectangle, including during the off phase.
    let off_tick = FrameTick {
        vsync: painter.next_caret_blink().unwrap(),
        ..tick
    };
    painter
        .commit_documents(&off_tick, &app, &Mirror, docs, Default::default())
        .unwrap();
    let off = mailbox.take_latest().unwrap();
    assert_eq!(
        off.frame.display_list.len() + 1,
        first.frame.display_list.len()
    );
    assert_eq!(off.frame.window_ime_area(), first.frame.window_ime_area());
    assert_eq!(off.frame.hit_test.active_menu, Some(menu_id));
    let mut dismissed = docs;
    dismissed.menu.as_mut().unwrap().active = false;
    painter
        .commit_documents(&off_tick, &app, &Mirror, dismissed, Default::default())
        .unwrap();
    let closed = mailbox.take_latest().unwrap();
    assert!(closed.frame.hit_test.active_menu.is_none());
    assert_eq!(closed.frame.window_ime_area(), off.frame.window_ime_area());
    // Drag pointers arrive in window coordinates (the DOM reports screenX and
    // screenY, which already include the menu bar), so the overlay uses them
    // unchanged.
    let pointer = Point { x: 15., y: 36. };
    painter.set_drag_image(
        &app,
        &Mirror,
        Some(vellium_types::render::DragImageSpec {
            target: vellium_types::DocumentId::ROOT.node(TARGET),
            hotspot: Point::default(),
            pointer,
            dpr: 2.,
        }),
        None,
    );
    assert_eq!(
        overlay.snapshot().1.unwrap().pointer,
        Point { x: 15., y: 36. }
    );
    painter.move_drag_image(Point { x: 65., y: 42. });
    assert_eq!(
        overlay.snapshot().1.unwrap().pointer,
        Point { x: 65., y: 42. }
    );
    painter.commit(&off_tick, &app, &Mirror).unwrap();
    let cleared = mailbox.take_latest().unwrap();
    assert_eq!(cleared.frame.window_ime_area(), Some(area));
    assert!(cleared.frame.hit_test.active_menu.is_none());
}

#[test]
fn a_continuous_stream_of_late_commits_still_advances_every_latch() {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender);
    let mut compositor = Compositor::new(mailbox.clone(), Arc::default());
    let tick = tick(1, 1);
    for index in 1..=10 {
        let cutoff = tick.vsync + Duration::from_millis(index * 16);
        painter.commit(&tick, &tree(index as f32), &Mirror).unwrap();
        let mut frame = mailbox.take_latest().unwrap();
        Arc::make_mut(&mut frame)
            .publication
            .as_mut()
            .unwrap()
            .committed = cutoff + Duration::from_millis(1);
        mailbox.publish(frame);
        let frame = compositor.adopt_before(tick.viewport, ResourceSeq(0), Some(cutoff));
        assert_eq!(
            frame.map(|a| a.frame.id),
            (index > 1).then_some(FrameId(index - 1))
        );
        assert!(compositor.has_pending_frame());
    }
    assert_eq!(
        compositor
            .adopt_latest(tick.viewport, ResourceSeq(0))
            .unwrap()
            .frame
            .id,
        FrameId(10)
    );
    assert!(!compositor.has_pending_frame());
}

#[test]
fn a_publish_during_drain_cannot_displace_the_frame_whose_prefix_was_drained() {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender.clone());
    let mut compositor = Compositor::new(mailbox, Arc::default());
    let tick = tick(1, 1);
    painter.commit(&tick, &tree(10.0), &Mirror).unwrap();
    let through = compositor.latch_prefix(tick.viewport, None);
    sender
        .send(ResourceUpdate::ResizeCanvas {
            id: TARGET,
            size: [300, 300],
        })
        .unwrap();
    painter.commit(&tick, &tree(20.0), &Mirror).unwrap();
    assert_eq!(
        compositor
            .adopt_latest(tick.viewport, through)
            .unwrap()
            .frame
            .id,
        FrameId(1)
    );
    let through = compositor.latch_prefix(tick.viewport, None);
    assert_eq!(through, ResourceSeq(1));
    assert_eq!(
        compositor
            .adopt_latest(tick.viewport, through)
            .unwrap()
            .frame
            .id,
        FrameId(2)
    );
}

/// The box under a scrolling root. `offset` is the root's scroll, and it
/// carries `generation` and `revision` as the engine numbers them.
fn scrolled(offset: f32, generation: u64, revision: u64) -> FragmentTree {
    let mut tree = tree(10.0);
    let root = tree.nodes.get_mut(&ROOT).unwrap();
    root.scroll = Some(Box::new(ScrollFrame {
        owner: root.owner,
        offset: Point { x: 0.0, y: offset },
        generation: u64::from(offset != 0.0),
        moved: Point { x: 0.0, y: offset },
        scrollport: root.border_box,
        content: Rect::new(0.0, 0.0, 200.0, 400.0),
        pixel: [0.0; 2],
        gutter: Default::default(),
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
    }));
    tree.generation = generation;
    tree.scroll_revision = revision;
    tree.ime_area = Some(Rect::new(10.0, 10.0 - offset, 2.0, 12.0));
    tree
}

#[test]
fn a_scroll_only_change_reuses_the_display_list_and_paints_what_a_rebuild_paints() {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender);
    let tick = tick(1, 1);
    let mut commit = |tree: &FragmentTree| {
        painter.commit(&tick, tree, &Mirror).unwrap();
        mailbox.take_latest().unwrap()
    };

    let first = commit(&scrolled(0.0, 7, 0));
    let scrolled_by_30 = commit(&scrolled(30.0, 7, 1));
    assert!(Arc::ptr_eq(
        &first.frame.display_list,
        &scrolled_by_30.frame.display_list
    ));
    assert_eq!(scrolled_by_30.frame.damage, Damage::Full);
    assert_eq!(
        scrolled_by_30.frame.property_trees.scrolls[1].initial_offset,
        Point { x: 0.0, y: 30.0 }
    );

    // The same tree under a new generation is built from nothing.
    let rebuilt = commit(&scrolled(30.0, 8, 1));
    assert!(!Arc::ptr_eq(
        &first.frame.display_list,
        &rebuilt.frame.display_list
    ));
    let (reused, built) = (&scrolled_by_30.frame, &rebuilt.frame);
    assert_eq!(reused.property_trees, built.property_trees);
    assert_eq!(reused.display_list, built.display_list);
    assert_eq!(reused.ime_area, built.ime_area);
    assert_eq!(
        format!("{:?}", reused.hit_test),
        format!("{:?}", built.hit_test)
    );

    // The next scroll of the new generation is a scroll again.
    let again = commit(&scrolled(60.0, 8, 2));
    assert!(Arc::ptr_eq(
        &rebuilt.frame.display_list,
        &again.frame.display_list
    ));
    assert_eq!(again.frame.property_trees.scrolls[1].initial_offset.y, 60.0);
}

#[test]
fn a_scroll_with_a_change_of_the_tree_builds_a_new_display_list() {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender);
    let tick = tick(1, 1);
    let mut commit = |tree: &FragmentTree| {
        painter.commit(&tick, tree, &Mirror).unwrap();
        mailbox.take_latest().unwrap()
    };
    let first = commit(&scrolled(0.0, 7, 0));
    let mut moved = scrolled(30.0, 8, 1);
    moved.nodes.get_mut(&BOX).unwrap().border_box.origin.x = 50.0;
    let second = commit(&moved);
    assert!(!Arc::ptr_eq(
        &first.frame.display_list,
        &second.frame.display_list
    ));
    assert_ne!(first.frame.display_list, second.frame.display_list);

    // A scroll that changes what the scroll nodes were built from is built again.
    let mut longer = scrolled(60.0, 8, 2);
    longer
        .nodes
        .get_mut(&ROOT)
        .unwrap()
        .scroll
        .as_mut()
        .unwrap()
        .content
        .size
        .height = 800.0;
    let third = commit(&longer);
    assert!(!Arc::ptr_eq(
        &second.frame.display_list,
        &third.frame.display_list
    ));
    assert_eq!(
        third.frame.property_trees.scrolls[1].overflow.size.height,
        800.0
    );
}

#[test]
fn hit_tests_follow_a_scroll_of_the_same_generation() {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox, sender);
    let tick = tick(1, 1);
    let point = Point { x: 15.0, y: 15.0 };
    let at = |painter: &Painter, tree: &FragmentTree| painter.hit_test(tree, &Mirror, point);

    let top = scrolled(0.0, 7, 0);
    assert_eq!(at(&painter, &top), Some(TARGET));
    painter.commit(&tick, &top, &Mirror).unwrap();
    // The box is 10..30 high, so 30 pixels of scroll moves it past the point.
    let down = scrolled(30.0, 7, 1);
    assert_eq!(at(&painter, &down), None);
    let fresh = Painter::new(Arc::default(), resource_channel().0);
    assert_eq!(at(&fresh, &down), None);
    assert_eq!(at(&painter, &top), Some(TARGET), "and back");
    assert_eq!(at(&painter, &scrolled(0.0, 7, 2)), Some(TARGET));
}

/// The box in a group far below the screen of a scrolling root.
fn grouped(offset: f32, revision: u64) -> FragmentTree {
    const GROUP: FragmentId = FragmentId(3);
    let mut tree = scrolled(offset, 7, revision);
    let mut group = tree.nodes[&BOX].clone();
    group.id = GROUP;
    group.kind = FragmentKind::Group;
    group.children = Box::new([BOX]);
    group.border_box = Rect::new(0.0, 1000.0, 200.0, 40.0);
    group.style = Arc::default();
    group.set_ink_overflow(Some(Rect::new(0.0, 0.0, 200.0, 40.0)));
    tree.nodes.insert(GROUP, group);
    tree.nodes.get_mut(&BOX).unwrap().parent = Some(GROUP);
    let root = tree.nodes.get_mut(&ROOT).unwrap();
    root.children = Box::new([GROUP]);
    root.scroll.as_mut().unwrap().content = Rect::new(0.0, 0.0, 200.0, 2000.0);
    tree
}

#[test]
fn a_scroll_reuses_a_culled_display_list_within_half_a_viewport() {
    let mailbox = Arc::new(FrameMailbox::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender);
    let tick = tick(1, 1);
    let mut commit = |tree: &FragmentTree| {
        painter.commit(&tick, tree, &Mirror).unwrap();
        mailbox.take_latest().unwrap()
    };
    let first = commit(&grouped(0.0, 0));
    assert!(first.frame.display_list.is_empty());
    let near = commit(&grouped(90.0, 1));
    assert!(Arc::ptr_eq(
        &first.frame.display_list,
        &near.frame.display_list
    ));
    // Past half the 200px viewport, the list is built again.
    let far = commit(&grouped(150.0, 2));
    assert!(!Arc::ptr_eq(
        &first.frame.display_list,
        &far.frame.display_list
    ));
    let there = commit(&grouped(900.0, 3));
    assert_eq!(there.frame.display_list.len(), 1);
    let (sender, _resources) = resource_channel();
    let mailbox = Arc::new(FrameMailbox::default());
    let mut fresh = Painter::new(mailbox.clone(), sender);
    fresh.commit(&tick, &grouped(900.0, 3), &Mirror).unwrap();
    let fresh = mailbox.take_latest().unwrap();
    assert_eq!(there.frame.display_list, fresh.frame.display_list);
    assert_eq!(there.frame.property_trees, fresh.frame.property_trees);
}

/// The element of box `index` of `long`.
fn block(index: u64) -> NodeId {
    NodeId::from_raw(0x3_000000 + index as u32)
}

/// A 20000px column of 100px boxes, four to a group, under a scrolling root
/// of 200px.
fn long(offset: f32, scroll_generation: u64, generation: u64, revision: u64) -> FragmentTree {
    let mut tree = scrolled(offset, generation, revision);
    let template = tree.nodes[&BOX].clone();
    tree.nodes.remove(&BOX);
    let mut groups = Vec::new();
    for group in 0..50u64 {
        let id = FragmentId(100 + group);
        let boxes: Vec<_> = (0..4).map(|i| FragmentId(1000 + group * 4 + i)).collect();
        for (i, &child) in boxes.iter().enumerate() {
            let mut fragment = template.clone();
            fragment.id = child;
            fragment.owner = block(group * 4 + i as u64);
            fragment.parent = Some(id);
            fragment.containing_block = Some(ROOT);
            fragment.border_box = Rect::new(0.0, i as f32 * 100.0, 200.0, 100.0);
            tree.nodes.insert(child, fragment);
        }
        let mut fragment = template.clone();
        fragment.id = id;
        fragment.kind = FragmentKind::Group;
        fragment.parent = Some(ROOT);
        fragment.children = boxes.into();
        fragment.border_box = Rect::new(0.0, group as f32 * 400.0, 200.0, 400.0);
        fragment.style = Arc::default();
        fragment.set_ink_overflow(Some(Rect::new(0.0, 0.0, 200.0, 400.0)));
        tree.nodes.insert(id, fragment);
        groups.push(id);
    }
    let root = tree.nodes.get_mut(&ROOT).unwrap();
    root.children = groups.into();
    let frame = root.scroll.as_mut().unwrap();
    frame.content = Rect::new(0.0, 0.0, 200.0, 20000.0);
    frame.generation = scroll_generation;
    // The document only takes the compositor's offsets.
    frame.moved = Point::default();
    tree
}

/// The offset the compositor shows, and how many of the view's twenty rows
/// its display list leaves blank there.
fn shown(compositor: &Compositor) -> (f32, usize) {
    let frame = &compositor.current().unwrap().frame;
    let y = frame.property_trees.scrolls[1].initial_offset.y;
    let blank = (0..200)
        .step_by(10)
        .filter(|row| {
            let at = y + *row as f32;
            !frame
                .display_list
                .iter()
                .any(|item| item.bounds.origin.y <= at && at < item.bounds.max_y())
        })
        .count();
    (y, blank)
}

/// The offsets whose view the shown display list covers.
fn covers(compositor: &Compositor) -> Option<Rect> {
    compositor.current().unwrap().frame.property_trees.scrolls[1].covers
}

/// The element under the pointer in the presented frame.
fn hit_at(snapshots: &HitSnapshots) -> NodeId {
    hit_test(&snapshots.latest().unwrap(), Point { x: 15.0, y: 50.0 })
        .unwrap()
        .target
}

/// Takes the view to `y` in one step, as a wheel does.
fn wheel_to(offsets: &ScrollOffsets, scrolls: &[vellium_paint::ScrollNode], y: f32) {
    let delta = y - scrolls[1].initial_offset.y;
    assert!(offsets.wheel(
        scrolls,
        &[vellium_types::DocumentId::ROOT.node(NodeId::NONE)],
        [0.0, f64::from(delta)],
        DeltaMode::Pixel,
        None
    ));
}

/// Runs two jumps past what the culled list covers, and a return into it.
/// The compositor shows each offset at once, blank where the list has
/// nothing, and asks the document for a build there, which covers the view
/// before the document catches up.
fn scroll_far(
    scroll: impl Fn(&ScrollOffsets, &[vellium_paint::ScrollNode], f32),
    covered: impl Fn(f32) -> Rect,
) {
    let mailbox = Arc::new(FrameMailbox::default());
    let snapshots = Arc::new(HitSnapshots::default());
    let offsets = Arc::new(ScrollOffsets::default());
    let (sender, _resources) = resource_channel();
    let mut painter =
        Painter::new(mailbox.clone(), sender).with_scroll_offsets(Arc::clone(&offsets));
    let mut compositor =
        Compositor::new(mailbox, Arc::clone(&snapshots)).with_scroll_offsets(Arc::clone(&offsets));
    let tick = tick(1, 1);
    let owner = vellium_types::DocumentId::ROOT.node(NodeId::NONE);
    // Frames 16ms apart, in the host's order: advance, adopt, latch, present.
    let clock = std::cell::Cell::new(tick.vsync);
    let next = || {
        clock.set(clock.get() + Duration::from_millis(16));
        clock.get()
    };
    let mut commit = |tree: FragmentTree, compositor: &mut Compositor| {
        let mut at = tick;
        at.vsync = next();
        painter.commit(&at, &tree, &Mirror).unwrap();
        compositor.advance_scroll(at.vsync, 2.0);
        compositor
            .adopt_latest(tick.viewport, ResourceSeq(0))
            .unwrap();
        compositor.latch_scroll();
        assert!(compositor.mark_presented());
        Arc::clone(&compositor.current().unwrap().frame.display_list)
    };
    let scroll_to = |compositor: &mut Compositor, y: f32| {
        scroll(
            &offsets,
            &compositor.current().unwrap().frame.property_trees.scrolls,
            y,
        );
        compositor.advance_scroll(next(), 2.0);
        assert!(compositor.latch_scroll());
        compositor.mark_presented();
    };
    commit(long(0.0, 0, 1, 0), &mut compositor);
    assert_eq!(shown(&compositor), (0.0, 0));
    assert_eq!(hit_at(&snapshots), block(0));

    for (jump, y, generation) in [(1, 9000.0, 2), (2, 15000.0, 3)] {
        scroll_to(&mut compositor, y);
        assert_eq!(shown(&compositor), (y, 20));
        assert_eq!(
            compositor.take_scroll_echo(),
            [ScrollOffset {
                owner,
                offset: Point { x: 0.0, y },
                generation: jump,
            }]
        );
        // The document has not taken the offset yet, and the build that
        // follows covers the view around where the jump went.
        let before = long(y - 6000.0 * (jump - 1) as f32, jump - 1, generation, 0);
        commit(before, &mut compositor);
        assert_eq!(shown(&compositor), (y, 0));
        assert_eq!(covers(&compositor), Some(covered(y)));
        assert_eq!(hit_at(&snapshots), block((y as u64 + 50) / 100));
        assert!(compositor.take_scroll_echo().is_empty());
        // The document catches up, and the list stays.
        let list = Arc::clone(&compositor.current().unwrap().frame.display_list);
        let caught_up = commit(long(y, jump, generation, 1), &mut compositor);
        assert!(Arc::ptr_eq(&list, &caught_up));
        assert_eq!(shown(&compositor), (y, 0));
        assert!(compositor.take_scroll_echo().is_empty());
    }
    // Back into what the list covers, with no build.
    scroll_to(&mut compositor, 14900.0);
    assert_eq!(shown(&compositor), (14900.0, 0));
    assert_eq!(hit_at(&snapshots), block(149));
}

/// A thumb dragged past what the culled list covers leaves the drawn content
/// on screen, without a blank row, until a build for the new offset comes.
#[test]
fn a_scrollbar_drag_past_a_culled_list_keeps_the_content_until_a_build() {
    let mailbox = Arc::new(FrameMailbox::default());
    let offsets = Arc::new(ScrollOffsets::default());
    let (sender, _resources) = resource_channel();
    let mut painter =
        Painter::new(mailbox.clone(), sender).with_scroll_offsets(Arc::clone(&offsets));
    let mut compositor =
        Compositor::new(mailbox, Arc::default()).with_scroll_offsets(Arc::clone(&offsets));
    let tick = tick(1, 1);
    let frame = Duration::from_millis(16);
    painter.commit(&tick, &long(0.0, 0, 1, 0), &Mirror).unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    compositor.mark_presented();
    let bar = |compositor: &Compositor| {
        let node = &compositor.current().unwrap().frame.property_trees.scrolls[1];
        node.bar_offset().y
    };
    // The scrollport is 200 high. The document builds for each offset it is
    // told two frames after it.
    let mut told = std::collections::VecDeque::from([None; 2]);
    let mut seen = Vec::new();
    for index in 1..=12u32 {
        let at = tick.vsync + frame * index;
        let to = 3000.0 * index.min(8) as f32 / 2.0;
        if index <= 8 {
            let scrolls = compositor
                .current()
                .unwrap()
                .frame
                .property_trees
                .scrolls
                .clone();
            assert!(offsets.scrollbar(&scrolls[1], vellium_paint::ScrollAxis::Vertical, to, false));
        }
        compositor.advance_scroll(at, 2.0);
        told.push_back(compositor.announce_scroll().pop());
        if let Some(offset) = told.pop_front().flatten() {
            let mut build = tick;
            build.vsync = at;
            let tree = long(offset.offset.y, offset.generation, 1, u64::from(index));
            painter.commit(&build, &tree, &Mirror).unwrap();
        }
        compositor.adopt_latest(tick.viewport, ResourceSeq(0));
        compositor.latch_scroll();
        compositor.mark_presented();
        assert!(compositor.take_scroll_echo().is_empty());
        assert_eq!(bar(&compositor), to, "frame {index}");
        let (y, blank) = shown(&compositor);
        assert_eq!(blank, 0, "frame {index} at {y}");
        seen.push(y);
    }
    let drag = (1..=7).map(|index| index as f32 * 1500.0 + 100.0);
    let expected = [100.0; 2].into_iter().chain(drag).chain([12000.0; 3]);
    assert_eq!(seen, expected.collect::<Vec<_>>());
}

#[test]
fn a_large_wheel_delta_past_a_culled_list_shows_the_offset_and_asks_for_a_build() {
    // A wheel moves the view, so the build covers half a scrollport behind
    // and as far ahead as six scrollports in all allow.
    scroll_far(wheel_to, |y| Rect::new(-200.0, y - 100.0, 400.0, 1200.0));
}

/// A thumb jump far past the list, presented frame after frame at rest
/// once the document has built: the view is covered and stays covered.
#[test]
fn a_thumb_jump_that_stops_is_covered_at_rest() {
    let mailbox = Arc::new(FrameMailbox::default());
    let offsets = Arc::new(ScrollOffsets::default());
    let (sender, _resources) = resource_channel();
    let mut painter =
        Painter::new(mailbox.clone(), sender).with_scroll_offsets(Arc::clone(&offsets));
    let mut compositor =
        Compositor::new(mailbox, Arc::default()).with_scroll_offsets(Arc::clone(&offsets));
    let first = tick(1, 1);
    let start = first.vsync;
    let frame = Duration::from_millis(16);
    painter
        .commit(&first, &long(0.0, 0, 1, 0), &Mirror)
        .unwrap();
    compositor
        .adopt_latest(first.viewport, ResourceSeq(0))
        .unwrap();
    // A small scroll first, so that the compositor has seen the node move.
    let scrolls = compositor
        .current()
        .unwrap()
        .frame
        .property_trees
        .scrolls
        .clone();
    assert!(offsets.scrollbar(
        &scrolls[1],
        vellium_paint::ScrollAxis::Vertical,
        10.0,
        false
    ));
    for at in [start - frame, start] {
        compositor.advance_scroll(at, 2.0);
        compositor.latch_scroll();
        compositor.mark_presented();
    }
    compositor.take_scroll_echo();
    let scrolls = compositor
        .current()
        .unwrap()
        .frame
        .property_trees
        .scrolls
        .clone();
    assert!(offsets.scrollbar(
        &scrolls[1],
        vellium_paint::ScrollAxis::Vertical,
        9000.0,
        false
    ));
    compositor.advance_scroll(start + frame, 2.0);
    compositor.latch_scroll();
    compositor.mark_presented();
    let echo = compositor.take_scroll_echo();
    // The document takes the echo and builds on its next frame.
    let mut second = tick(2, 1);
    second.vsync = start + frame * 2;
    second.viewport = first.viewport;
    painter
        .commit(&second, &long(9000.0, echo[0].generation, 1, 1), &Mirror)
        .unwrap();
    for index in 2..10u32 {
        compositor.adopt_latest(first.viewport, ResourceSeq(0));
        compositor.advance_scroll(start + frame * index, 2.0);
        compositor.latch_scroll();
        compositor.mark_presented();
        assert_eq!(shown(&compositor), (9000.0, 0), "frame {index}");
    }
}

/// A presented view at rest that its list does not cover asks the document
/// again, under a newer generation, so that a build follows.
#[test]
fn a_view_at_rest_outside_its_list_asks_for_a_build_again() {
    let mailbox = Arc::new(FrameMailbox::default());
    let offsets = Arc::new(ScrollOffsets::default());
    let (sender, _resources) = resource_channel();
    let mut painter =
        Painter::new(mailbox.clone(), sender).with_scroll_offsets(Arc::clone(&offsets));
    let mut compositor = Compositor::new(Arc::clone(&mailbox), Arc::default())
        .with_scroll_offsets(Arc::clone(&offsets));
    let tick = tick(1, 1);
    painter.commit(&tick, &long(0.0, 0, 1, 0), &Mirror).unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    compositor.mark_presented();
    let scrolls = compositor
        .current()
        .unwrap()
        .frame
        .property_trees
        .scrolls
        .clone();
    wheel_to(&offsets, &scrolls, 9000.0);
    compositor.latch_scroll();
    compositor.mark_presented();
    assert_eq!(compositor.take_scroll_echo().len(), 1);
    // A list built without the compositor's offsets arrives and does not
    // cover the view.
    let (sender, _resources) = resource_channel();
    let mut unaware = Painter::new(Arc::clone(&mailbox), sender);
    unaware.commit(&tick, &long(0.0, 0, 2, 0), &Mirror).unwrap();
    compositor.adopt_latest(tick.viewport, ResourceSeq(0));
    assert_eq!(shown(&compositor), (9000.0, 20));
    compositor.mark_presented();
    assert_eq!(
        compositor.take_scroll_echo(),
        [ScrollOffset {
            owner: vellium_types::DocumentId::ROOT.node(NodeId::NONE),
            offset: Point { x: 0.0, y: 9000.0 },
            generation: 2,
        }]
    );
    // Nothing more until something changes.
    compositor.latch_scroll();
    compositor.mark_presented();
    assert!(compositor.take_scroll_echo().is_empty());
}

/// The compositor is ahead of a document whose offset the list still
/// covers, so the list is built again around the compositor.
#[test]
fn a_commit_builds_again_when_the_compositor_is_past_what_the_list_covers() {
    let mailbox = Arc::new(FrameMailbox::default());
    let offsets = Arc::new(ScrollOffsets::default());
    let (sender, _resources) = resource_channel();
    let mut painter =
        Painter::new(mailbox.clone(), sender).with_scroll_offsets(Arc::clone(&offsets));
    let mut compositor =
        Compositor::new(mailbox, Arc::default()).with_scroll_offsets(Arc::clone(&offsets));
    let tick = tick(1, 1);
    painter.commit(&tick, &long(0.0, 0, 1, 0), &Mirror).unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    let first = Arc::clone(&compositor.current().unwrap().frame.display_list);
    assert!(offsets.wheel(
        &compositor.current().unwrap().frame.property_trees.scrolls,
        &[vellium_types::DocumentId::ROOT.node(NodeId::NONE)],
        [0.0, 300.0],
        DeltaMode::Pixel,
        None
    ));
    assert!(compositor.latch_scroll());
    painter
        .commit(&tick, &long(50.0, 1, 1, 1), &Mirror)
        .unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    assert!(!Arc::ptr_eq(
        &first,
        &compositor.current().unwrap().frame.display_list
    ));
    let covers = covers(&compositor).unwrap();
    assert!(
        covers.origin.y <= 300.0 && 300.0 <= covers.max_y(),
        "{covers:?}"
    );
}

/// A wheel glide of 4000px with the document building after each frame the
/// compositor presents, one frame behind. Rows are blank only while the
/// glide outruns the builds, and the glide ends covered.
#[test]
fn builds_follow_a_glide_that_leaves_what_the_list_covers() {
    let mailbox = Arc::new(FrameMailbox::default());
    let offsets = Arc::new(ScrollOffsets::default());
    let (sender, _resources) = resource_channel();
    let mut painter =
        Painter::new(mailbox.clone(), sender).with_scroll_offsets(Arc::clone(&offsets));
    let mut compositor =
        Compositor::new(mailbox, Arc::default()).with_scroll_offsets(Arc::clone(&offsets));
    let tick = tick(1, 1);
    painter.commit(&tick, &long(0.0, 0, 1, 0), &Mirror).unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    compositor.mark_presented();
    let start = tick.vsync;
    assert!(offsets.wheel(
        &compositor.current().unwrap().frame.property_trees.scrolls,
        &[vellium_types::DocumentId::ROOT.node(NodeId::NONE)],
        [0.0, 100.0],
        DeltaMode::Line,
        Some(start)
    ));
    let mut blank = Vec::new();
    let mut arrived = None;
    let mut revision = 0;
    for ms in (0..2000).step_by(16) {
        compositor.adopt_latest(tick.viewport, ResourceSeq(0));
        compositor.advance_scroll(start + Duration::from_millis(ms), 2.0);
        compositor.latch_scroll();
        compositor.mark_presented();
        let (y, rows) = shown(&compositor);
        if rows > 0 {
            blank.push(ms);
        }
        if y == 4000.0 {
            arrived.get_or_insert(ms);
        }
        if let Some(echo) = compositor.take_scroll_echo().last() {
            revision += 1;
            let tree = long(echo.offset.y, echo.generation, 1, revision);
            painter.commit(&tick, &tree, &Mirror).unwrap();
        }
    }
    assert_eq!(shown(&compositor), (4000.0, 0));
    assert!(
        blank.iter().all(|&ms| Some(ms) < arrived),
        "{blank:?} {arrived:?}"
    );
}

/// Queries hit what the presented view shows, from a hit tree culled to it,
/// which is built again when the view leaves what it covers.
#[test]
fn queries_hit_the_presented_view_from_a_tree_culled_to_it() {
    let mirror = Looked::default();
    let mailbox = Arc::new(FrameMailbox::default());
    let snapshots = Arc::new(HitSnapshots::default());
    let offsets = Arc::new(ScrollOffsets::default());
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(mailbox.clone(), sender)
        .with_scroll_offsets(Arc::clone(&offsets))
        .with_hit_snapshots(Arc::clone(&snapshots));
    let mut compositor =
        Compositor::new(mailbox, Arc::clone(&snapshots)).with_scroll_offsets(Arc::clone(&offsets));
    let tick = tick(1, 1);
    let tree = long(0.0, 0, 1, 0);
    painter.commit(&tick, &tree, &Mirror).unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    compositor.mark_presented();
    let point = Point { x: 15.0, y: 50.0 };
    assert_eq!(painter.hit_test(&tree, &mirror, point), Some(block(0)));
    // The tree holds the groups of blocks that reach a scrollport each way,
    // at most 12 of the 200 blocks.
    let looked = mirror.0.take();
    assert!(looked.len() <= 12, "{looked:?}");
    for (y, index) in [(9000.0, 90), (9100.0, 91), (100.0, 1)] {
        let scrolls = compositor
            .current()
            .unwrap()
            .frame
            .property_trees
            .scrolls
            .clone();
        wheel_to(&offsets, &scrolls, y);
        compositor.latch_scroll();
        compositor.mark_presented();
        assert_eq!(
            painter.hit_test(&tree, &mirror, point),
            Some(block(index)),
            "{y}"
        );
        let looked = mirror.0.take();
        assert!(looked.len() <= 12, "{y}: {looked:?}");
    }
}

/// A frame and a hit test name the late groups that they reach, and no other.
#[test]
fn a_frame_and_a_hit_test_name_the_late_groups_in_reach() {
    let whole = long(0.0, 0, 1, 0);
    let late = |tree: &mut FragmentTree, group: u64| {
        let fragment = tree.nodes.get_mut(&FragmentId(100 + group)).unwrap();
        fragment.children = Default::default();
        fragment.content = FragmentContent::Late;
    };
    let tick = tick(1, 1);
    let point = Point { x: 15.0, y: 50.0 };
    // Groups are 400px high, and the view of 200px reaches as far again below,
    // to the edge of the second one.
    let reached = vec![FragmentId(100), FragmentId(101)];
    let mut near = whole.clone();
    (0..50).for_each(|group| late(&mut near, group));
    let (sender, _resources) = resource_channel();
    let mut painter = Painter::new(Arc::new(FrameMailbox::default()), sender);
    let named = painter.commit(&tick, &near, &Mirror).unwrap_err();
    assert_eq!(named, PaintError::Late(reached.clone()));
    assert_eq!(painter.hit_test(&near, &Mirror, point), None);
    assert_eq!(painter.take_late(), reached);
    assert_eq!(painter.take_late(), []);

    let mut far = whole;
    (2..50).for_each(|group| late(&mut far, group));
    painter.commit(&tick, &far, &Mirror).unwrap();
    assert_eq!(painter.hit_test(&far, &Mirror, point), Some(block(0)));
    assert_eq!(painter.take_late(), []);
}

/// The blocks paint looked up, which are those it built hit regions for.
#[derive(Default)]
struct Looked(std::cell::RefCell<std::collections::BTreeSet<NodeId>>);

impl MirrorRead for Looked {
    fn document(&self) -> NodeId {
        Mirror.document()
    }
    fn node(&self, id: NodeId) -> Option<NodeRead<'_>> {
        if id.raw() >= block(0).raw() {
            self.0.borrow_mut().insert(id);
        }
        Mirror.node(id)
    }
    fn atom(&self, _: AtomId) -> Option<&[u16]> {
        None
    }
}

/// Drags the thumb through `moves`, one a frame in the host's order, with
/// the document building after each echo, and then rests for 8 frames. The
/// offset shown, its blank rows and what the list covers, frame by frame.
fn drag(moves: &[f32]) -> Vec<(f32, usize, Option<Rect>)> {
    let mailbox = Arc::new(FrameMailbox::default());
    let offsets = Arc::new(ScrollOffsets::default());
    let (sender, _resources) = resource_channel();
    let mut painter =
        Painter::new(mailbox.clone(), sender).with_scroll_offsets(Arc::clone(&offsets));
    let mut compositor =
        Compositor::new(mailbox, Arc::default()).with_scroll_offsets(Arc::clone(&offsets));
    let tick = tick(1, 1);
    painter.commit(&tick, &long(0.0, 0, 1, 0), &Mirror).unwrap();
    compositor
        .adopt_latest(tick.viewport, ResourceSeq(0))
        .unwrap();
    compositor.mark_presented();
    let mut frames = Vec::new();
    let mut revision = 0;
    for index in 0..moves.len() + 8 {
        let at = tick.vsync + Duration::from_millis(16) * (index as u32 + 1);
        if let Some(&y) = moves.get(index) {
            let scrolls = compositor
                .current()
                .unwrap()
                .frame
                .property_trees
                .scrolls
                .clone();
            offsets.scrollbar(&scrolls[1], vellium_paint::ScrollAxis::Vertical, y, false);
        }
        compositor.advance_scroll(at, 2.0);
        compositor.adopt_latest(tick.viewport, ResourceSeq(0));
        compositor.latch_scroll();
        compositor.mark_presented();
        let (y, blank) = shown(&compositor);
        frames.push((y, blank, covers(&compositor)));
        if let Some(echo) = compositor.take_scroll_echo().last() {
            revision += 1;
            let mut build = tick;
            build.vsync = at;
            let tree = long(echo.offset.y, echo.generation, 1, revision);
            painter.commit(&build, &tree, &Mirror).unwrap();
        }
    }
    frames
}

/// The moves of a steady drag count as motion, so each build covers ahead
/// in the drag's direction and the view stays covered after the first.
#[test]
fn a_steady_thumb_drag_is_covered_ahead() {
    let moves: Vec<f32> = (1..=20).map(|step| step as f32 * 300.0).collect();
    let frames = drag(&moves);
    for (index, &(y, blank, covers)) in frames.iter().enumerate().skip(2) {
        assert_eq!(blank, 0, "frame {index} at {y}");
        if index < moves.len() {
            let covers = covers.unwrap();
            assert!(covers.max_y() > y, "frame {index} at {y}: {covers:?}");
        }
    }
}

/// A drag that turns back and stops leaves the view covered at rest.
#[test]
fn a_thumb_drag_that_turns_back_is_covered_at_rest() {
    let down = (1..=8).map(|step| step as f32 * 400.0);
    let up = (1..=8).map(|step| 3200.0 - step as f32 * 350.0);
    let moves: Vec<f32> = down.chain(up).collect();
    let frames = drag(&moves);
    for &(y, blank, _) in &frames[moves.len() + 1..] {
        assert_eq!((y, blank), (400.0, 0));
    }
}

/// A drag of 24 scrollports a frame outruns what any build covers, and the
/// view is covered from the first frame after it stops.
#[test]
fn a_thumb_drag_past_any_coverage_is_covered_once_it_stops() {
    let moves: Vec<f32> = (1..=3).map(|step| step as f32 * 4800.0).collect();
    let frames = drag(&moves);
    for &(y, blank, _) in &frames[moves.len()..] {
        assert_eq!((y, blank), (14400.0, 0));
    }
}

/// The document takes a wheel into account a few frames later. The damage it
/// finds until then is where the content was, or nowhere if that is out of view.
#[test]
fn damage_from_before_a_scroll_is_not_used_after_it() {
    let mailbox = Arc::new(FrameMailbox::default());
    let scroll = Arc::new(ScrollOffsets::default());
    let (sender, _resources) = resource_channel();
    let mut painter =
        Painter::new(mailbox.clone(), sender).with_scroll_offsets(Arc::clone(&scroll));
    let mut compositor =
        Compositor::new(mailbox, Arc::default()).with_scroll_offsets(Arc::clone(&scroll));
    let tick = tick(1, 1);
    let mut show = |top: f32, height: f32, generation| {
        let mut tree = scrolled(0.0, generation, 0);
        let node = tree.nodes.get_mut(&BOX).unwrap();
        node.border_box.origin.y = top;
        node.border_box.size.height = height;
        painter.commit(&tick, &tree, &Mirror).unwrap();
        let adoption = compositor.adopt_latest(tick.viewport, ResourceSeq(0));
        let damage = adoption.unwrap().damage.clone();
        let scrolls = &compositor.current().unwrap().frame.property_trees.scrolls;
        (damage, scrolls.clone())
    };
    let (_, scrolls) = show(210.0, 20.0, 7);
    let (damage, _) = show(210.0, 30.0, 8);
    assert!(matches!(damage, Damage::Rects { rects, .. } if rects.is_empty()));

    let chain = [scrolls[1].owner];
    assert!(scroll.wheel(&scrolls, &chain, [0.0, 50.0], DeltaMode::Pixel, None));
    show(210.0, 30.0, 9);
    let (damage, scrolls) = show(210.0, 20.0, 10);
    assert_eq!(scrolls[1].initial_offset.y, 50.0);
    assert_eq!(damage, Damage::Full);
}
