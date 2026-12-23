// SPDX-License-Identifier: MIT
//! Transformed boxes make the boxes around them scroll to where they show. The
//! sizes are the ones Chromium gives.
use std::time::Duration;

use vellium_assets::Pack;
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId,
    engine::{DocumentEngine, FrameInput, Query, QueryValue},
    fragment::AnimatedValue,
    render::resource_channel,
};

use super::{BODY, Fixture, editor::Edits, query_tests::input};

/// The scroll size and then the client size of an element.
pub(super) fn sizes(
    engine: &mut StaticDocument<'_>,
    frame: &FrameInput<'_>,
    node: u32,
) -> [i32; 4] {
    let query = Query::BoxMetrics(NodeId::from_raw(node));
    let QueryValue::BoxMetrics(found) = engine.query(frame, query).unwrap() else {
        panic!("box metrics")
    };
    [
        found.scroll_width,
        found.scroll_height,
        found.client_width,
        found.client_height,
    ]
}

/// A page with boxes in each other, the first one 100 by 60 pixels with
/// `overflow: auto`. Returns the boxes.
pub(super) fn page<'a>(
    pack: &'a Pack,
    edits: &mut Edits,
    styles: &[&str],
) -> (StaticDocument<'a>, Vec<u32>) {
    let (send, _) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(pack, url, send).unwrap();
    let mut parent = BODY;
    let nodes = styles
        .iter()
        .enumerate()
        .map(|(depth, style)| {
            let sized = if depth == 0 {
                "overflow: auto; width: 100px; height: 60px"
            } else {
                "flex: none; width: 40px; height: 40px"
            };
            let style = format!("{sized}; {style}");
            parent = edits.element(parent, "div", &[("style", &style)]);
            parent
        })
        .collect();
    edits.flush(&mut [&mut engine]);
    (engine, nodes)
}

pub(super) const CSS: &str = "body { margin: 0 }";

#[test]
fn boxes_scroll_to_where_transformed_ones_show() {
    let cases: &[(&[&str], [i32; 4])] = &[
        (&["", "transform: scale(3)"], [85, 80, 85, 60]),
        (
            &["padding: 10px", "transform: scale(3)"],
            [105, 90, 105, 80],
        ),
        (&["", "scale: 3"], [85, 80, 85, 60]),
        (
            &["", "transform: translate(90px, 70px)"],
            [130, 110, 85, 45],
        ),
        (&["", "translate: 80px 0"], [120, 45, 100, 45]),
        (&["", "transform: translateY(-30px)"], [100, 60, 100, 60]),
        // Less than half a pixel does not make a box scroll.
        (
            &["", "transform: translate(60.4px, 20.4px)"],
            [100, 60, 100, 60],
        ),
        // Out of reach, though the padding stays where the box is laid out.
        (
            &[
                "padding: 10px",
                "width: 200px; height: 150px; transform: translate(-500px, -500px)",
            ],
            [220, 170, 105, 65],
        ),
        (
            &[
                "",
                "position: relative; top: 80px; transform: translateY(-80px)",
            ],
            [100, 60, 100, 60],
        ),
        (
            &[
                "",
                "position: relative; left: -30px; width: 200px; transform: scale(.9)",
            ],
            [200, 45, 100, 45],
        ),
        // What is in a box shows through its transform too.
        (&["", "", "transform: scale(3)"], [85, 80, 85, 60]),
        (
            &[
                "",
                "transform: scale(2); transform-origin: 0 0",
                "width: 90px; height: 90px",
            ],
            [180, 180, 85, 45],
        ),
        (
            &[
                "",
                "overflow: hidden; transform: scale(2); transform-origin: 0 0",
                "width: 90px; height: 90px",
            ],
            [85, 80, 85, 60],
        ),
        (
            &[
                "",
                "contain: layout; transform: scale(2); transform-origin: 0 0",
                "width: 90px; height: 90px",
            ],
            [85, 80, 85, 60],
        ),
        (
            &[
                "",
                "transform: rotate(45deg); transform-origin: 0 0",
                "transform: rotate(-45deg) translate(50px, 50px)",
            ],
            [90, 118, 85, 45],
        ),
        (
            &[
                "",
                "transform: translate(0)",
                "position: fixed; top: 90px; left: 30px; transform: translateX(90px)",
            ],
            [160, 130, 85, 45],
        ),
        (
            &[
                "position: relative",
                "position: absolute; top: 50%; transform: translateY(-50%)",
            ],
            [100, 60, 100, 60],
        ),
        (
            &["display: flex; padding: 5px", "transform: scale(3)"],
            [95, 85, 95, 70],
        ),
        (
            &[
                "display: grid; padding: 5px",
                "transform: translate(80px, 50px)",
            ],
            [125, 95, 95, 55],
        ),
        (&["", "float: left; transform: scale(3)"], [85, 80, 85, 60]),
        (
            &["direction: rtl", "transform: scale(4)"],
            [100, 100, 85, 45],
        ),
        (
            &["direction: rtl", "transform: translateX(90px)"],
            [100, 60, 100, 60],
        ),
        // The sizes are rounded, not the edges.
        (
            &[
                "direction: rtl; width: 100.25px",
                "width: 100.25px; transform: translateX(-0.375px)",
            ],
            [101, 45, 100, 45],
        ),
        (
            &[
                "direction: rtl; width: 100.5px",
                "width: 100.5px; transform: translateX(-0.625px)",
            ],
            [101, 60, 101, 60],
        ),
        (
            &[
                "display: flex; flex-direction: column-reverse",
                "height: 60px; transform: translateY(-0.4px)",
            ],
            [100, 60, 100, 60],
        ),
        // Chromium divides by the depth behind the viewer as well.
        (
            &[
                "",
                "transform: perspective(100px) translateZ(150px) scale(3)",
            ],
            [140, 140, 85, 45],
        ),
        (
            &[
                "",
                "transform: perspective(100px) translateY(50px) translateZ(100px)",
            ],
            [85, 70, 85, 60],
        ),
    ];
    let pack = Fixture::new(CSS).pack();
    for (styles, expected) in cases {
        let (mut engine, nodes) = page(&pack, &mut Edits::new(), styles);
        let found = sizes(&mut engine, &input(), nodes[0]);
        assert_eq!(found, *expected, "{styles:?}");
    }
}

#[test]
fn a_new_transform_changes_what_the_boxes_around_it_scroll() {
    let pack = Fixture::new(CSS).pack();
    let mut edits = Edits::new();
    let (mut engine, nodes) = page(&pack, &mut edits, &["", "", ""]);
    let steps = [
        ("translateY(100px)", [85, 140, 85, 60]),
        ("translate(90px, 100px)", [130, 140, 85, 45]),
        // The scrollbar that is no longer needed goes.
        ("translateX(90px)", [130, 45, 100, 45]),
        ("none", [100, 60, 100, 60]),
        ("translate(80px, 40px)", [120, 80, 85, 45]),
        // Each scrollbar covers what the other one is for, so both stay.
        ("translate(50px, 10px)", [90, 50, 85, 45]),
        ("none", [100, 60, 100, 60]),
    ];
    for (transform, expected) in steps {
        edits.inline_style(nodes[2], "transform", transform);
        edits.flush(&mut [&mut engine]);
        let found = sizes(&mut engine, &input(), nodes[0]);
        assert_eq!(found, expected, "{transform}");
    }
}

#[test]
fn two_scrollbars_that_only_cover_each_other_stay_until_a_layout() {
    let pack = Fixture::new(CSS).pack();
    let mut edits = Edits::new();
    let (mut engine, nodes) = page(&pack, &mut edits, &["", "", ""]);
    for (node, property, value, expected) in [
        (2, "transform", "translate(80px, 40px)", [120, 80, 85, 45]),
        (2, "transform", "translate(50px, 10px)", [90, 50, 85, 45]),
        (1, "padding-right", "1px", [100, 60, 100, 60]),
    ] {
        edits.inline_style(nodes[node], property, value);
        edits.flush(&mut [&mut engine]);
        let found = sizes(&mut engine, &input(), nodes[0]);
        assert_eq!(found, expected, "{property}: {value}");
    }
}

/// Beside the horizontal scrollbar the content is too tall, but it no longer
/// needs that one.
#[test]
fn a_scrollbar_does_not_give_way_to_one_that_only_it_needs() {
    let pack = Fixture::new(CSS).pack();
    for (direction, from, wide, to, expected) in [
        ("ltr", "90px, 0", true, "0, 10px", [100, 60, 100, 60]),
        ("ltr", "0, 90px", false, "55px, 0", [100, 60, 100, 60]),
        ("ltr", "90px, 0", true, "0, 30px", [85, 70, 85, 60]),
        ("rtl", "-90px, 0", true, "0, 10px", [100, 60, 100, 60]),
        ("rtl", "0, 90px", false, "-55px, 0", [100, 60, 100, 60]),
    ] {
        let mut edits = Edits::new();
        let direction = format!("direction: {direction}");
        let moved = format!("transform: translate({from})");
        let (mut engine, nodes) = page(&pack, &mut edits, &[&direction, &moved]);
        let before = if wide {
            [130, 45, 100, 45]
        } else {
            [85, 130, 85, 60]
        };
        assert_eq!(sizes(&mut engine, &input(), nodes[0]), before);
        edits.inline_style(nodes[1], "transform", &format!("translate({to})"));
        edits.flush(&mut [&mut engine]);
        let found = sizes(&mut engine, &input(), nodes[0]);
        assert_eq!(found, expected, "{direction}, {from} to {to}");
    }
}

/// The box is narrower beside the scrollbar and then ends in the window, as it
/// is turned on its side.
#[test]
fn the_root_is_as_wide_as_the_page_beside_a_scrollbar_with_nothing_to_scroll() {
    let pack = Fixture::new(CSS).pack();
    let (send, _) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    edits.element(BODY, "div", &[("style", "height: 106px")]);
    let turned = "height: 112px; transform: rotate(90deg)";
    let turned = edits.element(BODY, "div", &[("style", turned)]);
    edits.flush(&mut [&mut engine]);
    let found = [super::HTML, turned].map(|node| sizes(&mut engine, &input(), node));
    assert_eq!(found, [[625, 480, 625, 480], [625, 112, 625, 112]]);
}

#[test]
fn an_animated_transform_changes_the_scroll_size_without_a_layout_of_the_page() {
    let pack = Fixture::new(
        "body { margin: 0 } #box { width: 100px; height: 60px; overflow: auto }
         #box > div { height: 1px } .moving { animation: move 1s linear }
         @keyframes move { to { transform: translate(200px, 3000px) } }",
    )
    .pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let around = edits.element(BODY, "div", &[("id", "box")]);
    let rows: Vec<_> = (0..2000)
        .map(|_| edits.element(around, "div", &[]))
        .collect();
    let moving = NodeId::from_raw(rows[1000]);
    edits.attribute(rows[1000], "class", "moving");
    edits.flush(&mut [&mut engine]);
    let mut frame = input();
    let start = frame.tick.vsync;
    engine.set_time_origin(start);
    for (ms, expected) in [
        (0, [85, 2000, 85, 60]),
        (250, [135, 2000, 85, 45]),
        (500, [185, 2501, 85, 45]),
        (900, [265, 3701, 85, 45]),
    ] {
        frame.tick.vsync = start + Duration::from_millis(ms);
        assert_eq!(sizes(&mut engine, &frame, around), expected, "at {ms} ms");
    }
    // The compositor runs it, and the document still follows it.
    let (tree, _) = engine.snapshot();
    let animations = tree
        .nodes
        .values()
        .filter(|fragment| fragment.owner == moving)
        .flat_map(|fragment| fragment.style.properties.animations.iter());
    assert!(
        animations
            .flat_map(|animation| animation.keyframes.iter())
            .any(|frame| matches!(frame.value, AnimatedValue::Transform(_)))
    );
    let counts = engine.layout_counts();
    assert!(counts.layouts_recomputed <= 2, "{counts}");
    assert!(counts.boxes_visited < 100, "{counts}");
    frame.tick.vsync = start + Duration::from_millis(1000);
    assert_eq!(sizes(&mut engine, &frame, around), [85, 2000, 85, 60]);
}
