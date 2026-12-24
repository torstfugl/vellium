// SPDX-License-Identifier: MIT
//! Sticky boxes, and offsets with them. The numbers are Chromium's.
use vellium_types::{
    NodeId,
    engine::{BoxMetrics, Query, QueryValue},
    journal::Opcode,
};

use super::{
    Fixture,
    editor::Edits,
    inline_tests::{Page, build},
};

pub(super) fn metrics(page: &mut Page<'_>, id: &str) -> BoxMetrics {
    let node = NodeId::from_raw(page.ids[id]);
    let QueryValue::BoxMetrics(found) = page.query(Query::BoxMetrics(node)) else {
        panic!("box metrics");
    };
    found
}

fn top(page: &mut Page<'_>, id: &str) -> f32 {
    let node = NodeId::from_raw(page.ids[id]);
    let QueryValue::Rect(rect) = page.query(Query::BoundingRect(node)) else {
        panic!("a rect");
    };
    rect.origin.y
}

#[test]
fn a_sticky_box_goes_with_the_sticky_box_around_it() {
    const NESTED: &str = r#"<div id="sc"><div style="height: 40px"></div><div id="o"><div style="height: 30px"></div><div id="i"></div><div style="height: 40px"></div></div><div style="height: 400px"></div></div>"#;
    let base =
        "body { margin: 0 } #sc { width: 200px; height: 150px; overflow: auto; position: relative }
        #i { height: 20px } #o, #i { position: sticky }";
    // The styles, the scroll offset, where both boxes show and their offsets.
    let cases: &[(&str, f32, [f32; 2], [i32; 2])] = &[
        (
            "#o { top: 10px } #i { top: 20px }",
            20.,
            [20., 50.],
            [40, 30],
        ),
        (
            "#o { top: 10px } #i { top: 20px }",
            200.,
            [10., 40.],
            [210, 30],
        ),
        (
            "#o { top: 10px } #i { top: 60px }",
            200.,
            [10., 60.],
            [210, 50],
        ),
        (
            "#o { top: -20px } #i { top: 5px }",
            200.,
            [-20., 10.],
            [180, 30],
        ),
        (
            "#o { top: -50px } #i { top: 5px }",
            200.,
            [-50., 5.],
            [150, 55],
        ),
        (
            "#o { bottom: 10px } #i { bottom: 90px }",
            0.,
            [40., 40.],
            [40, 0],
        ),
    ];
    for (css, scroll, rects, offsets) in cases {
        let mut fixture = Fixture::new(&format!("{base} {css}"));
        let built = build(&mut fixture, NESTED);
        let pack = fixture.pack();
        let mut page = Page::open(&pack, built);
        let mut edits = Edits::new();
        edits.record(Opcode::ScrollTo, page.ids["sc"], 0, scroll.to_bits());
        edits.flush(&mut [&mut page.engine]);
        assert_eq!(["o", "i"].map(|id| top(&mut page, id)), *rects, "{css}");
        let found = ["o", "i"].map(|id| metrics(&mut page, id).offset_top);
        assert_eq!(found, *offsets, "{css}");
        // The compositor moves them on its own.
        let at = rects[1] + 1.0;
        assert_eq!(page.hits(5.0, at)[0], page.ids["i"], "{css}");
        if rects[1] >= 1.0 {
            assert_ne!(page.hits(5.0, rects[1] - 1.0)[0], page.ids["i"], "{css}");
        }
    }
}

#[test]
fn a_sticky_box_right_in_a_scroller_sticks_to_the_end_of_the_content() {
    let base =
        "body { margin: 0 } #sc { width: 200px; height: 150px; overflow: auto; padding: 12px }
        #i { height: 30px; position: sticky }";
    let first = r#"<div id="sc"><div id="i"></div><div style="height: 300px"></div></div>"#;
    let last = r#"<div id="sc"><div style="height: 300px"></div><div id="i"></div></div>"#;
    for (css, markup, y) in [
        ("#i { top: 10px }", first, 22.),
        ("#i { top: 100px }", last, 132.),
        ("#i { bottom: 10px }", last, 122.),
        ("#sc { display: grid } #i { top: 10px }", first, 22.),
    ] {
        let mut fixture = Fixture::new(&format!("{base} {css}"));
        let built = build(&mut fixture, markup);
        let pack = fixture.pack();
        let mut page = Page::open(&pack, built);
        let mut edits = Edits::new();
        edits.record(Opcode::ScrollTo, page.ids["sc"], 0, 9000f32.to_bits());
        edits.flush(&mut [&mut page.engine]);
        assert_eq!(top(&mut page, "i"), y, "{css}");
        assert_eq!(page.hits(20.0, y + 1.0)[0], page.ids["i"], "{css}");
    }
}

#[test]
fn offsets_count_the_place_of_a_body_that_is_not_positioned() {
    let base = "body { margin: 8px 12px; border: 3px solid; padding: 5px }";
    for (css, expected) in [
        ("", [20, 16]),
        (
            "html { margin: 7px; border: 2px solid; padding: 1px }",
            [23, 19],
        ),
        ("body { position: relative }", [8, 8]),
        ("body { transform: translate(3px) }", [20, 16]),
    ] {
        let mut fixture = Fixture::new(&format!("{base} {css}"));
        let built = build(&mut fixture, r#"<div id="a">x</div>"#);
        let pack = fixture.pack();
        let found = metrics(&mut Page::open(&pack, built), "a");
        assert_eq!([found.offset_left, found.offset_top], expected, "{css}");
    }
}
