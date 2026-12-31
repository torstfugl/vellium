// SPDX-License-Identifier: MIT

use std::{collections::BTreeMap, sync::Arc};

use crate::{
    BorderSide, BorderStyle, ClipShape, DisplayItem, Primitive, RoundedRect, build_resolved_frame,
    hit_test_tree, hit_test_tree_all, input::*,
};
use kurbo::Shape;
use rustc_hash::FxHashMap;
use vellium_types::{
    NodeId, Point, Rect, Size,
    host::ListenerFlags,
    render::{ImageKey, PaintError, ResourceSeq},
};

fn point(x: f32, y: f32) -> Point {
    Point { x, y }
}

fn node(id: u64) -> NodeId {
    NodeId::new(u32::try_from(id).unwrap(), 0).unwrap()
}

fn fragment(id: u64, parent: Option<u64>, children: &[u64], style: PaintValues) -> Fragment {
    Fragment {
        id: FragmentId(id),
        owner: node(id),
        kind: if parent.is_none() {
            FragmentKind::Viewport
        } else {
            FragmentKind::Box
        },
        parent: parent.map(FragmentId),
        containing_block: parent.map(FragmentId),
        children: children.iter().copied().map(FragmentId).collect(),
        border_box: Rect::new(0.0, 0.0, 100.0, 100.0),
        ink_overflow: None,
        padding: [0.0; 4],
        border: [0.0; 4],
        margin: [0.0; 4],
        scroll: None,
        sticky: None,
        content: FragmentContent::None,
        style: Arc::new(style),
    }
}

fn ink() -> PaintValues {
    PaintValues {
        background: crate::PaintColor::srgb([0.0, 0.0, 1.0, 1.0]),
        ..PaintValues::default()
    }
}

fn tree(fragments: impl IntoIterator<Item = Fragment>) -> FragmentTree {
    FragmentTree {
        document: vellium_types::DocumentId::ROOT,
        root: FragmentId(1),
        nodes: fragments
            .into_iter()
            .map(|fragment| (fragment.id, fragment.into()))
            .collect::<FxHashMap<_, _>>()
            .into(),
    }
}

#[derive(Debug, Default)]
struct Mirror {
    parent: BTreeMap<NodeId, NodeId>,
    listeners: BTreeMap<NodeId, ListenerFlags>,
    hovered: Option<NodeId>,
}

impl MirrorRead for Mirror {
    fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.parent.get(&id).copied()
    }

    fn is_element(&self, id: NodeId) -> bool {
        id.slot() > 1
    }

    fn listeners(&self, id: NodeId) -> ListenerFlags {
        self.listeners.get(&id).copied().unwrap_or_default()
    }

    fn is_hovered(&self, id: NodeId) -> bool {
        self.hovered == Some(id)
    }
}

#[test]
fn stacking_contexts_sort_and_group_in_css_paint_order() {
    let tree = tree([
        fragment(1, None, &[2, 3, 4, 5, 6, 7, 8, 9, 10, 13], ink()),
        fragment(
            2,
            Some(1),
            &[],
            PaintValues {
                position: Position::Absolute,
                z_index: Some(3),
                ..ink()
            },
        ),
        fragment(
            3,
            Some(1),
            &[],
            PaintValues {
                position: Position::Absolute,
                z_index: Some(-1),
                ..ink()
            },
        ),
        fragment(
            4,
            Some(1),
            &[],
            PaintValues {
                display: Display::Inline,
                ..ink()
            },
        ),
        fragment(
            5,
            Some(1),
            &[],
            PaintValues {
                floating: true,
                ..ink()
            },
        ),
        fragment(6, Some(1), &[], ink()),
        fragment(
            7,
            Some(1),
            &[11],
            PaintValues {
                position: Position::Relative,
                ..ink()
            },
        ),
        fragment(
            8,
            Some(1),
            &[12],
            PaintValues {
                opacity: 0.5,
                ..ink()
            },
        ),
        fragment(
            9,
            Some(1),
            &[],
            PaintValues {
                position: Position::Absolute,
                z_index: Some(-2),
                ..ink()
            },
        ),
        fragment(
            10,
            Some(1),
            &[],
            PaintValues {
                position: Position::Absolute,
                z_index: Some(3),
                ..ink()
            },
        ),
        fragment(
            11,
            Some(7),
            &[],
            PaintValues {
                position: Position::Relative,
                z_index: Some(5),
                ..ink()
            },
        ),
        fragment(
            12,
            Some(8),
            &[],
            PaintValues {
                position: Position::Relative,
                z_index: Some(99),
                ..ink()
            },
        ),
        fragment(
            13,
            Some(1),
            &[],
            PaintValues {
                top_layer: Some(0),
                ..ink()
            },
        ),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let order: Vec<_> = frame.display_list.iter().map(|item| item.id.0.0).collect();
    assert_eq!(order, [1, 9, 3, 6, 5, 4, 7, 8, 12, 2, 10, 11, 13]);
    let regions: Vec<_> = frame
        .hit_test
        .regions
        .iter()
        .map(|region| region.target.slot())
        .collect();
    assert_eq!(regions, [9, 3, 6, 5, 4, 7, 8, 12, 2, 10, 11, 13]);
    assert_eq!(
        frame.display_list[7].properties.effect,
        frame.display_list[8].properties.effect
    );
    assert_eq!(frame.property_trees.effects[1].opacity, 0.5);
}

#[test]
fn a_float_in_an_atomic_item_is_drawn_before_the_next_item() {
    let order = |atomic| {
        let item = || PaintValues { atomic, ..ink() };
        let float = PaintValues {
            floating: true,
            ..ink()
        };
        let tree = tree([
            fragment(1, None, &[2, 4], ink()),
            fragment(2, Some(1), &[3], item()),
            fragment(3, Some(2), &[], float),
            fragment(4, Some(1), &[], item()),
        ]);
        let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
        let items = frame.display_list.iter();
        items.map(|item| item.id.0.0).collect::<Vec<_>>()
    };
    assert_eq!(order(true), [1, 2, 3, 4]);
    assert_eq!(order(false), [1, 2, 4, 3]);
}

#[test]
fn invisible_and_pointer_excluded_regions_pass_hits_through() {
    let tree = tree([
        fragment(1, None, &[2, 3, 4], ink()),
        fragment(2, Some(1), &[], PaintValues::default()),
        fragment(
            3,
            Some(1),
            &[],
            PaintValues {
                pointer_events: false,
                ..ink()
            },
        ),
        fragment(
            4,
            Some(1),
            &[],
            PaintValues {
                visible: false,
                ..ink()
            },
        ),
    ]);
    let mut mirror = Mirror::default();
    mirror.parent.insert(node(2), node(1));
    mirror
        .listeners
        .insert(node(1), ListenerFlags::NON_PASSIVE_WHEEL);
    mirror
        .listeners
        .insert(NodeId::NONE, ListenerFlags::NON_PASSIVE_TOUCHMOVE);
    let frame = build_resolved_frame(&tree, &mirror, ResourceSeq(4)).unwrap();
    assert_eq!(frame.resource_updates, ResourceSeq(4));
    assert_eq!(frame.display_list.len(), 2);
    assert_eq!(frame.hit_test.regions[0].listeners.bits(), 3);
    assert_eq!(
        hit_test_tree(&frame.hit_test, &frame.property_trees, point(5.0, 5.0)),
        Some(node(2))
    );
}

#[test]
fn every_element_under_a_point_is_listed_topmost_first() {
    let tree = tree([
        fragment(1, None, &[2, 3, 4], PaintValues::default()),
        fragment(2, Some(1), &[], ink()),
        fragment(4, Some(1), &[], ink()),
        fragment(
            3,
            Some(1),
            &[],
            PaintValues {
                pointer_events: false,
                ..ink()
            },
        ),
    ]);
    let mut mirror = Mirror::default();
    mirror.parent.insert(node(2), node(1));
    mirror.parent.insert(node(3), node(1));
    mirror.parent.insert(node(4), node(1));
    let frame = build_resolved_frame(&tree, &mirror, ResourceSeq(0)).unwrap();
    let all = hit_test_tree_all(&frame.hit_test, &frame.property_trees, point(5.0, 5.0));
    assert_eq!(
        all,
        [node(4), node(2)],
        "the last painted is topmost; pointer-events: none is left out"
    );
    assert_eq!(
        all.len(),
        all.iter().collect::<std::collections::HashSet<_>>().len()
    );
    assert_eq!(
        hit_test_tree(&frame.hit_test, &frame.property_trees, point(5.0, 5.0)),
        Some(node(4)),
        "the single hit is the first of the list"
    );
    assert!(
        hit_test_tree_all(&frame.hit_test, &frame.property_trees, point(500.0, 500.0)).is_empty()
    );
}

#[test]
fn property_trees_preserve_ancestor_clips_and_transform_spaces() {
    let mut scroller = fragment(
        2,
        Some(1),
        &[3, 4],
        PaintValues {
            transform: Some([
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [50.0, 0.0, 0.0, 1.0],
            ]),
            opacity: 0.6,
            radii: [Size {
                width: 10.0,
                height: 10.0,
            }; 4],
            ..ink()
        },
    );
    scroller.border_box = Rect::new(0.0, 0.0, 50.0, 50.0);
    scroller.scroll = Some(Box::new(ScrollFrame {
        owner: node(2),
        scrollport: scroller.border_box,
        content: Rect::new(0.0, 0.0, 100.0, 100.0),
        scroll_x: true,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
        wheel_axes: [true; 2],
        offset: point(2.0, 3.0),
        generation: 7,
        moved: Default::default(),
    }));
    let tree = tree([
        fragment(1, None, &[2], PaintValues::default()),
        scroller,
        fragment(3, Some(2), &[], ink()),
        fragment(
            4,
            Some(2),
            &[],
            PaintValues {
                transform: Some([[0.0; 4]; 4]),
                position: Position::Relative,
                z_index: Some(1),
                ..ink()
            },
        ),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let props = &frame.property_trees;
    assert_eq!(
        (
            props.transforms.len(),
            props.clips.len(),
            props.effects.len(),
            props.scrolls.len()
        ),
        (4, 2, 2, 2)
    );
    let scroller = &frame.display_list[0];
    let child = &frame.display_list[1];
    assert_eq!(
        props.transforms[child.properties.transform.0 as usize].parent,
        scroller.properties.transform
    );
    assert_eq!(
        props.clips[child.properties.clip.0 as usize].space,
        scroller.properties.transform
    );
    assert_eq!(
        props.scrolls[child.properties.scroll.0 as usize].space,
        scroller.properties.transform
    );
    assert_eq!(child.properties.effect, scroller.properties.effect);
    assert_eq!(
        props.scrolls[frame.hit_test.regions[1].scroll.0 as usize].owner,
        vellium_types::DocumentId::ROOT.node(node(2))
    );
    assert_eq!(props.scrolls[1].initial_offset, point(2.0, 3.0));
    assert_eq!(props.scrolls[1].generation, 7);
    let hit = |x, y| hit_test_tree(&frame.hit_test, props, point(x, y));
    assert_eq!(hit(70.0, 20.0), Some(node(3)));
    assert_eq!(hit(51.0, 1.0), None);
    assert_eq!(hit(49.0, 20.0), None);
    assert_eq!(hit(101.0, 20.0), None);
}

#[test]
fn path_clips_respect_even_odd_and_absolute_children_can_escape_overflow() {
    let mut path = kurbo::Rect::new(0.0, 0.0, 100.0, 100.0).to_path(0.01);
    path.extend(kurbo::Rect::new(20.0, 20.0, 80.0, 80.0).path_elements(0.01));
    let mut clipper = fragment(
        2,
        Some(1),
        &[3],
        PaintValues {
            clip: Some(ClipShape::Path(Arc::new(path), crate::FillRule::EvenOdd)),
            ..PaintValues::default()
        },
    );
    clipper.scroll = Some(Box::new(ScrollFrame {
        owner: node(2),
        scrollport: Rect::new(0.0, 0.0, 10.0, 10.0),
        content: Rect::new(0.0, 0.0, 100.0, 100.0),
        scroll_x: false,
        scroll_y: false,
        clip_x: true,
        clip_y: true,
        wheel_axes: [true; 2],
        offset: Point::default(),
        generation: 0,
        moved: Default::default(),
    }));
    let mut abs = fragment(
        3,
        Some(2),
        &[],
        PaintValues {
            position: Position::Absolute,
            ..ink()
        },
    );
    abs.containing_block = Some(FragmentId(1));
    let tree = tree([
        fragment(1, None, &[2], PaintValues::default()),
        clipper,
        abs,
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let hit = |x, y| hit_test_tree(&frame.hit_test, &frame.property_trees, point(x, y));
    assert_eq!(hit(15.0, 15.0), Some(node(3)));
    assert_eq!(hit(40.0, 40.0), None);
}

#[test]
fn cover_uses_bitmap_source_geometry_and_clips_the_content_box() {
    let mut image = fragment(
        2,
        Some(1),
        &[],
        PaintValues {
            object_fit: ObjectFit::Cover,
            ..ink()
        },
    );
    image.content = FragmentContent::Image {
        key: ImageKey(5),
        intrinsic_size: Size {
            width: 200.0,
            height: 100.0,
        },
    };
    image.padding = [10.0; 4];
    let tree = tree([fragment(1, None, &[2], PaintValues::default()), image]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(1)).unwrap();
    let image = &frame.display_list[1];
    let Primitive::Image(quad) = image.primitive else {
        panic!("expected replaced image")
    };
    assert_eq!(quad.src, Rect::new(0.0, 0.0, 200.0, 100.0));
    assert_eq!(quad.dst, Rect::new(-30.0, 10.0, 160.0, 80.0));
    assert_eq!(image.bounds, Rect::new(10.0, 10.0, 80.0, 80.0));
    assert_eq!(
        frame.property_trees.clips[image.properties.clip.0 as usize].shape,
        Some(ClipShape::RoundedRect(RoundedRect::new(
            image.bounds,
            [Size::default(); 4]
        ))),
    );
}

#[test]
fn invalid_tree_links_are_rejected_before_any_frame_is_built() {
    let tree = tree([
        fragment(1, None, &[2], ink()),
        fragment(2, Some(1), &[1], ink()),
    ]);
    assert!(matches!(
        build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)),
        Err(PaintError::InvalidFragment(1)),
    ));
}

#[test]
fn outlines_and_text_decorations_keep_their_paint_order() {
    use crate::{BorderSide, BorderStyle, ColorSpace, PaintColor, Shadow};
    use vellium_types::render::{FontInstanceId, GlyphKey};

    let color = PaintColor {
        space: ColorSpace::Srgb,
        rgba: [0.0, 0.0, 0.0, 1.0],
    };
    let border = BorderSide {
        width: 2.0,
        style: BorderStyle::Dashed,
        color,
        current_color: false,
    };
    let shadow = Shadow {
        offset: point(2.0, 2.0),
        blur: 4.0,
        spread: 0.0,
        color,
        inset: false,
    };
    let panel = fragment(
        2,
        Some(1),
        &[3],
        PaintValues {
            border: [border; 4],
            shadows: Box::new([
                shadow,
                Shadow {
                    inset: true,
                    ..shadow
                },
            ]),
            outline: Some(Outline {
                ring: false,
                side: border,
                offset: 1.0,
            }),
            ..ink()
        },
    );
    let key = GlyphKey {
        font: FontInstanceId(42),
        glyph_id: 5,
        phase: [0, 0],
        scale: 1,
    };
    let mut text = fragment(3, Some(2), &[], PaintValues::default());
    text.kind = FragmentKind::Text;
    use vellium_types::fragment as css;
    let line = |y, kind| TextLine {
        span: css::DecorationSpan {
            x: [3.0, 13.0],
            y,
            thickness: 1.0,
            style: css::DecorationStyle::Solid,
            color: css::PaintColor::BLACK,
            kind,
            gaps: Box::default(),
        },
        color,
    };
    text.content = FragmentContent::Text(Box::new([PositionedRun {
        outline: None,
        filled: false,
        glyphs: [(key, point(3.0, 10.0))].into(),
        ink: Rect::new(1.0, 0.0, 14.0, 12.0),
        under_and_overlines: Box::new([line(12.0, css::DecorationKind::Underline)]),
        line_through: Box::new([line(8.0, css::DecorationKind::LineThrough)]),
    }]));
    let tree = tree([fragment(1, None, &[2], PaintValues::default()), panel, text]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(1)).unwrap();
    let items: Vec<_> = frame
        .display_list
        .iter()
        .map(|item| &item.primitive)
        .collect();
    assert!(matches!(
        items.as_slice(),
        [
            Primitive::Shadow { shadow: Shadow { inset: false, .. }, .. },
            Primitive::RoundedRect { .. },
            Primitive::Shadow { shadow: Shadow { inset: true, .. }, .. },
            Primitive::Border { .. },
            Primitive::RoundedRect { .. },
            Primitive::GlyphRun(run),
            Primitive::RoundedRect { .. },
            Primitive::Border { .. },
        ] if *run.glyphs == [(key, point(3.0, 10.0))]
    ));
    assert_eq!(
        frame.display_list.last().unwrap().bounds,
        Rect::new(-3.0, -3.0, 106.0, 106.0)
    );
}

#[test]
fn nested_positioned_auto_boxes_keep_preorder_in_the_outer_context() {
    let positioned = || PaintValues {
        position: Position::Relative,
        ..ink()
    };
    let tree = tree([
        fragment(1, None, &[2, 4], PaintValues::default()),
        fragment(2, Some(1), &[3], positioned()),
        fragment(3, Some(2), &[], positioned()),
        fragment(4, Some(1), &[], positioned()),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let order: Vec<_> = frame.display_list.iter().map(|item| item.id.0.0).collect();
    assert_eq!(order, [2, 3, 4]);
}

/// The numbers are what Chromium's `elementFromPoint` gives.
#[test]
fn the_nearest_plane_of_a_3d_context_takes_the_hit() {
    let at = |z: f32| {
        let mut transform = crate::properties::IDENTITY;
        transform[3][2] = z;
        Some(transform)
    };
    let plane = |z, preserve_3d| PaintValues {
        transform: at(z),
        preserve_3d,
        ..ink()
    };
    // The planes 3 to 6 are in 2, and 5 passes the depth of 6 on or not.
    let hits = |outer: PaintValues, [a, b, c]: [f32; 3], deep| {
        let tree = tree([
            fragment(1, None, &[2, 7], PaintValues::default()),
            fragment(2, Some(1), &[3, 4, 5], outer),
            fragment(3, Some(2), &[], plane(a, false)),
            fragment(4, Some(2), &[], plane(b, false)),
            fragment(5, Some(2), &[6], plane(c, deep)),
            fragment(6, Some(5), &[], plane(-30.0, false)),
            fragment(7, Some(1), &[], PaintValues::default()),
        ]);
        let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
        let (hits, trees) = (&frame.hit_test, &frame.property_trees);
        let all = hit_test_tree_all(hits, trees, point(50.0, 50.0));
        assert_eq!(all[..4], [6, 5, 4, 3].map(node));
        hit_test_tree(hits, trees, point(50.0, 50.0))
    };
    let deep = || plane(0.0, true);
    assert_eq!(hits(deep(), [9.0, 5.0, 1.0], false), Some(node(3)));
    assert_eq!(hits(deep(), [1.0, 9.0, 5.0], false), Some(node(4)));
    // A flat plane has all that is in it, and one that is deep has not.
    assert_eq!(hits(deep(), [1.0, 5.0, 9.0], false), Some(node(6)));
    assert_eq!(hits(deep(), [1.0, 5.0, 9.0], true), Some(node(5)));
    // The later one is on top in the same plane.
    assert_eq!(hits(deep(), [5.0, 5.0, 1.0], false), Some(node(4)));
    // The box around is a plane as well.
    assert_eq!(hits(deep(), [-9.0, -5.0, -7.0], false), Some(node(2)));
    // Without a 3D context, or in one seen from behind.
    assert_eq!(hits(ink(), [9.0, 5.0, 1.0], false), Some(node(6)));
    let mut behind = deep();
    behind.transform = behind.transform.map(|mut transform| {
        transform[2][2] = -1.0;
        transform
    });
    assert_eq!(hits(behind, [9.0, 5.0, 1.0], false), Some(node(2)));
}

/// What hides its backface takes no hits from behind, nor does what is in its
/// plane. The 3D context around decides, as in Chromium.
#[test]
fn hidden_backfaces_leave_nothing_to_hit() {
    // About the vertical line in the middle of each box.
    let turned = |[x, _, z, _]: [f32; 4]| {
        let mut transform = crate::properties::IDENTITY;
        transform[0][0] = x;
        transform[2][2] = z;
        transform[3][0] = 50.0 - 50.0 * x;
        Some(transform)
    };
    let behind = turned([-1.0, 0.0, -1.0, 0.0]);
    let mirrored = turned([-1.0, 0.0, 1.0, 0.0]);
    let plane = |transform, preserve_3d, backface_hidden| PaintValues {
        transform,
        preserve_3d,
        backface_hidden,
        ..ink()
    };
    let top = |outer: PaintValues, middle: PaintValues, inner: PaintValues| {
        let tree = tree([
            fragment(1, None, &[2], PaintValues::default()),
            fragment(2, Some(1), &[3], outer),
            fragment(3, Some(2), &[4], middle),
            fragment(4, Some(3), &[], inner),
        ]);
        let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
        hit_test_tree(&frame.hit_test, &frame.property_trees, point(50.0, 50.0))
    };
    let flat = || plane(None, false, false);
    let hidden = |transform| plane(transform, false, true);
    assert_eq!(top(flat(), flat(), hidden(None)), Some(node(4)));
    assert_eq!(top(flat(), flat(), hidden(behind)), Some(node(3)));
    assert_eq!(top(flat(), flat(), hidden(mirrored)), Some(node(4)));
    // A turned parent counts only in a 3D context, and turning back helps.
    let deep = |transform| plane(transform, true, false);
    let turned = || plane(behind, false, false);
    assert_eq!(top(flat(), turned(), hidden(None)), Some(node(4)));
    assert_eq!(top(flat(), deep(behind), hidden(None)), Some(node(3)));
    assert_eq!(top(flat(), deep(behind), hidden(behind)), Some(node(4)));
    assert_eq!(top(deep(behind), deep(None), hidden(None)), Some(node(3)));
    assert_eq!(top(deep(behind), flat(), hidden(None)), Some(node(4)));
    // What has no transform of its own is hidden with the box around it.
    assert_eq!(top(flat(), hidden(behind), flat()), Some(node(2)));
    assert_eq!(top(flat(), hidden(behind), turned()), Some(node(4)));
    let deep_hidden = || plane(behind, true, true);
    assert_eq!(top(flat(), deep_hidden(), flat()), Some(node(2)));
    assert_eq!(top(flat(), deep_hidden(), turned()), Some(node(4)));
}

#[test]
fn positioned_boxes_cover_the_outlines_of_the_context_around_them() {
    let outlined = |position| PaintValues {
        position,
        z_index: Some(0),
        outline: Some(Outline {
            ring: false,
            side: BorderSide {
                width: 2.0,
                style: BorderStyle::Solid,
                color: crate::PaintColor::srgb([1.0; 4]),
                current_color: false,
            },
            offset: 0.0,
        }),
        ..ink()
    };
    let tree = tree([
        fragment(1, None, &[2], PaintValues::default()),
        fragment(2, Some(1), &[3, 4], outlined(Position::Relative)),
        fragment(3, Some(2), &[], outlined(Position::Relative)),
        fragment(4, Some(2), &[], outlined(Position::Static)),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let items = frame.display_list.iter().map(|item| {
        let Primitive::Border { shape, .. } = &item.primitive else {
            return (item.id.0.0, false);
        };
        assert_eq!(shape.radii, [Size::default(); 4]);
        (item.id.0.0, true)
    });
    let expected = [
        (2, false),
        (4, false),
        (4, true),
        (2, true),
        (3, false),
        (3, true),
    ];
    assert_eq!(items.collect::<Vec<_>>(), expected);
}

#[test]
fn a_table_draws_its_collapsed_borders_over_the_backgrounds_in_it() {
    let side = BorderSide {
        width: 4.0,
        style: BorderStyle::Solid,
        color: crate::PaintColor::srgb([1.0; 4]),
        current_color: false,
    };
    let none = BorderSide::default();
    let rect = Rect::new(-2.0, -2.0, 104.0, 4.0);
    let mut table = fragment(2, Some(1), &[3], ink());
    table.content = FragmentContent::Collapsed(Box::new([(rect, [side, none, none, none])]));
    let mut row = fragment(3, Some(2), &[4, 5], ink());
    let cells = [0.0, 50.0].map(|x| Rect::new(x, 0.0, 50.0, 100.0));
    row.content = FragmentContent::Cells(
        cells
            .map(|cell| RoundedRect::new(cell, [Size::default(); 4]))
            .into(),
    );
    let moved = PaintValues {
        transform: Some(crate::properties::translation(9.0, 9.0, 0.0)),
        ..ink()
    };
    let tree = tree([
        fragment(1, None, &[2], PaintValues::default()),
        table,
        row,
        fragment(4, Some(3), &[], ink()),
        fragment(5, Some(3), &[], moved),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let items = frame.display_list.iter();
    let drawn: Vec<_> = items.map(|item| (item.id.0.0, item.bounds)).collect();
    let whole = Rect::new(0.0, 0.0, 100.0, 100.0);
    let expected = [
        (2, whole),
        (3, cells[0]),
        (3, cells[1]),
        (4, whole),
        (2, rect),
        (5, whole),
    ];
    assert_eq!(drawn, expected);
}

#[test]
fn the_border_of_a_fieldset_leaves_out_its_legend() {
    let side = BorderSide {
        width: 2.0,
        style: BorderStyle::Solid,
        color: crate::PaintColor::srgb([1.0; 4]),
        current_color: false,
    };
    let style = PaintValues {
        border: [side; 4],
        ..ink()
    };
    let mut fieldset = fragment(2, Some(1), &[], style);
    // What is in the box begins below the legend.
    fieldset.border = [20.0, 2.0, 2.0, 2.0];
    fieldset.content = FragmentContent::Legend(vellium_types::fragment::LegendGap {
        inset: 9.0,
        border: 2.0,
        left: 14.0,
        width: 30.0,
        height: 20.0,
        content: Size::default(),
    });
    let tree = tree([fragment(1, None, &[2], PaintValues::default()), fieldset]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let mut items = frame.display_list.iter();
    // The background begins with the border, in the middle of the legend.
    let shape = Rect::new(0.0, 9.0, 100.0, 91.0);
    assert_eq!(items.next().unwrap().bounds, shape);
    let clips = &frame.property_trees.clips;
    let borders: Vec<_> = items
        .map(|item| {
            assert_eq!((ring_widths(item), item.bounds), ([2.0; 4], shape));
            clips[item.properties.clip.0 as usize].shape.clone()
        })
        .collect();
    let around = [
        Rect::new(0.0, 0.0, 14.0, 100.0),
        Rect::new(14.0, 20.0, 30.0, 80.0),
        Rect::new(44.0, 0.0, 56.0, 100.0),
    ];
    assert_eq!(borders, around.map(|part| Some(ClipShape::Rect(part))));
}

#[test]
fn a_box_takes_every_pixel_that_it_touches() {
    let hit = |style: PaintValues, at: &[(f32, f32)]| {
        let mut boxed = fragment(2, Some(1), &[], style);
        boxed.border_box = Rect::new(20.0, 20.0, 24.0, 24.0);
        let tree = tree([fragment(1, None, &[2], PaintValues::default()), boxed]);
        let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
        let hits = at.iter().map(|&(x, y)| {
            hit_test_tree(&frame.hit_test, &frame.property_trees, point(x, y)) == Some(node(2))
        });
        hits.collect::<Vec<_>>()
    };
    let radius = Size {
        width: 12.0,
        height: 12.0,
    };
    let round = PaintValues {
        radii: [radius; 4],
        ..ink()
    };
    // The lower right corner of the first pixel is what is in the circle.
    assert_eq!(
        hit(round, &[(26.0, 20.0), (27.0, 20.0), (20.0, 27.0)]),
        [false, true, true]
    );
    let moved = PaintValues {
        transform: Some(crate::properties::translation(0.5, 0.0, 0.0)),
        ..ink()
    };
    assert_eq!(
        hit(
            moved,
            &[(19.0, 30.0), (20.0, 30.0), (44.0, 30.0), (45.0, 30.0)]
        ),
        [false, true, true, false]
    );
}

#[test]
fn perspective_hit_testing_projects_onto_the_transformed_quad() {
    let tree = tree([
        fragment(1, None, &[2], PaintValues::default()),
        fragment(
            2,
            Some(1),
            &[],
            PaintValues {
                transform: Some([
                    [1.0, 0.0, 0.0, 0.01],
                    [0.0, 1.0, 0.0, 0.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [0.0, 0.0, 0.0, 1.0],
                ]),
                ..ink()
            },
        ),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let hit = |x, y| hit_test_tree(&frame.hit_test, &frame.property_trees, point(x, y));
    assert_eq!(hit(45.0, 20.0), Some(node(2)));
    assert_eq!(hit(60.0, 20.0), None);
}

#[test]
fn opacity_zero_paints_nothing_but_still_takes_hits() {
    use vellium_types::fragment::{
        AnimatedValue, AnimationDirection, AnimationFill, AnimationKeyframe, CompositorAnimation,
        Easing,
    };
    let hidden = |id, children: &[u64], animations: &[CompositorAnimation]| {
        fragment(
            id,
            Some(1),
            children,
            PaintValues {
                opacity: 0.0,
                animations: Arc::from(animations),
                ..ink()
            },
        )
    };
    let fade_in = CompositorAnimation {
        id: 1,
        start: std::time::Instant::now(),
        delay_seconds: 0.0,
        duration: std::time::Duration::from_secs(1),
        iterations: 1.0,
        direction: AnimationDirection::Normal,
        fill: AnimationFill::Both,
        keyframes: Box::new([0.0, 1.0].map(|offset| AnimationKeyframe {
            offset,
            value: AnimatedValue::Opacity(offset),
            easing: Easing::Linear,
        })),
    };
    let tree = tree([
        fragment(1, None, &[2, 4, 5], PaintValues::default()),
        hidden(2, &[3], &[]),
        fragment(3, Some(2), &[], ink()),
        hidden(4, &[], std::slice::from_ref(&fade_in)),
        fragment(5, Some(1), &[], ink()),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let mut painted: Vec<_> = frame.display_list.iter().map(|item| item.id.0.0).collect();
    painted.sort_unstable();
    assert_eq!(
        painted,
        [4, 5],
        "the static opacity-0 box and its child paint nothing"
    );
    let mut hits: Vec<_> = frame
        .hit_test
        .regions
        .iter()
        .map(|region| region.target)
        .collect();
    hits.sort_unstable();
    assert_eq!(hits, [node(2), node(3), node(4), node(5)]);
}

#[test]
fn removing_a_document_invalidates_only_its_own_display_item() {
    use crate::{CommittedFrame, Damage, frame_damage};
    use vellium_types::{
        DocumentId,
        render::{FrameId, Viewport},
    };

    let make_frame = |documents: &[(DocumentId, f32)]| {
        let scene = tree([fragment(1, None, &[], PaintValues::default())]);
        let mut frame = build_resolved_frame(&scene, &Mirror::default(), ResourceSeq(0)).unwrap();
        let items = Arc::get_mut(&mut frame.display_list).unwrap();
        for &(document, x) in documents {
            let mut local = fragment(1, None, &[], ink());
            local.border_box = Rect::new(x, 10.0, 20.0, 20.0);
            let mut child =
                build_resolved_frame(&tree([local]), &Mirror::default(), ResourceSeq(0)).unwrap();
            let child_items = Arc::get_mut(&mut child.display_list).unwrap();
            assert_eq!(child_items.len(), 1);
            child_items[0].document = document;
            items.append(child_items);
        }
        frame
    };
    let viewport = Viewport {
        css: Size {
            width: 200.0,
            height: 100.0,
        },
        device: [200, 100],
        scale: 1.0,
        epoch: 1,
    };
    let left = (DocumentId(1), 10.0);
    let right = (DocumentId(2), 150.0);
    let previous = CommittedFrame {
        id: FrameId(1),
        viewport,
        frame: make_frame(&[left, right]),
        drag_overlay: None,
        debug: None,
        publication: None,
    };
    assert_eq!(
        frame_damage(&previous, viewport, &make_frame(&[right]), ResourceSeq(0)),
        Damage::Rects {
            base: previous.id,
            rects: Box::new([Rect::new(9.0, 9.0, 22.0, 22.0)]),
        }
    );
}

#[test]
fn presented_overlay_hits_respect_visibility_transforms_and_occlusion() {
    use vellium_types::{
        engine::ScrollbarTheme,
        fragment::{ScrollbarAppearance, ScrollbarPart},
        render::{FrameId, Viewport},
    };
    let mut scroller = fragment(
        2,
        Some(1),
        &[],
        PaintValues {
            transform: Some(crate::properties::translation(20., 0., 0.)),
            scrollbars: Some(Arc::new(ScrollbarAppearance {
                theme: ScrollbarTheme::MacOverlay,
                overlay: true,
                left: false,
                thin: false,
                thickness: [0., 15.],
                colors: None,
                custom: None,
            })),
            ..ink()
        },
    );
    scroller.scroll = Some(Box::new(ScrollFrame {
        owner: node(2),
        scrollport: scroller.border_box,
        content: Rect::new(0., 0., 100., 400.),
        offset: Point::default(),
        generation: 0,
        moved: Default::default(),
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
        wheel_axes: [false, true],
    }));
    let mut cover = fragment(
        3,
        Some(1),
        &[],
        PaintValues {
            position: Position::Absolute,
            z_index: Some(2),
            ..ink()
        },
    );
    cover.border_box = Rect::new(110., 10., 10., 12.);
    let tree = tree([fragment(1, None, &[2, 3], ink()), scroller, cover]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let mut commit = crate::CommittedFrame {
        id: FrameId(1),
        viewport: Viewport {
            css: Size {
                width: 200.,
                height: 200.,
            },
            device: [200, 200],
            scale: 1.,
            epoch: 1,
        },
        frame,
        publication: None,
        drag_overlay: None,
        debug: None,
    };
    let snapshot = crate::HitSnapshot::new(&commit);
    assert!(snapshot.scrollbar_at(point(115., 6.)).is_none());
    commit.frame.property_trees.scrolls[1].scrollbar_interaction[1].overlay_opacity = 1.;
    let snapshot = crate::HitSnapshot::new(&commit);
    assert_eq!(
        snapshot.scrollbar_at(point(115., 6.)).unwrap().part,
        Some(ScrollbarPart::Thumb)
    );
    assert!(snapshot.scrollbar_at(point(115., 14.)).is_none());
    let outside = snapshot
        .captured_scrollbar(
            vellium_types::DocumentId::ROOT.node(node(2)),
            1,
            point(160., 250.),
        )
        .unwrap();
    assert_eq!(outside.local, point(140., 250.));
}

#[test]
fn child_paint_and_hits_follow_the_rounded_transformed_iframe_below_an_overlay() {
    use vellium_types::{
        DocumentId,
        render::{FrameId, Viewport},
    };
    let root = DocumentId::ROOT;
    let child = DocumentId(1);
    let mut iframe = fragment(
        2,
        Some(1),
        &[],
        PaintValues {
            position: Position::Relative,
            transform: Some(crate::properties::translation(20., 0., 0.)),
            radii: [Size {
                width: 20.,
                height: 20.,
            }; 4],
            ..ink()
        },
    );
    iframe.kind = FragmentKind::EmbeddedDocument;
    iframe.border_box = Rect::new(10., 10., 80., 80.);
    iframe.border = [2.; 4];
    iframe.padding = [3.; 4];
    let mut overlay = fragment(
        3,
        Some(1),
        &[],
        PaintValues {
            position: Position::Relative,
            z_index: Some(2),
            ..ink()
        },
    );
    overlay.border_box = Rect::new(50., 40., 10., 10.);
    let parent = tree([
        fragment(1, None, &[2, 3], PaintValues::default()),
        iframe,
        overlay,
    ]);
    let mut fixed = fragment(
        2,
        Some(1),
        &[],
        PaintValues {
            position: Position::Fixed,
            top_layer: Some(1),
            ..ink()
        },
    );
    fixed.containing_block = None;
    let mut contents = tree([fragment(1, None, &[2], PaintValues::default()), fixed]);
    contents.document = child;
    let frame = crate::build_resolved_documents(
        &parent,
        &Mirror::default(),
        ResourceSeq(0),
        BTreeMap::from([(root.node(node(2)), (&contents, Mirror::default()))]),
        None,
        Default::default(),
    )
    .unwrap()
    .0;
    assert_eq!(
        frame
            .display_list
            .iter()
            .map(|i| (i.document, i.id.0.0))
            .collect::<Vec<_>>(),
        [(root, 2), (child, 2), (root, 3)]
    );
    let snapshot = crate::HitSnapshot::new(&crate::CommittedFrame {
        id: FrameId(1),
        frame,
        viewport: Viewport {
            css: Size {
                width: 160.,
                height: 120.,
            },
            device: [160, 120],
            scale: 1.,
            epoch: 0,
        },
        drag_overlay: None,
        debug: None,
        publication: None,
    });
    let hit = |x, y| crate::hit_test(&snapshot, point(x, y));
    let inside = hit(65., 45.).unwrap();
    assert_eq!(
        (inside.document, inside.target, inside.local),
        (child, node(2), point(30., 30.))
    );
    assert_eq!(hit(55., 45.).unwrap().target, node(3));
    assert_eq!(hit(31., 50.).unwrap().document, root);
    assert!(hit(34., 15.).is_none());
    assert!(hit(120., 50.).is_none());
    assert_eq!(
        snapshot.document_point(child, point(120., 50.)),
        Some(point(85., 35.))
    );
    assert_eq!(
        snapshot.document_point(root, point(120., 50.)),
        Some(point(120., 50.))
    );
    assert!(
        snapshot
            .document_point(DocumentId(33), point(0., 0.))
            .is_none()
    );
}

#[test]
fn the_focused_caret_places_the_window_ime() {
    use vellium_types::DocumentId;
    let tree = tree([fragment(1, None, &[], ink())]);
    let mut frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let rect = Rect::new(5., 8., 1., 14.);
    assert_eq!(frame.window_ime_area(), None);
    frame.ime_area = Some((DocumentId::ROOT, rect));
    assert_eq!(frame.window_ime_area(), Some(rect));
}

#[test]
fn a_fixed_box_stays_in_the_document_viewport_while_an_absolute_sibling_scrolls() {
    let mut viewport = fragment(1, None, &[2, 3], PaintValues::default());
    viewport.scroll = Some(Box::new(ScrollFrame {
        owner: NodeId::NONE,
        scrollport: viewport.border_box,
        content: Rect::new(0., 0., 100., 400.),
        offset: point(0., 200.),
        generation: 1,
        moved: Default::default(),
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
        wheel_axes: [false, true],
    }));
    let positioned = |id, position, y| {
        let mut item = fragment(id, Some(1), &[], PaintValues { position, ..ink() });
        item.border_box = Rect::new(0., y, 20., 20.);
        item
    };
    let tree = tree([
        viewport,
        positioned(2, Position::Fixed, 5.),
        positioned(3, Position::Absolute, 240.),
    ]);
    let frame = build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap();
    let hit = |y| hit_test_tree(&frame.hit_test, &frame.property_trees, point(5., y));
    assert_eq!(hit(10.), Some(node(2)));
    assert_eq!(hit(45.), Some(node(3)));
}

// The developer overlays: a box with every layer of the box model, placed at
// (20, 20) 60x40 with a 2px border, 3px padding and a 5px margin.
fn box_model_tree(style: PaintValues) -> FragmentTree {
    let mut boxed = fragment(2, Some(1), &[], style);
    boxed.border_box = Rect::new(20.0, 20.0, 60.0, 40.0);
    boxed.border = [2.0; 4];
    boxed.padding = [3.0; 4];
    boxed.margin = [5.0; 4];
    let mut other = fragment(3, Some(1), &[], ink());
    other.border_box = Rect::new(0.0, 80.0, 10.0, 10.0);
    tree([
        fragment(1, None, &[2, 3], PaintValues::default()),
        boxed,
        other,
    ])
}

fn build_with(
    tree: &FragmentTree,
    mirror: &Mirror,
    overlays: vellium_types::render::DebugOverlays,
) -> crate::Frame {
    crate::build_resolved_documents(
        tree,
        mirror,
        ResourceSeq(0),
        BTreeMap::<vellium_types::DocumentNode, (&FragmentTree, Mirror)>::new(),
        None,
        crate::frame::FrameSettings {
            overlays,
            ..Default::default()
        },
    )
    .unwrap()
    .0
}

fn ring_widths(item: &DisplayItem) -> [f32; 4] {
    let Primitive::Border { sides, .. } = &item.primitive else {
        panic!("not a ring: {item:?}");
    };
    sides.map(|side| side.width)
}

#[test]
fn overlays_off_build_the_frame_the_old_way() {
    use vellium_types::render::DebugOverlays;
    let tree = box_model_tree(ink());
    let mirror = Mirror {
        hovered: Some(node(2)),
        ..Mirror::default()
    };
    let off = build_with(&tree, &mirror, DebugOverlays::NONE);
    assert!(off.overlay_items.is_none());
    // Overlays never enter the page's own display list, property trees or
    // hit tree.
    let on = build_with(
        &tree,
        &mirror,
        DebugOverlays::LAYOUT.union(DebugOverlays::LAYOUT_ALL),
    );
    assert_eq!(*on.display_list, *off.display_list);
    assert_eq!(on.property_trees, off.property_trees);
    assert_eq!(on.hit_test.regions, off.hit_test.regions);
    assert!(on.overlay_items.is_some());
    // The other overlays are not paint's: asking for them builds nothing here.
    assert!(
        build_with(&tree, &mirror, DebugOverlays::TILES)
            .overlay_items
            .is_none()
    );
}

#[test]
fn layout_overlay_draws_the_hovered_boxes_four_layers() {
    use vellium_types::render::DebugOverlays;
    let tree = box_model_tree(ink());
    let mirror = Mirror {
        hovered: Some(node(2)),
        ..Mirror::default()
    };
    let frame = build_with(&tree, &mirror, DebugOverlays::LAYOUT);
    let items = frame.overlay_items.unwrap();
    assert_eq!(
        items.len(),
        4,
        "margin, border, padding and content only: {items:#?}"
    );
    let rect = |item: &DisplayItem| match &item.primitive {
        Primitive::Border { shape, .. } | Primitive::RoundedRect { shape, .. } => shape.rect,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        rect(&items[0]),
        Rect::new(15.0, 15.0, 70.0, 50.0),
        "margin box"
    );
    assert_eq!(ring_widths(&items[0]), [5.0; 4]);
    assert_eq!(
        rect(&items[1]),
        Rect::new(20.0, 20.0, 60.0, 40.0),
        "border box"
    );
    assert_eq!(ring_widths(&items[1]), [2.0; 4]);
    assert_eq!(
        rect(&items[2]),
        Rect::new(22.0, 22.0, 56.0, 36.0),
        "padding box"
    );
    assert_eq!(ring_widths(&items[2]), [3.0; 4]);
    assert_eq!(
        rect(&items[3]),
        Rect::new(25.0, 25.0, 50.0, 30.0),
        "content box"
    );
    // Four distinct colours, each translucent so the page shows through.
    let colors: Vec<_> = items
        .iter()
        .map(|item| match &item.primitive {
            Primitive::Border { sides, .. } => sides[0].color,
            Primitive::RoundedRect { color, .. } => *color,
            _ => unreachable!(),
        })
        .collect();
    for (index, color) in colors.iter().enumerate() {
        assert!(color.rgba[3] > 0.0 && color.rgba[3] < 1.0);
        assert!(colors[..index].iter().all(|other| other.rgba != color.rgba));
    }
    // Item ids stay out of the page's slot range.
    assert!(items.iter().all(|item| item.id.1 >= 1 << 30));
}

#[test]
fn a_full_paint_with_the_layout_overlays_off_visits_no_fragment_for_them() {
    use crate::debug_overlay::VISITED;
    use vellium_types::render::DebugOverlays;
    let visited = |mask| {
        VISITED.with(|count| count.set(0));
        let _ = build_with(&box_model_tree(ink()), &Mirror::default(), mask);
        VISITED.with(|count| count.get())
    };
    assert_eq!(visited(DebugOverlays::default()), 0);
    assert_eq!(
        visited(DebugOverlays::TILES.union(DebugOverlays::LAYERS)),
        0,
        "overlays that are not display items do not walk fragments either"
    );
    assert!(visited(DebugOverlays::LAYOUT_ALL) > 0);
    assert!(visited(DebugOverlays::LAYOUT) > 0);
}

#[test]
fn layout_overlay_without_a_hovered_element_is_an_empty_list() {
    use vellium_types::render::DebugOverlays;
    let frame = build_with(
        &box_model_tree(ink()),
        &Mirror::default(),
        DebugOverlays::LAYOUT,
    );
    assert_eq!(frame.overlay_items.unwrap().len(), 0);
}

#[test]
fn layout_overlay_follows_the_hovered_elements_transform_and_scroll_parent() {
    use vellium_types::render::DebugOverlays;
    let style = PaintValues {
        transform: Some([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [50.0, 0.0, 0.0, 1.0],
        ]),
        ..ink()
    };
    let tree = box_model_tree(style);
    let mirror = Mirror {
        hovered: Some(node(2)),
        ..Mirror::default()
    };
    let frame = build_with(&tree, &mirror, DebugOverlays::LAYOUT);
    let owner = frame
        .display_list
        .iter()
        .find(|item| item.id.0 == FragmentId(2))
        .expect("the element paints its background");
    assert_ne!(
        owner.properties.transform,
        Default::default(),
        "the element is transformed"
    );
    for item in frame.overlay_items.unwrap().iter() {
        assert_eq!(
            item.properties, owner.properties,
            "an overlay item uses the owning fragment's property refs"
        );
    }
}

#[test]
fn layout_all_outlines_every_box_once() {
    use vellium_types::render::DebugOverlays;
    let frame = build_with(
        &box_model_tree(ink()),
        &Mirror::default(),
        DebugOverlays::LAYOUT_ALL,
    );
    let items = frame.overlay_items.unwrap();
    // The viewport is not outlined; the two boxes are, with a 1px ring on
    // their border box.
    assert_eq!(items.len(), 2, "{items:#?}");
    for item in items.iter() {
        assert_eq!(ring_widths(item), [1.0; 4]);
    }
    let bounds: Vec<_> = items.iter().map(|item| item.bounds).collect();
    assert!(bounds.contains(&Rect::new(20.0, 20.0, 60.0, 40.0)));
    assert!(bounds.contains(&Rect::new(0.0, 80.0, 10.0, 10.0)));
    // Both together: the outlines plus the hovered box's four layers.
    let mirror = Mirror {
        hovered: Some(node(2)),
        ..Mirror::default()
    };
    let both = build_with(
        &box_model_tree(ink()),
        &mirror,
        DebugOverlays::LAYOUT.union(DebugOverlays::LAYOUT_ALL),
    );
    assert_eq!(both.overlay_items.unwrap().len(), 6);
}

#[test]
fn layout_overlay_clamps_negative_margins_and_collapsed_boxes() {
    use vellium_types::render::DebugOverlays;
    let mut tree = box_model_tree(ink());
    {
        let nodes = Arc::get_mut(&mut tree.nodes).unwrap();
        let boxed = Arc::get_mut(nodes.get_mut(&FragmentId(2)).unwrap()).unwrap();
        boxed.margin = [-4.0, 5.0, 5.0, 5.0];
        boxed.border_box = Rect::new(20.0, 20.0, 4.0, 4.0); // smaller than its padding
    }
    let mirror = Mirror {
        hovered: Some(node(2)),
        ..Mirror::default()
    };
    let items = build_with(&tree, &mirror, DebugOverlays::LAYOUT)
        .overlay_items
        .unwrap();
    // No ring gets a negative width and nothing has negative size; empty
    // boxes are dropped rather than drawn.
    for item in items.iter() {
        assert!(item.bounds.size.width > 0.0 && item.bounds.size.height > 0.0);
        if let Primitive::Border { .. } = item.primitive {
            assert!(ring_widths(item).iter().all(|width| *width >= 0.0));
        }
    }
}

#[test]
fn hover_comes_from_the_mirrors_element_state() {
    use crate::input::MirrorRead as _;
    use vellium_types::{
        fragment::{AtomId, Links, MirrorRead as CssMirror, NodeKind, NodeRead},
        journal::ElementState,
    };

    // document(1) > html(2) > [head(3), body(4) > [a(5), b(6) > c(7)]]; the
    // hover chain is html, body, b, c, as the engine sets it (every ancestor
    // of the element under the pointer is :hover).
    struct Tree;
    const HOVER: [u64; 4] = [2, 4, 6, 7];
    impl CssMirror for Tree {
        fn document(&self) -> NodeId {
            node(1)
        }
        fn node(&self, id: NodeId) -> Option<NodeRead<'_>> {
            let (parent, first, next) = match id.slot() {
                1 => (None, Some(2), None),
                2 => (Some(1), Some(3), None),
                3 => (Some(2), None, Some(4)),
                4 => (Some(2), Some(5), None),
                5 => (Some(4), None, Some(6)),
                6 => (Some(4), Some(7), None),
                7 => (Some(6), None, None),
                _ => return None,
            };
            let slot = |value: Option<u64>| value.map(node);
            let hovered = HOVER.contains(&u64::from(id.slot()));
            Some(NodeRead {
                kind: if id.slot() == 1 {
                    NodeKind::Document
                } else {
                    NodeKind::Element
                },
                links: Links {
                    parent: slot(parent),
                    first: slot(first),
                    next: slot(next),
                    ..Links::default()
                },
                name: None,
                attrs: Vec::new(),
                text: None,
                state: if hovered {
                    ElementState::HOVER
                } else {
                    ElementState::default()
                },
                own: Default::default(),
                descendants: Default::default(),
                listeners: Default::default(),
            })
        }
        fn atom(&self, _: AtomId) -> Option<&[u16]> {
            None
        }
    }
    let mirror = crate::shared::Mirror::new(&Tree);
    let hovered: Vec<u64> = (1..=7)
        .filter(|&slot| mirror.is_hovered(node(slot)))
        .collect();
    assert_eq!(hovered, HOVER, "only elements with the :hover state");
}

#[test]
fn the_layout_overlay_highlights_a_shadow_child_not_its_host() {
    use vellium_types::{
        fragment::{AtomId, Links, MirrorRead as CssMirror, NodeKind, NodeRead},
        journal::ElementState,
        render::DebugOverlays,
    };

    // document(1) > html(2) > body(3) > host(4), which hosts a shadow root(5)
    // holding child(6). The root's event parent is the host, and the child's
    // is the root. The host's own child links do not lead into the shadow
    // tree. The pointer is over the child, so html, body, host and child are
    // :hover.
    struct Shadowed;
    impl CssMirror for Shadowed {
        fn document(&self) -> NodeId {
            node(1)
        }
        fn node(&self, id: NodeId) -> Option<NodeRead<'_>> {
            let (kind, parent, first, next) = match id.slot() {
                1 => (NodeKind::Document, None, Some(2), None),
                2 => (NodeKind::Element, Some(1), Some(3), None),
                3 => (NodeKind::Element, Some(2), Some(4), None),
                4 => (NodeKind::Element, Some(3), None, None),
                5 => (NodeKind::Fragment, Some(4), Some(6), None),
                6 => (NodeKind::Element, Some(5), None, None),
                _ => return None,
            };
            let slot = |value: Option<u64>| value.map(node);
            Some(NodeRead {
                kind,
                links: Links {
                    parent: slot(parent),
                    first: slot(first),
                    next: slot(next),
                    ..Links::default()
                },
                name: None,
                attrs: Vec::new(),
                text: None,
                state: if [2, 3, 4, 6].contains(&id.slot()) {
                    ElementState::HOVER
                } else {
                    ElementState::default()
                },
                own: Default::default(),
                descendants: Default::default(),
                listeners: Default::default(),
            })
        }
        fn atom(&self, _: AtomId) -> Option<&[u16]> {
            None
        }
    }

    let mut host = fragment(4, Some(1), &[6], ink());
    host.border_box = Rect::new(0.0, 0.0, 180.0, 120.0);
    let mut child = fragment(6, Some(4), &[], ink());
    child.border_box = Rect::new(0.0, 0.0, 60.0, 50.0);
    let tree = tree([fragment(1, None, &[4], PaintValues::default()), host, child]);
    let frame = crate::build_resolved_documents(
        &tree,
        &crate::shared::Mirror::new(&Shadowed),
        ResourceSeq(0),
        BTreeMap::<vellium_types::DocumentNode, (&FragmentTree, crate::shared::Mirror)>::new(),
        None,
        crate::frame::FrameSettings {
            overlays: DebugOverlays::LAYOUT,
            ..Default::default()
        },
    )
    .unwrap()
    .0;
    let items = frame.overlay_items.unwrap();
    assert!(!items.is_empty(), "the pointer's element has an overlay");
    assert!(
        items.iter().all(|item| item.bounds.size.width <= 60.0),
        "the overlay is the 60x50 shadow child, not the 180x120 host: {items:#?}"
    );
}

#[test]
fn property_trees_that_share_their_nodes_are_equal_without_comparing_them() {
    let frame = build_resolved_frame(
        &tree([fragment(1, None, &[], ink())]),
        &Mirror::default(),
        ResourceSeq(0),
    )
    .unwrap();
    // A NaN matrix is unequal to itself, so only the pointer can say these are equal.
    let mut node = frame.property_trees.transforms[0].clone();
    node.local[0][0] = f32::NAN;
    let mut shared = frame.property_trees.clone();
    shared.transforms = Arc::from(vec![node.clone()]);
    assert_eq!(shared, shared.clone());
    let mut separate = shared.clone();
    separate.transforms = Arc::from(vec![node]);
    assert_ne!(shared, separate);
}

fn scrolled_tree(offset: Point, generation: u64, content_height: f32) -> FragmentTree {
    let mut scroller = fragment(2, Some(1), &[3], ink());
    scroller.border_box = Rect::new(0.0, 0.0, 50.0, 50.0);
    scroller.scroll = Some(Box::new(ScrollFrame {
        owner: node(2),
        scrollport: scroller.border_box,
        content: Rect::new(0.0, 0.0, 50.0, content_height),
        scroll_x: false,
        scroll_y: true,
        clip_x: true,
        clip_y: true,
        wheel_axes: [false, true],
        offset,
        generation,
        moved: offset,
    }));
    tree([
        fragment(1, None, &[2], PaintValues::default()),
        scroller,
        fragment(3, Some(2), &[], ink()),
    ])
}

fn frames_of(
    tree: &FragmentTree,
) -> impl Fn(vellium_types::DocumentId, FragmentId) -> Option<vellium_types::fragment::ScrollFrame>
{
    let frames: Vec<_> = tree
        .nodes
        .iter()
        .filter_map(|(id, fragment)| Some((*id, fragment.scroll.as_deref().copied()?)))
        .collect();
    move |document, id| {
        let (_, frame) = frames.iter().find(|(found, _)| *found == id)?;
        (document == vellium_types::DocumentId::ROOT).then_some(
            vellium_types::fragment::ScrollFrame {
                owner: frame.owner,
                offset: frame.offset,
                generation: frame.generation,
                moved: frame.moved,
                scrollport: frame.scrollport,
                content: frame.content,
                pixel: [0.0; 2],
                gutter: Default::default(),
                scroll_x: frame.scroll_x,
                scroll_y: frame.scroll_y,
                clip_x: frame.clip_x,
                clip_y: frame.clip_y,
            },
        )
    }
}

#[test]
fn syncing_scroll_nodes_gives_what_a_build_from_the_scrolled_frames_gives() {
    let build = |tree: &FragmentTree| {
        build_resolved_frame(tree, &Mirror::default(), ResourceSeq(0)).unwrap()
    };
    let before = build(&scrolled_tree(point(0.0, 0.0), 0, 200.0));
    let scrolled = scrolled_tree(point(0.0, 40.0), 3, 200.0);
    let after = build(&scrolled);
    assert_ne!(before.property_trees, after.property_trees);

    let mut synced = before.property_trees.clone();
    assert!(synced.sync_scrolls(frames_of(&scrolled)));
    assert_eq!(synced, after.property_trees);
    assert!(Arc::ptr_eq(
        &synced.transforms,
        &before.property_trees.transforms
    ));
    assert_eq!(synced.scrolls[1].initial_offset, point(0.0, 40.0));
}

#[test]
fn syncing_scroll_nodes_refuses_a_change_of_more_than_the_offset() {
    let before = build_resolved_frame(
        &scrolled_tree(point(0.0, 0.0), 0, 200.0),
        &Mirror::default(),
        ResourceSeq(0),
    )
    .unwrap();
    let longer = scrolled_tree(point(0.0, 10.0), 1, 300.0);
    assert!(
        !before
            .property_trees
            .clone()
            .sync_scrolls(frames_of(&longer))
    );
    assert!(!before.property_trees.clone().sync_scrolls(|_, _| None));
    let other_document = frames_of(&longer);
    assert!(
        !before
            .property_trees
            .clone()
            .sync_scrolls(|_, id| other_document(vellium_types::DocumentId(7), id))
    );
}

/// Which items changed, came, went or traded places decides the damage, and
/// where in the list they are does not.
#[test]
fn damage_covers_the_items_that_changed_came_or_went() {
    let viewport = vellium_types::render::Viewport {
        css: Size {
            width: 1000.0,
            height: 100.0,
        },
        device: [1000, 100],
        scale: 1.0,
        epoch: 1,
    };
    let mut state = 5_u64;
    let mut below = |limit: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize % limit
    };
    let frame = |boxes: &[(u64, f32)]| {
        let ids: Vec<u64> = boxes.iter().map(|(id, _)| *id).collect();
        let root = fragment(1, None, &ids, PaintValues::default());
        let boxes = boxes.iter().map(|&(id, height)| {
            let mut fragment = fragment(id, Some(1), &[], ink());
            fragment.border_box = Rect::new(id as f32 * 20.0, 10.0, 10.0, height);
            fragment
        });
        let tree = tree(std::iter::once(root).chain(boxes));
        build_resolved_frame(&tree, &Mirror::default(), ResourceSeq(0)).unwrap()
    };
    let mut reordered = 0;
    for _ in 0..500 {
        let old: Vec<(u64, f32)> = (2..2 + below(8) as u64).map(|id| (id, 10.0)).collect();
        let mut new = old.clone();
        for edit in 0..below(4) {
            let at = below(new.len() + 1);
            match (below(4), at < new.len()) {
                (0, _) => new.insert(at, (20 + edit as u64, 10.0)),
                (1, true) => drop(new.remove(at)),
                (2, true) => new.swap(0, at),
                (_, true) => new[at].1 += 5.0,
                _ => {}
            }
        }
        let kept: Vec<_> = new.iter().map(|b| b.0).filter(|&id| id < 20).collect();
        let height = |list: &[(u64, f32)], id| list.iter().find(|b| b.0 == id).map(|b| b.1);
        // Where each box differs, as its left edge, top and height.
        let mut expected = Vec::new();
        for (id, from) in (2..30).map(|id| (id, height(&old, id))) {
            let (top, bottom) = match (from, height(&new, id)) {
                (Some(from), Some(to)) if from < to => (from, to),
                (None, Some(alone)) | (Some(alone), None) => (0.0, alone),
                _ => continue,
            };
            expected.push([id as f32 * 20.0 - 1.0, 9.0 + top, bottom - top + 2.0]);
        }
        let previous = crate::CommittedFrame {
            id: vellium_types::render::FrameId(1),
            viewport,
            frame: frame(&old),
            publication: None,
            drag_overlay: None,
            debug: None,
        };
        let damage = crate::frame_damage(&previous, viewport, &frame(&new), ResourceSeq(0));
        let crate::Damage::Rects { rects, .. } = damage else {
            panic!("{old:?} to {new:?}");
        };
        let mut rects: Vec<_> = rects
            .iter()
            .map(|rect| [rect.origin.x, rect.origin.y, rect.size.height])
            .collect();
        if !kept.is_sorted() {
            reordered += 1;
            // Those that have another place among the others are drawn again as
            // a whole, and no more of them than it takes.
            let whole = |rect: &[f32; 3], b: &(u64, f32)| {
                *rect == [b.0 as f32 * 20.0 - 1.0, 9.0, b.1 + 2.0]
            };
            let drawn = |list: &[(u64, f32)]| -> Vec<u64> {
                let drawn = list
                    .iter()
                    .filter(|b| rects.iter().any(|rect| whole(rect, b)));
                drawn.map(|b| b.0).collect()
            };
            let again = drawn(&new);
            let left: Vec<_> = kept.iter().filter(|id| !again.contains(id)).collect();
            assert!(left.is_sorted(), "{old:?} to {new:?}");
            // Three edits at most, and a swap moves two.
            assert!(kept.len() - left.len() <= 6, "{old:?} to {new:?}");
            let covers = |part: &[f32; 3]| {
                rects.iter().any(|rect| {
                    rect[0] == part[0]
                        && rect[1] <= part[1]
                        && rect[1] + rect[2] >= part[1] + part[2]
                })
            };
            assert!(expected.iter().all(covers), "{old:?} to {new:?}");
            continue;
        }
        rects.sort_by(|a, b| a.partial_cmp(b).unwrap());
        expected.sort_by(|a, b| a.partial_cmp(b).unwrap());
        assert_eq!(rects, expected, "{old:?} to {new:?}");
    }
    assert!((20..400).contains(&reordered), "{reordered} reordered");
}

mod groups {
    use super::*;
    use crate::{
        ProjectionCache, SelectionPaint, build_frame, build_hit_test,
        build_window_frame_with_overlays,
    };
    use vellium_types::{
        DocumentId,
        fragment::{self as css, AtomId, NodeKind, NodeRead},
        render::{DebugOverlays, FontInstanceId},
    };

    struct Elements;

    impl css::MirrorRead for Elements {
        fn document(&self) -> NodeId {
            NodeId::NONE
        }
        fn node(&self, id: NodeId) -> Option<NodeRead<'_>> {
            (!id.is_none()).then(|| NodeRead {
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

    fn fragment(
        id: u64,
        kind: css::FragmentKind,
        parent: Option<u64>,
        children: &[u64],
        rect: Rect,
    ) -> css::Fragment {
        css::Fragment {
            id: FragmentId(id),
            owner: if kind == css::FragmentKind::Group {
                node(2)
            } else {
                node(id)
            },
            kind,
            parent: parent.map(FragmentId),
            containing_block: parent.map(FragmentId),
            children: children.iter().copied().map(FragmentId).collect(),
            border_box: rect,
            padding: Default::default(),
            border: Default::default(),
            margin: Default::default(),
            first_baseline: None,
            last_baseline: None,
            scrollable_overflow: rect,
            scroll: None,
            sticky: None,
            content: css::FragmentContent::None,
            style: Arc::default(),
        }
    }

    /// A box with a background and a line of text in it, `at` the box's
    /// origin and with the group's origin `group`, if any.
    fn page(group: Option<Point>, at: Point) -> css::FragmentTree {
        use css::FragmentKind::{Box, Group, Text, Viewport};
        let mut boxed = fragment(
            5,
            Box,
            Some(if group.is_some() { 3 } else { 2 }),
            &[6],
            Rect::new(at.x, at.y, 50.0, 20.0),
        );
        boxed.style = Arc::new(css::PaintValues {
            art: css::ArtValues {
                background_color: css::PaintColor::srgb(0.0, 0.0, 1.0, 1.0),
                ..Default::default()
            },
            ..Default::default()
        });
        let mut text = fragment(
            6,
            Text,
            Some(5),
            &[],
            Rect::new(at.x + 2.3125, at.y, 30.0, 20.0),
        );
        text.content = css::FragmentContent::Text(std::boxed::Box::new([css::PositionedRun {
            outlines: None,
            filled: false,
            font: FontInstanceId(7),
            scale: 1.0,
            baseline: at.y + 12.890625,
            bidi_level: 0,
            glyphs: std::boxed::Box::new([css::PositionedGlyph {
                glyph_id: 3,
                position: point(at.x + 2.3125, at.y + 12.890625),
                cluster: 0,
            }]),
            source_ranges: Default::default(),
            decoration_spans: std::boxed::Box::default(),
        }]));
        let mut nodes = vec![
            fragment(1, Viewport, None, &[2], Rect::new(0.0, 0.0, 400.0, 3000.0)),
            boxed,
            text,
        ];
        match group {
            Some(origin) => {
                nodes.push(fragment(
                    2,
                    Box,
                    Some(1),
                    &[3],
                    Rect::new(0.0, 0.0, 200.0, 3000.0),
                ));
                nodes.push(fragment(
                    3,
                    Group,
                    Some(2),
                    &[5],
                    Rect::new(origin.x, origin.y, 180.0, 100.0),
                ));
            }
            None => nodes.push(fragment(
                2,
                Box,
                Some(1),
                &[5],
                Rect::new(0.0, 0.0, 200.0, 3000.0),
            )),
        }
        css::FragmentTree {
            root: FragmentId(1),
            ime_area: None,
            caret: None,
            nodes: nodes.into_iter().map(|f| (f.id, f)).collect(),
            generation: 0,
            scroll_revision: 0,
        }
    }

    /// A viewport of 400 by 300 over a stack of 20px blocks with a background
    /// each, in groups of 8 and those in groups of 4. Blocks are 100 + i and
    /// groups 10_000 + i. The viewport scrolls, and each group's ink is its
    /// border box.
    fn stack(blocks: u64) -> css::FragmentTree {
        use css::FragmentKind::{Box, Group, Viewport};
        let mut nodes = vec![
            fragment(1, Viewport, None, &[2], Rect::new(0.0, 0.0, 400.0, 300.0)),
            fragment(
                2,
                Box,
                Some(1),
                &[],
                Rect::new(0.0, 0.0, 400.0, blocks as f32 * 20.0),
            ),
        ];
        let mut outer: Vec<u64> = Vec::new();
        for leaf in 0..blocks.div_ceil(8) {
            let id = 10_000 + leaf;
            let parent = 20_000 + leaf / 4;
            let items: Vec<u64> = (leaf * 8..blocks.min(leaf * 8 + 8))
                .map(|i| 100 + i)
                .collect();
            for (index, &item) in items.iter().enumerate() {
                let mut block = fragment(
                    item,
                    Box,
                    Some(id),
                    &[],
                    Rect::new(0.0, index as f32 * 20.0, 400.0, 20.0),
                );
                block.style = Arc::new(css::PaintValues {
                    art: css::ArtValues {
                        background_color: css::PaintColor::srgb(0.0, 0.0, 1.0, 1.0),
                        ..Default::default()
                    },
                    ..Default::default()
                });
                nodes.push(block);
            }
            let at = (leaf % 4) as f32 * 160.0;
            let height = items.len() as f32 * 20.0;
            nodes.push(fragment(
                id,
                Group,
                Some(parent),
                &items,
                Rect::new(0.0, at, 400.0, height),
            ));
            if leaf % 4 == 0 {
                outer.push(parent);
                nodes.push(fragment(
                    parent,
                    Group,
                    Some(2),
                    &[],
                    Rect::new(0.0, leaf as f32 * 160.0, 400.0, 0.0),
                ));
            }
        }
        let mut tree = css::FragmentTree {
            root: FragmentId(1),
            ime_area: None,
            caret: None,
            nodes: nodes.into_iter().map(|f| (f.id, f)).collect(),
            generation: 0,
            scroll_revision: 0,
        };
        for &id in &outer {
            let leaves: std::boxed::Box<[FragmentId]> = tree
                .nodes
                .values()
                .filter(|f| f.parent == Some(FragmentId(id)))
                .map(|f| f.id)
                .collect();
            let group = tree.nodes.get_mut(&FragmentId(id)).unwrap();
            group.border_box.size.height = leaves.len() as f32 * 160.0;
            group.children = leaves;
        }
        tree.nodes.get_mut(&FragmentId(2)).unwrap().children =
            outer.into_iter().map(FragmentId).collect();
        let ids: Vec<_> = tree.nodes.values().map(|f| f.id).collect();
        for id in ids {
            let fragment = tree.nodes.get_mut(&id).unwrap();
            if fragment.kind == css::FragmentKind::Group {
                let size = fragment.border_box.size;
                fragment.set_ink_overflow(Some(Rect::new(0.0, 0.0, size.width, size.height)));
            }
        }
        let height = blocks as f32 * 20.0;
        tree.nodes.get_mut(&FragmentId(1)).unwrap().scroll =
            Some(std::boxed::Box::new(css::ScrollFrame {
                owner: node(1),
                offset: Point::default(),
                generation: 1,
                moved: Point::default(),
                scrollport: Rect::new(0.0, 0.0, 400.0, 300.0),
                content: Rect::new(0.0, 0.0, 400.0, height),
                pixel: [0.0; 2],
                gutter: Default::default(),
                scroll_x: false,
                scroll_y: true,
                clip_x: true,
                clip_y: true,
            }));
        tree
    }

    fn scroll_to(tree: &mut css::FragmentTree, y: f32) {
        let root = tree.nodes.get_mut(&FragmentId(1)).unwrap();
        root.scroll.as_mut().unwrap().offset.y = y;
    }

    fn frame(tree: &css::FragmentTree, cache: &mut ProjectionCache) -> crate::Frame {
        build_window_frame_with_overlays(
            DocumentId::ROOT,
            tree,
            &Elements,
            ResourceSeq(0),
            1.0,
            Default::default(),
            SelectionPaint {
                focus: Default::default(),
                caret_visible: true,
            },
            DebugOverlays::NONE,
            cache,
        )
        .unwrap()
    }

    /// The tree with no group ink, which paint never culls.
    fn unbounded(tree: &css::FragmentTree) -> css::FragmentTree {
        let mut tree = tree.clone();
        let ids: Vec<_> = tree.nodes.values().map(|f| f.id).collect();
        for id in ids {
            let fragment = tree.nodes.get_mut(&id).unwrap();
            if fragment.kind == css::FragmentKind::Group {
                fragment.set_ink_overflow(None);
            }
        }
        tree
    }

    /// A culled frame, from `cache` and from scratch, against a full paint:
    /// the same items in the same order, but those left out are out of view,
    /// and so are the hit regions left out.
    fn check_culled(tree: &css::FragmentTree, cache: &mut ProjectionCache) -> usize {
        let full = frame(&unbounded(tree), &mut ProjectionCache::default());
        let culled = frame(tree, cache);
        assert_eq!(
            format!(
                "{:?}",
                frame(tree, &mut ProjectionCache::default()).display_list
            ),
            format!("{:?}", culled.display_list)
        );
        assert_eq!(
            culled.property_trees.transforms,
            full.property_trees.transforms
        );
        let offset = tree.nodes[&FragmentId(1)].scroll.as_ref().unwrap().offset.y;
        let view = Rect::new(0.0, offset, 400.0, 300.0);
        let mut kept = culled.display_list.iter().peekable();
        for item in full.display_list.iter() {
            if kept.peek().is_some_and(|kept| **kept == *item) {
                kept.next();
            } else {
                assert!(item.bounds.intersection(&view).is_none(), "{item:?}");
            }
        }
        assert!(kept.next().is_none(), "an item a full paint lacks");
        let mut regions = culled.hit_test.regions.iter().peekable();
        for region in full.hit_test.regions.iter() {
            if regions.peek().is_some_and(|kept| **kept == *region) {
                regions.next();
            } else {
                assert!(
                    region.shape.rect.intersection(&view).is_none(),
                    "{region:?}"
                );
            }
        }
        assert!(regions.next().is_none());
        culled.display_list.len()
    }

    fn items(tree: &css::FragmentTree, dpr: f64, cache: &mut ProjectionCache) -> String {
        let frame = build_window_frame_with_overlays(
            DocumentId::ROOT,
            tree,
            &Elements,
            ResourceSeq(0),
            dpr,
            Default::default(),
            SelectionPaint {
                focus: Default::default(),
                caret_visible: true,
            },
            DebugOverlays::NONE,
            cache,
        )
        .unwrap();
        format!("{:?}", frame.display_list)
    }

    #[test]
    fn a_group_paints_and_hits_what_is_below_it_where_the_flat_tree_has_it() {
        // Values that add up exactly, so both trees hold the same document positions.
        let flat = page(None, point(10.0, 1000.25));
        let grouped = page(Some(point(8.0, 990.5)), point(2.0, 9.75));
        for dpr in [1.0, 1.25, 1.5] {
            let fresh = items(&flat, dpr, &mut ProjectionCache::default());
            assert!(fresh.contains("GlyphRun"));
            assert_eq!(items(&grouped, dpr, &mut ProjectionCache::default()), fresh);
            for (point, target) in [
                (point(11.0, 1005.0), node(5)),
                (point(20.0, 1005.0), node(6)),
                (point(150.0, 1050.0), node(2)),
            ] {
                let hit = |tree| {
                    let (hits, properties) = build_hit_test(tree, &Elements, dpr).unwrap();
                    hit_test_tree(&hits, &properties, point)
                };
                assert_eq!(hit(&flat), Some(target));
                assert_eq!(hit(&grouped), Some(target));
            }
        }
    }

    #[test]
    fn a_moved_group_moves_what_is_below_it_from_the_projection_cache() {
        let dpr = 1.25;
        let mut cache = ProjectionCache::default();
        let mut grouped = page(Some(point(8.0, 990.5)), point(2.0, 9.75));
        items(&grouped, dpr, &mut cache);
        let group = grouped.nodes.get_mut(&FragmentId(3)).unwrap();
        group.border_box.origin.y += 10.375;
        group.scrollable_overflow = group.border_box;
        let moved = items(&grouped, dpr, &mut cache);
        let flat = page(None, point(10.0, 1010.625));
        assert_eq!(moved, items(&flat, dpr, &mut ProjectionCache::default()));
    }

    #[test]
    fn a_moved_group_moves_a_group_inside_it_from_the_projection_cache() {
        let dpr = 1.25;
        let mut cache = ProjectionCache::default();
        let mut grouped = page(Some(point(8.0, 990.5)), point(1.5, 5.5));
        grouped.nodes.insert(
            FragmentId(4),
            fragment(
                4,
                css::FragmentKind::Group,
                Some(3),
                &[5],
                Rect::new(0.5, 4.25, 170.0, 90.0),
            ),
        );
        grouped.nodes.get_mut(&FragmentId(3)).unwrap().children = [FragmentId(4)].into();
        grouped.nodes.get_mut(&FragmentId(5)).unwrap().parent = Some(FragmentId(4));
        let flat = page(None, point(10.0, 1000.25));
        let fresh = ProjectionCache::default;
        assert_eq!(
            items(&grouped, dpr, &mut cache),
            items(&flat, dpr, &mut fresh())
        );
        let outer = grouped.nodes.get_mut(&FragmentId(3)).unwrap();
        outer.border_box.origin.y += 10.375;
        outer.scrollable_overflow = outer.border_box;
        let moved = items(&grouped, dpr, &mut cache);
        let flat = page(None, point(10.0, 1010.625));
        assert_eq!(moved, items(&flat, dpr, &mut fresh()));
    }

    #[test]
    fn a_drag_image_inside_a_group_is_the_flat_trees() {
        let image = |tree: &css::FragmentTree| {
            let target = vellium_types::DocumentNode {
                document: DocumentId::ROOT,
                node: node(5),
            };
            let image =
                crate::build_drag_image(tree, &Elements, target, None, ResourceSeq(0), 1.25)
                    .unwrap();
            (image.size, format!("{:?}", image.frame.display_list))
        };
        let flat = page(None, point(10.0, 1000.25));
        let grouped = page(Some(point(8.0, 990.5)), point(2.0, 9.75));
        assert_eq!(image(&grouped), image(&flat));
    }

    #[test]
    fn counts_the_groups_a_frame_invalidates_and_builds() {
        let mut tree = unbounded(&stack(64));
        let mut cache = ProjectionCache::default();
        cache.count_groups();
        items(&tree, 1.0, &mut cache);
        let all = crate::PaintCounts {
            paint_groups_invalidated: 10,
            paint_groups_rebuilt: 10,
            display_items_rebuilt: 64,
            hit_regions_rebuilt: 65,
            fragments_projected: 76,
        };
        assert_eq!(cache.counts(), all);
        // A block in the second leaf changes: its leaf and the leaf's group.
        tree.nodes
            .get_mut(&FragmentId(110))
            .unwrap()
            .border_box
            .size
            .width = 300.0;
        items(&tree, 1.0, &mut cache);
        assert_eq!(
            cache.counts(),
            crate::PaintCounts {
                paint_groups_invalidated: 2,
                paint_groups_rebuilt: 0,
                display_items_rebuilt: 1,
                hit_regions_rebuilt: 1,
                fragments_projected: 1,
            }
        );
        // A block that takes in another changes how the walk goes.
        let block = tree.nodes.get_mut(&FragmentId(110)).unwrap();
        block.children = [FragmentId(500)].into();
        tree.nodes.insert(
            FragmentId(500),
            fragment(500, css::FragmentKind::Box, Some(110), &[], Rect::default()),
        );
        items(&tree, 1.0, &mut cache);
        assert_eq!(
            cache.counts(),
            crate::PaintCounts {
                paint_groups_invalidated: 2,
                hit_regions_rebuilt: 66,
                fragments_projected: 2,
                ..all
            }
        );
    }

    /// Elements whose listeners and parents change without their fragments.
    #[derive(Default)]
    struct Dom {
        listeners: BTreeMap<NodeId, ListenerFlags>,
        texts: BTreeMap<NodeId, NodeId>,
    }

    impl css::MirrorRead for Dom {
        fn document(&self) -> NodeId {
            NodeId::NONE
        }
        fn node(&self, id: NodeId) -> Option<NodeRead<'_>> {
            let mut node = css::MirrorRead::node(&Elements, id)?;
            node.listeners = self.listeners.get(&id).copied().unwrap_or_default();
            if let Some(&parent) = self.texts.get(&id) {
                node.kind = NodeKind::Text;
                node.links.parent = Some(parent);
            }
            Some(node)
        }
        fn atom(&self, _: AtomId) -> Option<&[u16]> {
            None
        }
    }

    #[test]
    fn the_resize_grip_covers_the_pixels_chromium_draws_over_scrolled_content() {
        use css::ResizeGrip::{Left, Right};
        for corner in [Right, Left] {
            let mut tree = page(None, point(0.0, 0.0));
            let boxed = tree.nodes.get_mut(&FragmentId(5)).unwrap();
            boxed.border = css::Edges {
                top: 1.0,
                right: 1.0,
                bottom: 1.0,
                left: 1.0,
            };
            Arc::make_mut(&mut boxed.style).box_paint.resize_grip = Some(corner);
            let mut scroll = tree.nodes[&FragmentId(1)].scroll.clone();
            scroll.get_or_insert_with(|| {
                std::boxed::Box::new(css::ScrollFrame {
                    owner: node(5),
                    offset: point(0.0, 30.0),
                    generation: 1,
                    moved: Point::default(),
                    scrollport: Rect::new(1.0, 1.0, 48.0, 18.0),
                    content: Rect::new(1.0, 1.0, 48.0, 200.0),
                    pixel: [0.0; 2],
                    gutter: Default::default(),
                    scroll_x: false,
                    scroll_y: true,
                    clip_x: true,
                    clip_y: true,
                })
            });
            tree.nodes.get_mut(&FragmentId(5)).unwrap().scroll = scroll;
            let frame = build_frame(&tree, &Elements, ResourceSeq(0), 1.0).unwrap();
            let [.., dark, light] = &frame.display_list[..] else {
                panic!("expected a grip after everything else");
            };
            let text = frame
                .display_list
                .iter()
                .find(|item| matches!(item.primitive, Primitive::GlyphRun(_)))
                .unwrap();
            assert_ne!(text.properties.transform, dark.properties.transform);
            // Distances from the bottom corner of the padding box.
            let pixels = |item: &DisplayItem| {
                let Primitive::Path(path) = &item.primitive else {
                    panic!("expected a path");
                };
                let mut covered = Vec::new();
                for up in 1..=12 {
                    for along in 1..=12 {
                        let x = match corner {
                            Right => 49.0 - f64::from(along) + 0.5,
                            Left => 1.0 + f64::from(along) - 0.5,
                        };
                        let at = kurbo::Point::new(x, 19.0 - f64::from(up) + 0.5);
                        if kurbo::Shape::contains(&*path.path, at) {
                            covered.push((along, up));
                        }
                    }
                }
                covered
            };
            assert_eq!(
                pixels(dark),
                [
                    (5, 3),
                    (9, 3),
                    (4, 4),
                    (8, 4),
                    (3, 5),
                    (7, 5),
                    (6, 6),
                    (5, 7),
                    (4, 8),
                    (3, 9)
                ]
            );
            assert_eq!(
                pixels(light),
                pixels(dark)
                    .into_iter()
                    .map(|(along, up)| (along, up - 1))
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn a_small_box_cuts_the_resize_grip_off() {
        use css::ResizeGrip::{Left, Right};
        // The size of the padding box, and the pixels Chromium draws in it.
        let cases = [
            (9.0, 9.0, 10),
            (8.0, 8.0, 8),
            (7.0, 7.0, 6),
            (5.0, 5.0, 3),
            (3.0, 3.0, 0),
            (40.0, 7.0, 8),
            (40.0, 4.0, 4),
            (7.0, 40.0, 8),
            (4.0, 40.0, 4),
        ];
        for ((width, height, pixels), corner) in cases
            .into_iter()
            .flat_map(|case| [(case, Right), (case, Left)])
        {
            let mut tree = page(None, point(0.0, 0.0));
            let boxed = tree.nodes.get_mut(&FragmentId(5)).unwrap();
            boxed.border = Default::default();
            boxed.border_box.size = Size { width, height };
            let area = boxed.border_box;
            Arc::make_mut(&mut boxed.style).box_paint.resize_grip = Some(corner);
            let frame = build_frame(&tree, &Elements, ResourceSeq(0), 1.0).unwrap();
            let mut paths = frame.display_list.iter().filter_map(|item| {
                if let Primitive::Path(path) = &item.primitive {
                    Some(&path.path)
                } else {
                    None
                }
            });
            let dark = paths.next();
            let size = dark.map_or(0.0, |path| kurbo::Shape::area(&**path));
            assert_eq!(size, f64::from(pixels), "{width}x{height} {corner:?}");
            if let Some(path) = dark {
                let bounds = kurbo::Shape::bounding_box(&**path);
                assert!(bounds.x0 >= f64::from(area.origin.x));
                assert!(bounds.x1 <= f64::from(area.max_x()));
                assert!(bounds.y0 >= f64::from(area.origin.y));
            }
        }
    }

    const TEXTS: u64 = 1000;
    const HIGHLIGHTS: u64 = 3000;

    fn run_of(glyphs: usize, at: Point) -> css::FragmentContent {
        css::FragmentContent::Text(std::boxed::Box::new([css::PositionedRun {
            outlines: None,
            filled: false,
            font: FontInstanceId(7),
            scale: 1.0,
            baseline: at.y + 14.0,
            bidi_level: 0,
            glyphs: (0..glyphs)
                .map(|i| css::PositionedGlyph {
                    glyph_id: i as u32 % 5,
                    position: point(at.x + 7.25 * i as f32, at.y + 14.0),
                    cluster: i as u32,
                })
                .collect(),
            source_ranges: Default::default(),
            decoration_spans: std::boxed::Box::default(),
        }]))
    }

    /// Edits, hovers, scrolls and caret blinks give a cache that keeps the
    /// last frame what a build from nothing gives.
    #[test]
    fn random_changes_paint_what_a_build_from_nothing_paints() {
        use crate::properties::ScrollAhead;
        use css::FragmentKind::{Box, Text};
        let blocks = 160;
        let (mut repainted, mut built) = (0, 0);
        for seed in 1..=12_u64 {
            let mut state = seed;
            let mut below = |limit: u64| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                (state >> 33) % limit
            };
            let mut tree = stack(blocks);
            if seed % 4 == 0 {
                tree = unbounded(&tree);
            }
            let mut dom = Dom::default();
            for block in 0..blocks {
                let [parent, id] = [100 + block, TEXTS + block];
                let at = tree.nodes[&FragmentId(parent)].border_box.origin;
                tree.nodes.get_mut(&FragmentId(parent)).unwrap().children = [FragmentId(id)].into();
                let mut text = fragment(
                    id,
                    Text,
                    Some(parent),
                    &[],
                    Rect::new(0.0, at.y, 36.25, 20.0),
                );
                text.content = run_of(5, at);
                tree.nodes.insert(FragmentId(id), text);
                dom.texts.insert(node(id), node(parent));
                let boxed = tree.nodes.get_mut(&FragmentId(parent)).unwrap();
                match block % 9 {
                    2 => {
                        // Selected text.
                        boxed.children = [FragmentId(id), FragmentId(HIGHLIGHTS + block)].into();
                        let rect = Rect::new(0.0, at.y, 20.0, 20.0);
                        let mut highlight =
                            fragment(HIGHLIGHTS + block, Box, Some(parent), &[], rect);
                        highlight.content = css::FragmentContent::EditingRect(
                            css::PaintColor::srgb(0.2, 0.4, 1.0, 0.5),
                        );
                        tree.nodes.insert(highlight.id, highlight);
                    }
                    4 => {
                        let style = Arc::make_mut(&mut boxed.style);
                        style.stacking.position = css::PositionKind::Sticky;
                        boxed.sticky = Some(std::boxed::Box::new(css::StickyConstraints {
                            scroll_owner: node(1),
                            containing_rect: Rect::new(0.0, 0.0, 400.0, 160.0),
                            insets: css::Edges {
                                top: Some(5.0),
                                ..Default::default()
                            },
                        }));
                    }
                    6 => {
                        boxed.content = css::FragmentContent::Canvas {
                            id: node(parent),
                            bitmap_size: [40, 20],
                        };
                    }
                    _ => {}
                }
            }
            let caret = FragmentId(5000);
            let mut caret_visible = true;
            let mut previous: Option<crate::CommittedFrame> = None;
            let mut cache = ProjectionCache::default();
            let mut inserted = 0;
            let mut styled = Vec::new();
            let mut paths = 0;
            for step in 0..120 {
                // Near the view, or anywhere.
                let y = tree.nodes[&FragmentId(1)].scroll.as_ref().unwrap().offset.y;
                let block = match below(4) {
                    0 => below(blocks),
                    _ => (y as u64 / 20 + below(18)).min(blocks - 1),
                };
                let [boxed, text] = [FragmentId(100 + block), FragmentId(TEXTS + block)];
                let kind = below(17);
                match kind {
                    0..=5 => {
                        for id in [text, FragmentId(TEXTS + block / 2)] {
                            let glyphs = below(12) as usize;
                            let text = tree.nodes.get_mut(&id).unwrap();
                            text.border_box.size.width = 7.25 * glyphs as f32;
                            text.content = run_of(glyphs, text.border_box.origin);
                        }
                    }
                    6 => {
                        let boxed = tree.nodes.get_mut(&boxed).unwrap();
                        let style = Arc::make_mut(&mut boxed.style);
                        style.art.background_color.alpha = below(3) as f32 / 2.0;
                    }
                    7 => {
                        let at = below(styled.len() as u64 + 1) as usize;
                        let boxed = styled.get(at).copied().unwrap_or(boxed);
                        let boxed = tree.nodes.get_mut(&boxed).unwrap();
                        boxed.border_box.size.width = 400.0 - below(3) as f32;
                    }
                    8 => scroll_to(&mut tree, below(blocks * 20 - 300) as f32),
                    9 => caret_visible = !caret_visible,
                    10 => {
                        // The caret goes into another block.
                        if let Some(old) = tree.caret.take() {
                            let id = tree.nodes[&old.fragment].parent.unwrap();
                            tree.nodes.remove(&caret);
                            let old = tree.nodes.get_mut(&id).unwrap();
                            old.children = old.children[..1].into();
                        }
                        let parent = tree.nodes.get_mut(&boxed).unwrap();
                        parent.children = [text, caret].into();
                        let at = parent.border_box.origin;
                        let mut fragment = fragment(
                            5000,
                            Box,
                            Some(boxed.0),
                            &[],
                            Rect::new(9.0, at.y, 1.0, 20.0),
                        );
                        fragment.content = css::FragmentContent::EditingRect(
                            css::PaintColor::srgb(0.0, 0.0, 0.0, 1.0),
                        );
                        tree.nodes.insert(caret, fragment);
                        tree.caret = Some(css::InsertionCaret {
                            fragment: caret,
                            host: node(2),
                            edit_revision: 0,
                            focus: (node(1000), 0),
                            upstream: false,
                        });
                    }
                    11 => {
                        // Typing moves it.
                        if let Some(caret) = tree.nodes.get_mut(&caret) {
                            caret.border_box.origin.x += 7.25;
                        }
                    }
                    12 => {
                        styled.push(boxed);
                        let boxed = tree.nodes.get_mut(&boxed).unwrap();
                        let style = Arc::make_mut(&mut boxed.style);
                        match below(5) {
                            0 => style.properties.opacity = [0.0, 0.5, 1.0][below(3) as usize],
                            1 => style.stacking.z_index = Some(below(3) as i32 - 1),
                            2 => style.stacking.position = css::PositionKind::Relative,
                            3 => {
                                style.properties.transform = [css::Transform::Translate {
                                    xy: css::Position2D {
                                        x: Default::default(),
                                        y: css::LengthPercentage {
                                            px: below(3) as f32 * 400.0,
                                            fraction: 0.0,
                                        },
                                    },
                                    z: 0.0,
                                }]
                                .into();
                            }
                            _ => {
                                style.stacking.visibility = css::Visibility::Hidden;
                            }
                        }
                    }
                    13 => {
                        let flags = [ListenerFlags::NON_PASSIVE_WHEEL, ListenerFlags::default()];
                        let at = [node(boxed.0), node(2)][below(2) as usize];
                        dom.listeners.insert(at, flags[below(2) as usize]);
                        dom.texts.insert(node(text.0), node(100 + below(blocks)));
                        paths += 1;
                    }
                    14 => {
                        // A line more, which moves what is below it.
                        let leaf = tree.nodes[&boxed].parent.unwrap();
                        inserted += 1;
                        let id = FragmentId(6000 + inserted);
                        let leaf = tree.nodes.get_mut(&leaf).unwrap();
                        let at = leaf.border_box.size.height;
                        leaf.border_box.size.height += 20.0;
                        let size = leaf.border_box.size;
                        leaf.set_ink_overflow(Some(Rect::new(0.0, 0.0, size.width, size.height)));
                        leaf.children = leaf.children.iter().copied().chain([id]).collect();
                        let parent = leaf.id.0;
                        let mut line =
                            fragment(id.0, Box, Some(parent), &[], Rect::new(0.0, at, 90.0, 20.0));
                        line.style = Arc::clone(&tree.nodes[&boxed].style);
                        tree.nodes.insert(id, line);
                    }
                    15 => {
                        let highlight = FragmentId(HIGHLIGHTS + block / 9 * 9 + 2);
                        if let Some(highlight) = tree.nodes.get_mut(&highlight) {
                            highlight.border_box.size.width = below(90) as f32;
                        }
                        let stuck = FragmentId(100 + block / 9 * 9 + 4);
                        if let Some(sticky) = tree.nodes.get_mut(&stuck)
                            && below(3) == 0
                        {
                            let sticky = sticky.sticky.as_mut().unwrap();
                            sticky.insets.top = Some(below(30) as f32);
                        }
                    }
                    _ => {
                        // Groups that move in and out of reach.
                        let group = FragmentId(10_000 + below(blocks / 8));
                        let group = tree.nodes.get_mut(&group).unwrap();
                        if below(2) == 0 {
                            group.border_box.origin.y += below(1200) as f32 - 600.0;
                        } else {
                            let up = below(1200) as f32;
                            let ink = Rect::new(0.0, -up, 400.0, 160.0 + up);
                            group.set_ink_overflow(Some(ink));
                        }
                    }
                }
                // Half of the trees leave it to paint to look at the DOM.
                tree.nodes.event_paths = (seed % 2 == 0).then_some(paths);
                let ahead = BTreeMap::from([(
                    DocumentId::ROOT.node(node(1)),
                    ScrollAhead {
                        generation: 1,
                        now: point(0.0, y),
                        to: point(0.0, y + if below(8) == 0 { 500.0 } else { 0.0 }),
                        moved: None,
                        step: Point::default(),
                        waits: false,
                    },
                )]);
                let prefix = ResourceSeq(step);
                let frame = |cache: &mut ProjectionCache| {
                    cache.scroll_ahead(ahead.clone());
                    build_window_frame_with_overlays(
                        DocumentId::ROOT,
                        &tree,
                        &dom,
                        prefix,
                        1.0,
                        Default::default(),
                        SelectionPaint {
                            focus: Default::default(),
                            caret_visible,
                        },
                        DebugOverlays::NONE,
                        cache,
                    )
                    .unwrap()
                };
                let kept = frame(&mut cache);
                let fresh = frame(&mut ProjectionCache::default());
                let what = format!("seed {seed} step {step} kind {kind}");
                assert_eq!(kept.display_list, fresh.display_list, "{what}");
                assert_eq!(kept.property_trees, fresh.property_trees, "{what}");
                assert_eq!(kept.hit_test.regions, fresh.hit_test.regions, "{what}");
                assert_eq!(
                    (
                        &kept.hit_test.document_spaces,
                        &kept.hit_test.document_clips
                    ),
                    (
                        &fresh.hit_test.document_spaces,
                        &fresh.hit_test.document_clips
                    ),
                );
                assert_eq!(kept.resource_updates, prefix);
                if cache.counts().paint_groups_rebuilt == 0 {
                    repainted += 1;
                } else {
                    built += 1;
                }
                let viewport = vellium_types::render::Viewport {
                    css: Size {
                        width: 400.0,
                        height: 300.0,
                    },
                    device: [400, 300],
                    scale: 1.0,
                    epoch: 1,
                };
                if let Some(previous) = &previous {
                    assert_eq!(
                        crate::frame_damage(previous, viewport, &kept, ResourceSeq(0)),
                        crate::frame_damage(previous, viewport, &fresh, ResourceSeq(0)),
                    );
                }
                previous = Some(crate::CommittedFrame {
                    id: vellium_types::render::FrameId(step),
                    viewport,
                    frame: kept,
                    publication: None,
                    drag_overlay: None,
                    debug: None,
                });
            }
        }
        assert!(repainted > 400, "{repainted} frames kept the last one");
        assert!(built > 200, "{built} frames were built");
    }

    /// A paragraph whose lines are all made again, as with a key press in it.
    /// The log of changes can be too short for them.
    #[test]
    fn a_key_press_in_a_long_paragraph_draws_the_lines_in_reach_again() {
        use css::FragmentKind::{Group, Line, Text, Viewport};
        for lines in [40, 200] {
            let height = lines as f32 * 20.0;
            let ids: Vec<u64> = (0..lines).map(|i| 100 + i).collect();
            let mut root = fragment(
                1,
                Viewport,
                None,
                &[2, 3],
                Rect::new(0.0, 0.0, 400.0, 900.0),
            );
            root.style = Arc::new(css::PaintValues {
                art: css::ArtValues {
                    background_color: css::PaintColor::srgb(1.0, 1.0, 1.0, 1.0),
                    ..Default::default()
                },
                ..Default::default()
            });
            let mut tree = css::FragmentTree {
                root: FragmentId(1),
                ime_area: None,
                caret: None,
                nodes: [
                    (root.id, root),
                    (
                        FragmentId(2),
                        fragment(
                            2,
                            css::FragmentKind::Box,
                            Some(1),
                            &ids,
                            Rect::new(0.0, 0.0, 400.0, height),
                        ),
                    ),
                    (
                        FragmentId(3),
                        fragment(3, Group, Some(1), &[], Rect::default()),
                    ),
                ]
                .into(),
                generation: 0,
                scroll_revision: 0,
            };
            let mut cache = ProjectionCache::default();
            for typed in 0..6 {
                for line in 0..lines {
                    let (id, at) = (100 + line, point(0.0, line as f32 * 20.0));
                    let rect = Rect::new(0.0, at.y, 90.0, 20.0);
                    let mut boxed = fragment(id, Line, Some(2), &[TEXTS + line], rect);
                    boxed.owner = node(2);
                    boxed.set_ink_overflow(Some(Rect::new(0.0, 0.0, 90.0, 20.0)));
                    let mut text = fragment(TEXTS + line, Text, Some(id), &[], rect);
                    text.content = run_of(if line == 3 { 5 + typed } else { 5 }, at);
                    for fragment in [boxed, text] {
                        tree.nodes.remove(&fragment.id);
                        tree.nodes.insert(fragment.id, fragment);
                    }
                }
                let kept = frame(&tree, &mut cache);
                let fresh = frame(&tree, &mut ProjectionCache::default());
                assert_eq!(kept.display_list, fresh.display_list);
                assert_eq!(kept.property_trees, fresh.property_trees);
                assert_eq!(kept.hit_test.regions, fresh.hit_test.regions);
                let built = cache.counts().paint_groups_rebuilt;
                assert_eq!(built, u64::from(typed == 0), "{lines} lines, {typed} typed");
            }
        }
    }

    /// An iframe, a menu, a layout overlay, another scale and another size of
    /// the window each take a frame of their own, and so does the way back.
    #[test]
    fn a_window_that_changes_in_kind_paints_what_a_build_from_nothing_paints() {
        let mut tree = stack(40);
        let mut child = stack(6);
        // Its document comes and goes without it.
        tree.nodes.get_mut(&FragmentId(104)).unwrap().kind = css::FragmentKind::EmbeddedDocument;
        let owner = DocumentId::ROOT.node(node(104));

        let mut cache = ProjectionCache::default();
        let mut repainted = 0;
        for step in 0..84_usize {
            let kind = [
                0, 0, 1, 1, 0, 0, 2, 2, 0, 3, 3, 0, 4, 4, 0, 5, 5, 1, 2, 3, 4,
            ][step % 21];
            for tree in [&mut tree, &mut child] {
                let block = tree.nodes.get_mut(&FragmentId(102)).unwrap();
                block.content = run_of(step % 7 + 1, block.border_box.origin);
            }
            let size = if kind == 5 { 260.0 } else { 300.0 };
            if tree.nodes[&FragmentId(1)].border_box.size.height != size {
                let root = tree.nodes.get_mut(&FragmentId(1)).unwrap();
                root.border_box.size.height = size;
                root.scroll.as_mut().unwrap().scrollport.size.height = size;
            }
            let children = [vellium_types::render::EmbeddedDocument {
                id: DocumentId(2),
                owner,
                fragments: &child,
                mirror: &Elements,
            }];
            let documents = vellium_types::render::WindowDocuments {
                children: if kind == 1 { &children } else { &[] },
                menu: (kind == 2).then_some(vellium_types::render::MenuSnapshot {
                    active: true,
                    id: DocumentId(3),
                    fragments: &child,
                    mirror: &Elements,
                    app_viewport: Rect::new(0.0, 30.0, 400.0, 270.0),
                }),
            };
            let frame = |cache: &mut ProjectionCache| {
                build_window_frame_with_overlays(
                    DocumentId::ROOT,
                    &tree,
                    &Elements,
                    ResourceSeq(step as u64),
                    if kind == 4 { 1.5 } else { 1.0 },
                    documents,
                    SelectionPaint {
                        focus: Default::default(),
                        caret_visible: true,
                    },
                    if kind == 3 {
                        DebugOverlays::LAYOUT_ALL
                    } else {
                        DebugOverlays::NONE
                    },
                    cache,
                )
                .unwrap()
            };
            let (kept, fresh) = (frame(&mut cache), frame(&mut ProjectionCache::default()));
            assert_eq!(kept.display_list, fresh.display_list, "step {step}");
            assert_eq!(kept.property_trees, fresh.property_trees, "step {step}");
            assert_eq!(kept.overlay_items, fresh.overlay_items, "step {step}");
            assert_eq!(
                format!("{:?}", kept.hit_test),
                format!("{:?}", fresh.hit_test),
                "step {step}"
            );
            repainted += usize::from(cache.counts().paint_groups_rebuilt == 0);
        }
        assert!(
            (12..60).contains(&repainted),
            "{repainted} frames kept the last one"
        );
    }

    /// Paint projects a fragment only when it reads it, so the blocks of a
    /// culled group are never projected.
    #[test]
    fn culled_groups_are_never_projected() {
        let mut tree = stack(500);
        scroll_to(&mut tree, 5000.0);
        let mut all = ProjectionCache::default();
        frame(&unbounded(&tree), &mut all);
        assert_eq!(all.counts().fragments_projected, 2 + 500 + 63 + 16);
        let mut culled = ProjectionCache::default();
        frame(&tree, &mut culled);
        // The root, the stack and its 16 groups, the 8 leaves of the 2 that
        // reach the view a scrollport each way, and the blocks of the 7
        // leaves that do.
        assert_eq!(culled.counts().fragments_projected, 2 + 16 + 8 + 7 * 8);
    }

    #[test]
    fn groups_out_of_reach_are_left_out_after_edits_and_scrolls() {
        let mut tree = stack(500);
        let mut cache = ProjectionCache::default();
        // Blocks from a viewport above to a viewport below the screen, and
        // the rest of the groups that reach into that.
        assert_eq!(check_culled(&tree, &mut cache), 32);
        assert_eq!(cache.counts().paint_groups_rebuilt, 1 + 4);
        for (step, y) in [1000.0, 5000.0, 9700.0, 4990.0].into_iter().enumerate() {
            scroll_to(&mut tree, y);
            // An edit in view, and one far from it.
            for block in [100 + (y / 20.0) as u64, 100 + step as u64 * 7] {
                let fragment = tree.nodes.get_mut(&FragmentId(block)).unwrap();
                fragment.border_box.size.width -= 10.0;
            }
            let count = check_culled(&tree, &mut cache);
            assert!((32..=96).contains(&count), "{count}");
            // A block inserted into the leaf in view, then removed.
            let leaf = tree.nodes[&FragmentId(100 + (y / 20.0) as u64)]
                .parent
                .unwrap();
            let mut block = tree.nodes[&FragmentId(100 + (y / 20.0) as u64)].clone();
            block.id = FragmentId(900);
            tree.nodes.insert(block.id, block);
            let group = tree.nodes.get_mut(&leaf).unwrap();
            group.children = group
                .children
                .iter()
                .copied()
                .chain([FragmentId(900)])
                .collect();
            check_culled(&tree, &mut cache);
            let group = tree.nodes.get_mut(&leaf).unwrap();
            group.children = group
                .children
                .iter()
                .copied()
                .filter(|&id| id != FragmentId(900))
                .collect();
            tree.nodes.remove(&FragmentId(900));
            check_culled(&tree, &mut cache);
        }
    }

    #[test]
    fn a_scroll_through_a_page_keeps_no_input_of_all_it_passed() {
        let mut tree = stack(500);
        let mut cache = ProjectionCache::default();
        frame(&unbounded(&tree), &mut cache);
        let all = cache.kept_inputs();
        let mut cache = ProjectionCache::default();
        let mut most = 0;
        for y in (0..9700).step_by(100).chain((0..9700).rev().step_by(700)) {
            scroll_to(&mut tree, y as f32);
            check_culled(&tree, &mut cache);
            most = most.max(cache.kept_inputs());
        }
        assert!(most < all / 2, "{most} of {all}");
    }

    #[test]
    fn a_scroll_keeps_a_culled_frame_until_half_a_viewport() {
        let mut tree = stack(500);
        scroll_to(&mut tree, 2000.0);
        let built = frame(&tree, &mut ProjectionCache::default());
        let frames = |tree: &css::FragmentTree| {
            let tree = tree.clone();
            move |_: DocumentId, id: FragmentId| tree.nodes.get(&id)?.scroll.as_deref().copied()
        };
        for (y, kept) in [
            (2100.0, true),
            (1850.0, true),
            (2151.0, false),
            (1849.0, false),
        ] {
            scroll_to(&mut tree, y);
            let mut trees = built.property_trees.clone();
            assert!(trees.sync_scrolls(frames(&tree)), "{y}");
            assert_eq!(trees.covers_travel(&Default::default()), kept, "{y}");
        }
        // Nothing culled, nothing to keep within.
        let short = stack(20);
        let built = frame(&short, &mut ProjectionCache::default());
        let mut far = short.clone();
        scroll_to(&mut far, 5000.0);
        let mut trees = built.property_trees.clone();
        assert!(trees.sync_scrolls(frames(&far)));
        assert!(trees.covers_travel(&Default::default()));
    }

    /// A build culls around where the compositor shows the scroller next,
    /// with the document's own scrolling since then added, and never further
    /// than a few scrollports from where it shows now.
    #[test]
    fn a_build_culls_around_where_the_compositor_shows_next() {
        let owner = DocumentId::ROOT.node(node(1));
        let covers = |tree: &css::FragmentTree, ahead: crate::ScrollAhead| {
            let mut cache = ProjectionCache::default();
            cache.scroll_ahead(std::collections::BTreeMap::from([(owner, ahead)]));
            frame(tree, &mut cache).property_trees.scrolls[1]
                .covers
                .unwrap()
        };
        let ahead = |generation, now: f32, to: f32| crate::ScrollAhead {
            generation,
            now: Point { x: 0.0, y: now },
            to: Point { x: 0.0, y: to },
            moved: Some(Point::default()),
            step: Point::default(),
            waits: false,
        };
        let mut tree = stack(500);
        // A scrollport of 400 by 300 each way.
        assert_eq!(
            covers(&tree, ahead(1, 4000.0, 4000.0)),
            Rect::new(-400.0, 3700.0, 800.0, 600.0)
        );
        assert_eq!(
            covers(&tree, ahead(1, 4000.0, 4200.0)),
            Rect::new(-400.0, 3700.0, 800.0, 800.0)
        );
        // The document scrolled itself by 100 since the compositor looked.
        let frame = tree
            .nodes
            .get_mut(&FragmentId(1))
            .unwrap()
            .scroll
            .as_mut()
            .unwrap();
        frame.offset.y = 100.0;
        frame.moved.y = 100.0;
        assert_eq!(covers(&tree, ahead(1, 4000.0, 4000.0)).origin.y, 3800.0);
        // An older offset of the compositor's counts for nothing.
        assert_eq!(covers(&tree, ahead(0, 4000.0, 4000.0)).origin.y, -200.0);
        // A glide across the document is covered from where it is now.
        assert_eq!(
            covers(&tree, ahead(1, 4000.0, 9700.0)),
            Rect::new(-400.0, 3800.0, 800.0, 600.0)
        );
    }

    /// A moving view is covered where it will be when the build is shown:
    /// half a scrollport behind and the way there plus a scrollport ahead,
    /// six scrollports in all at most, and always the view itself.
    #[test]
    fn a_build_covers_ahead_of_a_moving_view() {
        let owner = DocumentId::ROOT.node(node(1));
        let tree = stack(500);
        let covers = |step: f32| {
            let mut cache = ProjectionCache::default();
            cache.scroll_ahead(std::collections::BTreeMap::from([(
                owner,
                crate::ScrollAhead {
                    generation: 1,
                    now: Point { x: 0.0, y: 4000.0 },
                    to: Point { x: 0.0, y: 4000.0 },
                    moved: Some(Point::default()),
                    step: Point { x: 0.0, y: step },
                    waits: false,
                },
            )]));
            let covers = frame(&tree, &mut cache).property_trees.scrolls[1]
                .covers
                .unwrap();
            (covers.origin.y, covers.max_y())
        };
        // A scrollport 300 high, and builds shown two frames on.
        assert_eq!(covers(0.0), (3700.0, 4300.0));
        assert_eq!(covers(100.0), (3850.0, 4500.0));
        assert_eq!(covers(-100.0), (3500.0, 4150.0));
        assert_eq!(covers(1000.0), (3850.0, 5650.0));
        // A list stays while where the view is and where it is a frame on are
        // half a scrollport inside what it covers.
        let mut cache = ProjectionCache::default();
        let mut moving = tree.clone();
        scroll_to(&mut moving, 4000.0);
        let built = frame(&moving, &mut cache);
        let stays = |now: f32, step: f32| {
            built
                .property_trees
                .covers_travel(&std::collections::BTreeMap::from([(
                    owner,
                    crate::ScrollAhead {
                        generation: 1,
                        now: Point { x: 0.0, y: now },
                        to: Point { x: 0.0, y: now },
                        moved: Some(Point::default()),
                        step: Point { x: 0.0, y: step },
                        waits: false,
                    },
                )]))
        };
        assert!(stays(4100.0, 0.0));
        assert!(stays(4100.0, 50.0));
        assert!(!stays(4100.0, 100.0));
    }

    /// A box with hidden overflow and an auto height scrolls nothing, and a
    /// box that clips has no scroll node at all, so the groups inside either
    /// cull against the scroller around them.
    #[test]
    fn groups_in_a_wrapper_that_shows_all_its_content_cull_against_the_scroller() {
        for hidden in [true, false] {
            let mut tree = stack(500);
            let all = Rect::new(0.0, 0.0, 400.0, 500.0 * 20.0);
            tree.nodes.get_mut(&FragmentId(2)).unwrap().scroll =
                Some(std::boxed::Box::new(css::ScrollFrame {
                    owner: node(2),
                    offset: Point::default(),
                    generation: 0,
                    moved: Point::default(),
                    scrollport: all,
                    content: all,
                    pixel: [0.0; 2],
                    gutter: Default::default(),
                    scroll_x: hidden,
                    scroll_y: hidden,
                    clip_x: true,
                    clip_y: true,
                }));
            scroll_to(&mut tree, 5000.0);
            let kept = check_culled(&tree, &mut ProjectionCache::default());
            assert!((32..=96).contains(&kept), "hidden {hidden}: {kept}");
        }
    }

    /// A frame shown at an offset its list does not cover tells which points
    /// its hit regions leave out.
    #[test]
    fn a_snapshot_shown_past_its_list_tells_where_its_regions_end() {
        let tree = stack(500);
        let snapshot = |frame: crate::Frame| {
            crate::HitSnapshot::new(&crate::CommittedFrame {
                id: vellium_types::render::FrameId(1),
                frame,
                viewport: vellium_types::render::Viewport {
                    css: Size {
                        width: 400.,
                        height: 300.,
                    },
                    device: [400, 300],
                    scale: 1.,
                    epoch: 0,
                },
                drag_overlay: None,
                debug: None,
                publication: None,
            })
        };
        let built = frame(&tree, &mut ProjectionCache::default());
        let at = snapshot(built.clone());
        assert!((0..300).all(|y| at.covers(point(10.0, y as f32))));
        // The regions reach 600px down, 150px into the view at 450.
        let mut shown = built;
        shown.property_trees.scrolls[1].initial_offset.y = 450.0;
        let mut past = snapshot(shown);
        assert!(past.covers(point(10.0, 149.0)));
        assert!(!past.covers(point(10.0, 150.0)));
        assert!(!past.covers(point(399.0, 299.0)));
        // Input past them still lies inside the scroller.
        let owner = past.scrolls[1].owner;
        let (chain, listeners) = past.gap_scroller(point(10.0, 150.0)).unwrap();
        assert_eq!((&*chain, listeners), (&[owner][..], Default::default()));
        assert_eq!(past.gap_scroller(point(10.0, 149.0)), None);
        // A listener on the path of the scroller's own region counts,
        // though other regions of its document do not have it.
        let wheel = vellium_types::journal::ListenerFlags::NON_PASSIVE_WHEEL;
        let mut regions = past.regions.regions.to_vec();
        let mut own = regions[0].clone();
        own.target = owner.node;
        own.listeners = wheel;
        regions.insert(0, own);
        past.regions.regions = regions.into();
        assert_eq!(past.gap_scroller(point(10.0, 150.0)).unwrap().1, wheel);
        assert_eq!(
            crate::hit_test(&past, point(10.0, 100.0)).map(|hit| hit.target),
            Some(node(100 + 550 / 20))
        );
    }

    /// Groups move with the nearest scroller, and only a scroller's view
    /// leaves them out. A 2D scale and translation above them maps that
    /// view. Any other transform or a sticky box can bring them anywhere.
    #[test]
    fn groups_cull_only_against_the_scroller_they_move_with() {
        let paint = |tree: &css::FragmentTree| {
            let culled = frame(tree, &mut ProjectionCache::default()).display_list;
            let full = frame(&unbounded(tree), &mut ProjectionCache::default()).display_list;
            (culled, full)
        };
        let transformed = |matrix| {
            let mut tree = stack(500);
            scroll_to(&mut tree, 5000.0);
            Arc::make_mut(&mut tree.nodes.get_mut(&FragmentId(2)).unwrap().style)
                .properties
                .transform = std::boxed::Box::new([css::Transform::Matrix(matrix)]);
            tree
        };
        let (sin, cos) = 0.1f32.sin_cos();
        let mut rotated = crate::properties::IDENTITY;
        rotated[0][..2].copy_from_slice(&[cos, sin]);
        rotated[1][..2].copy_from_slice(&[-sin, cos]);
        let (culled, full) = paint(&transformed(rotated));
        assert_eq!(culled, full);
        // A transform that stays flat culls against what it shows on screen,
        // as a 2D scale or a rotation about the y axis with no perspective.
        let mut scaled = crate::properties::translation(5.0, -2000.0, 0.0);
        scaled[1][1] = 2.0;
        let (sin, cos) = 0.5f32.sin_cos();
        let mut turned = crate::properties::translation(5.0, -2000.0, 0.0);
        turned[0][0] = cos;
        turned[0][2] = -sin;
        turned[2][0] = sin;
        turned[2][2] = cos;
        for matrix in [scaled, turned] {
            let tree = transformed(matrix);
            let built = frame(&tree, &mut ProjectionCache::default());
            let full = frame(&unbounded(&tree), &mut ProjectionCache::default()).display_list;
            assert!(built.display_list.len() < full.len() / 4);
            let world = crate::world_transforms(&built.property_trees);
            let screen = Rect::new(0.0, 0.0, 400.0, 300.0);
            let mut kept = built.display_list.iter().peekable();
            let mut shown = 0;
            for item in full.iter() {
                let on_screen =
                    crate::project_bounds(item.bounds, world[item.properties.transform.0 as usize])
                        .is_some_and(|bounds| bounds.intersection(&screen).is_some());
                if kept.peek().is_some_and(|kept| **kept == *item) {
                    kept.next();
                    shown += usize::from(on_screen);
                } else {
                    assert!(!on_screen, "{item:?}");
                }
            }
            assert!(kept.next().is_none(), "an item a full paint lacks");
            assert!(shown > 1, "{shown}");
        }
        let mut sticky = stack(500);
        sticky.nodes.get_mut(&FragmentId(2)).unwrap().sticky =
            Some(Box::new(css::StickyConstraints {
                scroll_owner: node(1),
                containing_rect: Rect::new(0.0, 0.0, 400.0, 10_000.0),
                insets: css::Edges {
                    top: Some(0.0),
                    ..Default::default()
                },
            }));
        let (culled, full) = paint(&sticky);
        assert_eq!(culled, full);

        // The stack scrolls in a box of its own, under a root that does not
        // move.
        let mut nested = stack(500);
        let root = nested.nodes.get_mut(&FragmentId(1)).unwrap();
        root.scroll.as_mut().unwrap().content = Rect::new(0.0, 0.0, 400.0, 300.0);
        let inner = nested.nodes.get_mut(&FragmentId(2)).unwrap();
        inner.border_box = Rect::new(0.0, 0.0, 400.0, 300.0);
        inner.scroll = Some(std::boxed::Box::new(css::ScrollFrame {
            owner: node(2),
            offset: Point { x: 0.0, y: 5000.0 },
            generation: 1,
            moved: Point::default(),
            scrollport: Rect::new(0.0, 0.0, 400.0, 300.0),
            content: Rect::new(0.0, 0.0, 400.0, 10_000.0),
            pixel: [0.0; 2],
            gutter: Default::default(),
            scroll_x: false,
            scroll_y: true,
            clip_x: true,
            clip_y: true,
        }));
        let (culled, full) = paint(&nested);
        assert!(culled.len() < full.len() / 4, "{}", culled.len());
        let view = Rect::new(0.0, 5000.0, 400.0, 300.0);
        let mut kept = culled.iter().peekable();
        let mut shown = 0;
        for item in full.iter() {
            if kept.peek().is_some_and(|kept| **kept == *item) {
                kept.next();
                shown += usize::from(item.bounds.intersection(&view).is_some());
            } else {
                assert!(item.bounds.intersection(&view).is_none(), "{item:?}");
            }
        }
        assert!(kept.next().is_none(), "an item a full paint lacks");
        assert_eq!(shown, 15);
    }

    #[test]
    fn hit_tests_never_miss_a_culled_group_in_view() {
        let mut tree = stack(500);
        let target = Some(node(100 + 9005 / 20));
        let frames = |tree: &css::FragmentTree| {
            let tree = tree.clone();
            move |_: DocumentId, id: FragmentId| tree.nodes.get(&id)?.scroll.as_deref().copied()
        };
        // The tree that queries hit is not culled, so it follows a scroll to
        // a block that the painted frame left out.
        let (hits, mut properties) = build_hit_test(&tree, &Elements, 1.0).unwrap();
        let painted = frame(&tree, &mut ProjectionCache::default());
        scroll_to(&mut tree, 9000.0);
        assert!(properties.sync_scrolls(frames(&tree)));
        assert_eq!(hit_test_tree(&hits, &properties, point(10.0, 5.0)), target);
        // The painted frame cannot follow it, so it is built again and hits.
        let mut trees = painted.property_trees.clone();
        assert!(trees.sync_scrolls(frames(&tree)));
        assert!(!trees.covers_travel(&Default::default()));
        let painted = frame(&tree, &mut ProjectionCache::default());
        assert_eq!(
            hit_test_tree(&painted.hit_test, &painted.property_trees, point(10.0, 5.0)),
            target
        );
    }
}

#[test]
fn a_spread_leaves_square_corners_square_and_grows_small_radii_less() {
    let shape = |radius| {
        let radius = Size {
            width: radius,
            height: radius,
        };
        RoundedRect::new(Rect::new(0.0, 0.0, 40.0, 40.0), [radius; 4])
    };
    let radius = |of: f32, spread| shape(of).spread(spread).radii[0].width;
    assert_eq!(
        shape(0.0).spread(8.0).rect,
        Rect::new(-8.0, -8.0, 56.0, 56.0)
    );
    assert_eq!([radius(0.0, 8.0), radius(12.0, 8.0)], [0.0, 20.0]);
    assert!((radius(2.0, 8.0) - 6.628).abs() < 0.001);
    assert_eq!([radius(12.0, -5.0), radius(3.0, -5.0)], [7.0, 0.0]);
}
