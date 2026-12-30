// SPDX-License-Identifier: MIT
//! What component libraries rely on, each found by comparing one of them with
//! Chromium in tests/compat. The numbers are Chromium's.
use std::{sync::mpsc, time::Duration};

use vellium_assets::Pack;
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Rect,
    engine::{DocumentEngine, FrameInput, Query, QueryValue, ResizeBox},
    render::{ResourceMessage, resource_channel},
};

use super::{BODY, Fixture, editor::Edits, query_tests::input};

fn open(pack: &Pack) -> (StaticDocument<'_>, mpsc::Receiver<ResourceMessage>) {
    let (send, updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    (StaticDocument::from_pack(pack, url, send).unwrap(), updates)
}

fn at(ms: u64) -> FrameInput<'static> {
    let mut frame = input();
    frame.tick.vsync += Duration::from_millis(ms);
    frame
}

fn rect(engine: &mut StaticDocument<'_>, frame: &FrameInput<'_>, node: u32) -> Rect {
    let query = Query::BoundingRect(NodeId::from_raw(node));
    let QueryValue::Rect(rect) = engine.query(frame, query).unwrap() else {
        panic!("a rect")
    };
    rect
}

fn style(
    engine: &mut StaticDocument<'_>,
    frame: &FrameInput<'_>,
    node: u32,
    property: &str,
) -> String {
    let query = Query::ComputedStyle {
        node: NodeId::from_raw(node),
        pseudo: None,
        property,
    };
    let QueryValue::String(value) = engine.query(frame, query).unwrap() else {
        panic!("a style")
    };
    value
}

/// Base UI puts the arrow of a popover in a box that scaled up as it opened.
#[test]
fn a_transition_to_no_transform_leaves_none() {
    let pack = Fixture::new(
        "body { margin: 0 } #pop { transition: transform .1s, filter .1s; border: 3px solid; width: 100px; height: 50px }",
    )
    .pack();
    let (mut engine, _updates) = open(&pack);
    let mut edits = Edits::new();
    let moved = "transform: scale(.5); filter: blur(2px)";
    let pop = edits.element(BODY, "div", &[("id", "pop"), ("style", moved)]);
    let tip = edits.element(
        pop,
        "div",
        &[(
            "style",
            "position: absolute; left: 0; top: 0; width: 10px; height: 10px",
        )],
    );
    edits.flush(&mut [&mut engine]);
    assert_eq!(
        style(&mut engine, &at(0), pop, "transform"),
        "matrix(0.5, 0, 0, 0.5, 0, 0)"
    );
    edits.attribute(pop, "style", "");
    edits.flush(&mut [&mut engine]);
    assert_ne!(style(&mut engine, &at(50), pop, "transform"), "none");
    engine.update_layout(&at(50)).unwrap();
    engine.update_layout(&at(200)).unwrap();
    engine.update_layout(&at(210)).unwrap();
    assert_eq!(style(&mut engine, &at(210), pop, "transform"), "none");
    assert_eq!(style(&mut engine, &at(210), pop, "filter"), "none");
    // The box that scaled no longer holds it, border and all.
    assert_eq!(
        rect(&mut engine, &at(210), tip),
        Rect::new(0.0, 0.0, 10.0, 10.0)
    );
}

#[test]
fn an_animation_that_fills_keeps_a_transform_that_does_nothing() {
    let pack = Fixture::new(
        "@keyframes in { from { transform: scale(.5) } to { transform: none } }
         #both { animation: in .1s both } #late { animation: in .1s 9s reverse both } #steps { animation: in .1s 9s steps(1, start) both }",
    )
    .pack();
    let (mut engine, _updates) = open(&pack);
    let mut edits = Edits::new();
    let [both, late, steps] =
        ["both", "late", "steps"].map(|name| edits.element(BODY, "div", &[("id", name)]));
    edits.flush(&mut [&mut engine]);
    for ms in [0, 50, 200, 210] {
        engine.update_layout(&at(ms)).unwrap();
    }
    let mut transform = |node| style(&mut engine, &at(210), node, "transform");
    assert_eq!(transform(both), "matrix(1, 0, 0, 1, 0, 0)");
    assert_eq!(transform(late), "matrix(1, 0, 0, 1, 0, 0)");
    assert_eq!(transform(steps), "matrix(0.5, 0, 0, 0.5, 0, 0)");
}
