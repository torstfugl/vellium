// SPDX-License-Identifier: MIT
//! Sticky boxes, and offsets with them. The numbers are Chromium's.
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId,
    engine::{BoxMetrics, DocumentEngine, Query, QueryValue},
    journal::Opcode,
    render::resource_channel,
};

use super::{
    BODY, Fixture, HTML,
    editor::Edits,
    inline_tests::{Page, build},
    query_tests::input,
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

#[test]
fn a_sticky_box_keeps_its_margins_in_the_box_around_it() {
    let base =
        "body { margin: 0 } #sc { width: 200px; height: 150px; overflow: auto; position: relative }
        #i { height: 20px; position: sticky }";
    let markup = r#"<div id="sc"><div style="height: 40px"></div><div style="height: 100px; display: flow-root"><div id="i"></div></div><div style="height: 400px"></div></div>"#;
    for (css, tops) in [
        ("top: 5px; margin: 7px 0 13px", [47., 5., -13.]),
        ("top: 5px; margin: -9px 0 auto", [31., 5., 0.]),
        ("bottom: 5px; margin: 7px 0 13px", [47., -13., -73.]),
    ] {
        let mut fixture = Fixture::new(&format!("{base} #i {{ {css} }}"));
        let built = build(&mut fixture, markup);
        let pack = fixture.pack();
        let mut page = Page::open(&pack, built);
        let mut edits = Edits::new();
        let seen = [0f32, 60., 120.].map(|y| {
            edits.record(Opcode::ScrollTo, page.ids["sc"], 0, y.to_bits());
            edits.flush(&mut [&mut page.engine]);
            top(&mut page, "i")
        });
        assert_eq!(seen, tops, "{css}");
    }
}

#[test]
fn more_to_scroll_past_a_sticky_box_draws_only_what_changed() {
    use vellium_paint::{ProjectionCache, SelectionPaint, build_window_frame_with_overlays};
    use vellium_types::{
        DocumentId,
        engine::DocumentEngine,
        render::{DebugOverlays, FrameFocus, ResourceSeq},
    };
    let css = "body { margin: 0 } #sc { height: 150px; overflow: auto }
        #i { height: 20px; position: sticky; top: 0; background: red } p { margin: 0 }";
    let text = "<p>text</p>".repeat(60);
    let markup =
        format!(r#"<div id="sc"><div id="i">bar</div>{text}<p id="last" style="">end</p></div>"#);
    let mut fixture = Fixture::new(css);
    let built = build(&mut fixture, &markup);
    let pack = fixture.pack();
    let mut page = Page::open(&pack, built);
    let mut edits = Edits::new();
    let mut kept = ProjectionCache::default();
    for (step, height) in [40, 60, 90, 20].into_iter().enumerate() {
        edits.attribute(page.ids["last"], "style", &format!("height: {height}px"));
        edits.flush(&mut [&mut page.engine]);
        page.engine
            .update_layout(&super::query_tests::input())
            .unwrap();
        let (tree, mirror) = page.engine.snapshot();
        let frame = |cache: &mut ProjectionCache| {
            build_window_frame_with_overlays(
                DocumentId::ROOT,
                tree,
                mirror,
                ResourceSeq(0),
                1.0,
                Default::default(),
                SelectionPaint {
                    focus: FrameFocus::default(),
                    caret_visible: false,
                },
                DebugOverlays::NONE,
                cache,
            )
            .unwrap()
        };
        let (updated, fresh) = (frame(&mut kept), frame(&mut ProjectionCache::default()));
        assert_eq!(updated.display_list, fresh.display_list);
        assert_eq!(updated.property_trees, fresh.property_trees);
        let drawn = kept.counts().display_items_rebuilt;
        assert!(step == 0 || drawn < 10, "{drawn} items drawn again");
    }
}

#[test]
fn many_sticky_boxes_in_one_another_are_measured_once_each() {
    let open: String = (0..30)
        .map(|index| format!(r#"<div id="b{index}" style="position: sticky; top: {index}px">"#))
        .collect();
    let markup = format!(
        r#"<div id="sc" style="height: 90px; overflow: auto">{open}<div style="height: 400px"></div>{}</div>"#,
        "</div>".repeat(30)
    );
    let mut fixture = Fixture::new("body { margin: 0 }");
    let built = build(&mut fixture, &markup);
    let pack = fixture.pack();
    assert_eq!(top(&mut Page::open(&pack, built), "b29"), 0.0);
}

#[test]
fn an_edit_in_a_faded_inline_box_keeps_absolute_boxes_in_place() {
    let markup = r#"<div style="position: relative; padding: 50px"><span style="opacity: 0.5">text<div id="d" title="">hello<b id="b" style="position: absolute; top: 0; left: 0"></b></div></span></div>"#;
    let mut fixture = Fixture::new("body { margin: 0 }");
    let built = build(&mut fixture, markup);
    let pack = fixture.pack();
    let mut page = Page::open(&pack, built);
    assert_eq!(top(&mut page, "b"), 0.0);
    let mut edits = Edits::new();
    edits.attribute(page.ids["d"], "title", "new");
    edits.flush(&mut [&mut page.engine]);
    assert_eq!(top(&mut page, "b"), 0.0);
}

/// The root element holds the margins of the body. Styles of both and of a
/// paragraph, and the rects Chromium gives the root element and the body.
#[test]
fn the_root_element_is_around_the_margins_of_the_body() {
    let cases: &[([&str; 3], [f32; 4], [f32; 4])] = &[
        (
            ["", "margin: 8px", ""],
            [0., 0., 640., 34.],
            [8., 8., 624., 18.],
        ),
        (
            ["", "margin: 8px", "margin: 30px 0"],
            [0., 0., 640., 78.],
            [8., 30., 624., 18.],
        ),
        (
            ["margin: 5px", "margin: 8px", "margin: 30px 0"],
            [5., 5., 630., 78.],
            [13., 35., 614., 18.],
        ),
        (
            [
                "margin: 5px; border: 1px solid",
                "margin: 8px",
                "margin: 30px 0",
            ],
            [5., 5., 630., 80.],
            [14., 36., 612., 18.],
        ),
        (
            ["padding: 3px", "margin: 8px", ""],
            [0., 0., 640., 40.],
            [11., 11., 618., 18.],
        ),
        (
            ["display: flex", "margin: 8px", "width: 7px"],
            [0., 0., 640., 34.],
            [8., 8., 7., 18.],
        ),
        (
            [
                "height: 100%",
                "margin: 8px; height: 100%",
                "margin: 30px 0",
            ],
            [0., 0., 625., 480.],
            [8., 30., 609., 480.],
        ),
    ];
    for &([html, body, paragraph], root, expected) in cases {
        let css = format!(
            "html {{ {html} }} body {{ {body} }} p {{ margin: 0; height: 18px; {paragraph} }}"
        );
        let pack = Fixture::new(&css).pack();
        let (send, _updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send)
            .unwrap()
            .with_visible_scrollbars(true);
        let mut edits = Edits::new();
        edits.element(BODY, "p", &[]);
        edits.flush(&mut [&mut engine]);
        for (node, expected) in [(HTML, root), (BODY, expected)] {
            let query = Query::BoundingRect(NodeId::from_raw(node));
            let QueryValue::Rect(rect) = engine.query(&input(), query).unwrap() else {
                panic!("a rect")
            };
            let rect = [
                rect.origin.x,
                rect.origin.y,
                rect.size.width,
                rect.size.height,
            ];
            assert_eq!(rect, expected, "{css}");
        }
    }
}

/// Rows without a box ask their cells how far they scroll, and not those of the
/// whole table.
#[test]
fn the_metrics_of_rows_look_at_their_own_cells() {
    let row =
        r#"<tr><td>a</td> <td><div style="width: 90px; height: 3px"></div></td> <td>b</td></tr> "#;
    let rows = row.repeat(60).replacen("<tr>", r#"<tr id="row">"#, 1);
    let html = format!(
        r#"<table style="width: 60px; table-layout: fixed"><tbody id="body">{rows}</tbody></table>"#
    );
    let mut fixture = Fixture::new("body { margin: 0 }");
    let built = build(&mut fixture, &html);
    let pack = fixture.pack();
    let mut page = Page::open(&pack, built);
    for (id, most) in [("row", 3), ("body", 180)] {
        let before = page.engine.blocks_looked_at();
        let found = metrics(&mut page, id);
        assert!(found.scroll_width > found.offset_width, "{found:?}");
        let looked = page.engine.blocks_looked_at() - before;
        assert!(looked <= most, "{id} looks at {looked} cells");
    }
}
