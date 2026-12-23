// SPDX-License-Identifier: MIT
//! Which boxes pass their depth on to the boxes in them. Every expected width
//! is that of Chromium's pixels.

use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Point, Rect,
    engine::{DocumentEngine, Query, QueryValue},
    fragment::FragmentContent,
    render::resource_channel,
};

use super::{BODY, Fixture};

const DEEP: &str = "transform-style: preserve-3d;";

/// Where the innermost of some nested boxes shows, by the engine's rects, by
/// paint, by hit tests and for assistive technology, and the scale of its text. The boxes are given by
/// their styles, and the ones for a `span` start with it.
fn shown(styles: &[String]) -> (Rect, f32) {
    let mut fixture = Fixture::new("body { margin: 0; font: 16px monospace }");
    let node = styles.iter().fold(BODY, |parent, style| {
        let (tag, style) = style
            .strip_prefix("span ")
            .map_or(("div", &**style), |style| ("span", style));
        let role = [("role", "group"), ("aria-label", style)];
        fixture.element(parent, tag, &[&[("style", style)][..], &role].concat())
    });
    let text = fixture.text(node, "Text");
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();
    let node = NodeId::from_raw(node);
    let QueryValue::Rects(rects) = engine
        .query(&super::query_tests::input(), Query::ClientRects(node))
        .unwrap()
    else {
        panic!("expected client rects");
    };
    let [rect] = rects[..] else {
        panic!("{styles:?}: {rects:?}");
    };

    let (tree, mirror) = engine.snapshot();
    let (hits, trees) = vellium_paint::build_hit_test(tree, mirror, 1.0).unwrap();
    let region = hits
        .regions
        .iter()
        .find(|region| region.target == node)
        .expect("a region of the box");
    let world = vellium_paint::world_transforms(&trees)[region.props.transform.0 as usize];
    let painted = vellium_paint::project_bounds(region.shape.rect, world).expect("bounds");
    let sides = |rect: Rect| [rect.origin.x, rect.origin.y, rect.max_x(), rect.max_y()];
    let same = sides(rect)
        .iter()
        .zip(sides(painted))
        .all(|(a, b)| (a - b).abs() < 0.01);
    assert!(same, "{styles:?}: measured {rect:?}, painted {painted:?}");
    let y = rect.origin.y + rect.size.height / 2.0;
    for (x, inside) in [
        (rect.origin.x - 1.0, false),
        (rect.origin.x + 1.0, true),
        (rect.max_x() - 1.0, true),
        (rect.max_x() + 1.0, false),
    ] {
        let hit = vellium_paint::hit_test_tree_all(&hits, &trees, Point { x, y });
        assert_eq!(hit.contains(&node), inside, "{styles:?}: {x} in {rect:?}");
    }

    let mut client = super::accessibility::Client::new();
    client.update(&mut engine);
    let nodes = super::accessibility::list(client.tree().unwrap());
    let spoken = nodes
        .iter()
        .rev()
        .find_map(|(_, node, bounds)| node.label().and(*bounds))
        .expect("a node of the box");
    let spoken = [spoken.x0, spoken.y0, spoken.x1, spoken.y1];
    let same = sides(rect)
        .iter()
        .zip(spoken)
        .all(|(a, b)| (f64::from(*a) - b).abs() < 0.01);
    assert!(same, "{styles:?}: measured {rect:?}, spoken {spoken:?}");

    let (tree, _) = engine.snapshot();
    let scale = tree.nodes.values().find_map(|fragment| {
        let FragmentContent::Text(runs) = &fragment.content else {
            return None;
        };
        (fragment.owner == NodeId::from_raw(text)).then(|| runs[0].scale)
    });
    (rect, scale.expect("a run"))
}

#[test]
fn a_box_keeps_its_depth_only_right_in_a_box_that_preserves_it() {
    let outer = |style: &str| {
        format!(
            "position: absolute; left: 40px; top: 40px; width: 200px; height: 100px;
             transform: rotateY(60deg); {style}"
        )
    };
    let inner =
        |style: &str| format!("width: 200px; height: 100px; transform: rotateY(-60deg); {style}");
    let check = |styles: &[String], deep: bool| {
        let (rect, scale) = shown(styles);
        let width = if deep { 200.0 } else { 50.0 };
        // A perspective never makes the bitmaps smaller.
        let whole = deep || styles.iter().any(|style| style.contains("perspective"));
        let expected = if whole { 1.0 } else { 0.5 };
        assert!(
            (rect.size.width - width).abs() < 0.01,
            "{styles:?}: {rect:?}"
        );
        assert!((scale - expected).abs() < 0.001, "{styles:?}: {scale}");
    };
    check(&[outer(""), inner("")], false);
    check(&[outer(DEEP), inner("")], true);
    // What the outer box has besides `preserve-3d`.
    for (style, deep) in [
        ("overflow: hidden", false),
        ("overflow: clip", false),
        ("overflow-x: clip", false),
        ("overflow: auto", false),
        ("opacity: 0.9", false),
        ("will-change: opacity", false),
        ("filter: blur(0px)", false),
        ("will-change: filter", false),
        ("backdrop-filter: blur(1px)", false),
        ("will-change: backdrop-filter", false),
        ("clip-path: inset(0)", false),
        ("clip: rect(0, 200px, 100px, 0)", false),
        ("isolation: isolate", false),
        ("mix-blend-mode: multiply", false),
        ("contain: layout", true),
        ("contain: size", true),
        ("will-change: transform", true),
        ("will-change: mix-blend-mode", true),
        ("will-change: isolation", true),
        ("will-change: clip-path", true),
        ("z-index: 1", true),
        ("display: flex", true),
        ("display: table", true),
    ] {
        check(&[outer(&format!("{DEEP} {style}")), inner("")], deep);
    }
    // A box between the two.
    for (style, deep) in [
        ("", false),
        (DEEP, true),
        ("transform-style: preserve-3d; opacity: 0.9", false),
        ("display: contents", true),
        ("position: relative", false),
        ("position: absolute; width: 200px; height: 100px", false),
        ("transform: translate(0)", false),
        ("display: flex", false),
        ("display: inline-block", false),
        ("float: left", false),
        ("perspective: 100000px", false),
        ("span ", false),
        ("span position: relative", false),
        ("span transform-style: preserve-3d", false),
    ] {
        let styles = |inner| [outer(DEEP), style.into(), inner];
        check(&styles(inner("display: inline-block")), deep);
        // Its containing block is the outer box unless the middle one is.
        check(&styles(inner("position: absolute; left: 0; top: 0")), deep);
    }
    check(&[outer(DEEP), inner("display: inline-block")], true);
    check(&[outer(DEEP), inner("display: table-cell")], true);
}

#[test]
fn a_perspective_reaches_only_the_boxes_right_in_it() {
    let outer = "position: absolute; left: 100px; top: 100px; width: 50px; height: 50px;
                 perspective: 100px;";
    let inner = "width: 50px; height: 50px; transform: translateZ(50px);";
    for (between, width) in [
        (None, 100.0),
        (Some("display: contents"), 100.0),
        (Some(DEEP), 100.0),
        (Some(""), 50.0),
        (Some("transform: translate(0)"), 50.0),
        (Some("opacity: 0.9"), 50.0),
    ] {
        for position in ["", "position: absolute; left: 0; top: 0"] {
            let styles: Vec<String> = [Some(outer), between]
                .into_iter()
                .flatten()
                .map(Into::into)
                .chain([format!("{inner} {position}")])
                .collect();
            let (rect, _) = shown(&styles);
            let start = 125.0 - width / 2.0;
            let expected = Rect::new(start, start, width, width);
            assert_eq!(rect, expected, "{between:?} {position}");
        }
    }
}
