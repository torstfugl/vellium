// SPDX-License-Identifier: MIT
//! What component libraries rely on, each found by comparing one of them with
//! Chromium in tests/compat. The numbers are Chromium's.
use std::{sync::mpsc, time::Duration};

use vellium_assets::Pack;
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Rect,
    engine::{
        CssLength, DocumentEngine, FrameInput, IntersectionOptions, Query, QueryValue, ResizeBox,
    },
    fragment::FragmentContent,
    journal::Opcode,
    render::{ResourceMessage, resource_channel},
};

use super::{BODY, Fixture, editor::Edits, pages::MONO, query_tests::input};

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

/// TanStack Virtual measures the rows of a table as they come.
#[test]
fn observers_see_table_rows_that_paint_nothing() {
    let pack =
        Fixture::new("body, td { margin: 0; padding: 0 } td { width: 50px; height: 20px }").pack();
    let (mut engine, _updates) = open(&pack);
    let mut edits = Edits::new();
    let table = edits.element(BODY, "table", &[("style", "border-spacing: 0")]);
    let group = edits.element(table, "tbody", &[]);
    let row = edits.element(group, "tr", &[]);
    edits.element(row, "td", &[]);
    edits.element(row, "td", &[]);
    edits.flush(&mut [&mut engine]);
    engine.observe_resize(1, NodeId::from_raw(row), ResizeBox::BorderBox);
    let options = IntersectionOptions {
        root: None,
        root_margin: [CssLength::Px(0.0); 4],
        thresholds: vec![0.0],
    };
    engine.observe_intersection(2, NodeId::from_raw(row), options);
    let frame = input();
    engine.update_layout(&frame).unwrap();
    let sizes = engine.resize_entries(0).entries;
    assert_eq!(sizes.len(), 1);
    assert_eq!(sizes[0].content_rect, Rect::new(0.0, 0.0, 100.0, 20.0));
    assert_eq!(
        (
            sizes[0].border_box[0].inline_size,
            sizes[0].border_box[0].block_size
        ),
        (100.0, 20.0)
    );
    let seen = engine.intersection_entries(frame.tick.vsync);
    assert!(seen[0].is_intersecting);
    assert_eq!(seen[0].bounds, Rect::new(0.0, 0.0, 100.0, 20.0));
    // A row that goes has no size.
    edits.remove(group, row);
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&frame).unwrap();
    assert_eq!(
        engine.resize_entries(0).entries[0].border_box[0].block_size,
        0.0
    );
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

/// Radix puts the grip of a scroll area where the offset it set says.
#[test]
fn script_scrolls_to_device_pixels() {
    let pack = Fixture::new("body { margin: 0 }").pack();
    let (mut engine, _updates) = open(&pack);
    let mut edits = Edits::new();
    let port = edits.element(
        BODY,
        "div",
        &[("style", "width: 100px; height: 100px; overflow: hidden")],
    );
    let inner = edits.element(port, "div", &[("style", "width: 185.4px; height: 300px")]);
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&input()).unwrap();
    for (scale, x, y, expected) in [
        (1.0, 0.4, 0.5, [0.0, 1.0]),
        (1.0, 1.49, 10.2, [1.0, 10.0]),
        (1.0, 500.0, 500.0, [85.0, 200.0]),
        (2.0, 0.4, 10.2, [0.5, 10.0]),
    ] {
        let mut frame = input();
        frame.tick.viewport.scale = scale;
        edits.record(Opcode::ScrollTo, port, f32::to_bits(x), f32::to_bits(y));
        edits.flush(&mut [&mut engine]);
        let at = rect(&mut engine, &frame, inner).origin;
        assert_eq!([-at.x, -at.y], expected, "{x} {y} at {scale}");
    }
}

/// The checkboxes of a table whose first columns stay.
#[test]
fn focus_scrolls_nothing_to_a_sticky_box_in_view() {
    let pack = Fixture::new("body { margin: 0 }").pack();
    let (mut engine, _updates) = open(&pack);
    let mut edits = Edits::new();
    let port = edits.element(
        BODY,
        "div",
        &[(
            "style",
            "width: 200px; height: 60px; overflow: hidden; display: flex",
        )],
    );
    let column = edits.element(
        port,
        "div",
        &[(
            "style",
            "position: sticky; left: 0; flex: none; width: 60px",
        )],
    );
    let first = edits.element(
        column,
        "div",
        &[("tabindex", "0"), ("style", "height: 20px")],
    );
    let wide = edits.element(port, "div", &[("style", "flex: none; width: 600px")]);
    let last = edits.element(
        wide,
        "div",
        &[("tabindex", "0"), ("style", "width: 20px; height: 20px")],
    );
    edits.record(Opcode::ScrollTo, port, f32::to_bits(150.0), 0);
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&input()).unwrap();
    edits.record(Opcode::Focus, first, 0, 0);
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&input()).unwrap();
    assert_eq!(rect(&mut engine, &input(), wide).origin.x, 60.0 - 150.0);
    // One that is out of view still comes in.
    edits.record(Opcode::Focus, last, 0, 0);
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&input()).unwrap();
    assert!(rect(&mut engine, &input(), last).origin.x >= 0.0);
}

#[test]
fn an_automatic_least_size_is_zero_outside_of_flex_and_grid_boxes() {
    let pack = Fixture::new("").pack();
    let (mut engine, _updates) = open(&pack);
    let mut edits = Edits::new();
    let plain = edits.element(BODY, "div", &[]);
    let row = edits.element(BODY, "div", &[("style", "display: flex")]);
    let item = edits.element(row, "div", &[]);
    let set = edits.element(item, "div", &[("style", "min-width: 7px")]);
    edits.flush(&mut [&mut engine]);
    let mut least = |node, property| style(&mut engine, &input(), node, property);
    assert_eq!(least(plain, "min-width"), "0px");
    assert_eq!(least(plain, "min-height"), "0px");
    assert_eq!(least(item, "min-width"), "auto");
    assert_eq!(least(set, "min-width"), "7px");
}

/// CodeMirror ends the first row of its search panel with a break after boxes.
#[test]
fn a_break_beside_boxes_is_as_high_as_its_font() {
    let pack = Fixture::new("body { margin: 0; font: 16px/20px serif }").pack();
    let (mut engine, _updates) = open(&pack);
    let mut edits = Edits::new();
    let line = |edits: &mut Edits, first: &str, style: &str| {
        let line = edits.element(BODY, "div", &[]);
        let first = edits.element(line, first, &[("style", style)]);
        let last = edits.element(line, "br", &[]);
        (line, first, last)
    };
    let tall = "display: inline-block; width: 10px; height: 50px";
    let (_, tall, after_box) = line(&mut edits, "span", tall);
    let (_, big, after_text) = line(&mut edits, "span", "font-size: 40px");
    edits.text(big, "big");
    let (plain, first, alone) = line(&mut edits, "br", "");
    edits.text(plain, "text");
    edits.flush(&mut [&mut engine]);
    let frame = input();
    engine.update_layout(&frame).unwrap();
    let height = rect(&mut engine, &frame, first).size.height;
    assert!(height > 10.0 && height < 20.0, "{height}");
    for node in [after_box, after_text, alone] {
        assert_eq!(rect(&mut engine, &frame, node).size.height, height);
    }
    // The bottom of the box is on the baseline of the line.
    let (tall, last) = (
        rect(&mut engine, &frame, tall),
        rect(&mut engine, &frame, after_box),
    );
    assert!(last.origin.y > tall.origin.y + 30.0 && last.max_y() > tall.max_y());
}

/// CodeMirror adds up the heights of its lines, of which the blank ones hold a
/// break.
#[test]
fn a_line_with_only_a_break_is_as_high_as_one_with_text() {
    let pack = Fixture::new("body { margin: 0; font: 14px/1.4 monospace }").pack();
    let (mut engine, _updates) = open(&pack);
    let mut edits = Edits::new();
    let text = edits.element(BODY, "div", &[]);
    edits.text(text, "x");
    let blank = edits.element(BODY, "div", &[]);
    edits.element(blank, "br", &[]);
    let kept = edits.element(BODY, "div", &[("style", "white-space: pre")]);
    edits.text(kept, "x\n\n");
    edits.flush(&mut [&mut engine]);
    let frame = input();
    let mut height = |node| rect(&mut engine, &frame, node).size.height;
    assert_eq!([height(text), height(blank)], [19.59375; 2]);
    assert_eq!(height(kept), 39.1875);
}

/// Lexical and TipTap leave the selection of their text to the browser.
#[test]
fn a_selection_is_as_high_as_its_lines_and_marks_their_ends() {
    let fixture = Fixture::new(
        "@font-face { font-family: Mono; src: url(/mono.woff2) }
         body { margin: 0; font: 16px/30px Mono } p { margin: 10px }",
    );
    let pack = fixture.pack_with_assets(&[("/mono.woff2", 5, MONO)]);
    let (mut engine, _updates) = open(&pack);
    let mut edits = Edits::new();
    let first = edits.element(BODY, "p", &[]);
    let one = edits.text(first, "one");
    edits.element(first, "br", &[]);
    edits.element(first, "br", &[]);
    edits.text(first, "two");
    let second = edits.element(BODY, "p", &[]);
    let end = edits.text(second, "three");
    let mut painted = |edits: &mut Edits, end: (u32, u32)| {
        edits.select((one, 1), end);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        let nodes = engine.snapshot().0.nodes.values();
        let mut rects: Vec<_> = nodes
            .filter(|fragment| matches!(fragment.content, FragmentContent::EditingRect(_)))
            .map(|fragment| fragment.border_box)
            .map(|r| [r.origin.x, r.origin.y, r.size.width, r.size.height].map(f32::round))
            .collect();
        rects.sort_by(|a, b| (a[1], a[0]).partial_cmp(&(b[1], b[0])).unwrap());
        rects
    };
    let space = 10.0;
    let blank = [10.0, 40.0, space, 30.0];
    // The mark widens the box of the text before it.
    let start = [[20.0, 10.0, 3.0 * space - 1.0, 30.0], blank];
    // Where the selection ends the line is not marked.
    let two = painted(&mut edits, (first, 4));
    assert_eq!(
        two,
        [start.as_slice(), &[[10.0, 70.0, 29.0, 30.0]]].concat()
    );
    let both = painted(&mut edits, (end, 2));
    let rest = [[10.0, 70.0, 38.0, 30.0], [10.0, 110.0, 19.0, 30.0]];
    assert_eq!(both, [start.as_slice(), &rest].concat());
    assert_eq!(painted(&mut edits, (first, 4)), two);
}

/// Lists that stay at their end compare `scrollTop + clientHeight` with
/// `scrollHeight`.
#[test]
fn a_scroller_reaches_the_end_of_its_scroll_height() {
    for (port, content, max) in [
        (50.3, 89.54, 40.0),
        (50.3, 89.1, 39.0),
        (50.0, 89.54, 40.0),
        (50.9, 89.1, 38.0),
        (50.0, 50.3, 0.0),
    ] {
        let pack = Fixture::new("body { margin: 0 } #port { overflow: auto; width: 100px }").pack();
        let (mut engine, _updates) = open(&pack);
        let mut edits = Edits::new();
        let height = |height: f32| format!("height: {height}px");
        let scroller = edits.element(BODY, "div", &[("id", "port"), ("style", &height(port))]);
        edits.element(scroller, "div", &[("style", &height(content))]);
        edits.flush(&mut [&mut engine]);
        let frame = input();
        engine.update_layout(&frame).unwrap();
        let node = NodeId::from_raw(scroller);
        edits.record(Opcode::ScrollTo, scroller, 0, f32::to_bits(1e4));
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&frame).unwrap();
        let query = Query::BoxMetrics(node);
        let QueryValue::BoxMetrics(metrics) = engine.query(&frame, query).unwrap() else {
            panic!("metrics")
        };
        let offsets = engine.scroll_offsets().into_iter();
        let mut own = offsets.filter(|scroller| scroller.owner == node);
        let offset = own.next().map_or(0.0, |scroller| scroller.offset.y);
        assert_eq!(offset, max, "{port} {content}");
        assert_eq!(offset as i32 + metrics.client_height, metrics.scroll_height);
    }
}

#[test]
fn a_limit_by_content_follows_text_that_comes_later() {
    let pack = Fixture::new("body { margin: 0; font: 16px monospace }").pack();
    let (mut engine, _updates) = open(&pack);
    let mut edits = Edits::new();
    let limited = edits.element(BODY, "div", &[("style", "max-width: fit-content")]);
    let inner = edits.element(limited, "div", &[]);
    let after = edits.element(BODY, "div", &[("style", "max-width: fit-content")]);
    edits.flush(&mut [&mut engine]);
    let frame = input();
    let width = |engine: &mut StaticDocument<'_>, node| rect(engine, &frame, node).size.width;
    assert_eq!(
        [limited, after].map(|node| width(&mut engine, node)),
        [0.0; 2]
    );
    edits.text(inner, "text");
    edits.flush(&mut [&mut engine]);
    let limited = width(&mut engine, limited);
    assert!(limited > 30.0, "{limited}");
    edits.text(after, "text");
    edits.flush(&mut [&mut engine]);
    assert_eq!(width(&mut engine, after), limited);
}

#[test]
fn focus_scrolls_to_device_pixels() {
    let css = "body { margin: 0 } #port { overflow: auto; width: 100px; height: 100px }
        .far { height: 150.4px }";
    let pack = Fixture::new(css).pack();
    let (mut engine, _updates) = open(&pack);
    let mut edits = Edits::new();
    let port = edits.element(BODY, "div", &[("id", "port")]);
    edits.element(port, "div", &[("class", "far")]);
    let target = edits.element(port, "div", &[("tabindex", "0"), ("style", "height: 20px")]);
    edits.element(port, "div", &[("class", "far")]);
    edits.record(Opcode::Focus, target, 0, 0);
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&input()).unwrap();
    let offsets = engine.scroll_offsets().into_iter();
    let mut own = offsets.filter(|scroller| scroller.owner == NodeId::from_raw(port));
    let offset = own.next().expect("a scroll").offset.y;
    assert!(offset > 0.0 && offset.fract() == 0.0, "{offset}");
}

/// One edit among many boxes with limits by content is as much work as among few.
#[test]
fn edits_among_limited_boxes_do_the_same_work_on_a_long_page() {
    let work = |blocks: usize| {
        let pack = Fixture::new("body { margin: 0 } p { max-width: fit-content }").pack();
        let (mut engine, _updates) = open(&pack);
        let mut edits = Edits::new();
        let all: Vec<_> = (0..blocks)
            .map(|_| {
                let block = edits.element(BODY, "p", &[]);
                (block, edits.text(block, "some text"))
            })
            .collect();
        edits.flush(&mut [&mut engine]);
        let frame = input();
        engine.update_layout(&frame).unwrap();
        let middle = all[blocks / 2];
        let mut done = Vec::new();
        for step in 0..3 {
            match step {
                0 => edits.set_text(middle.1, "some other and longer text"),
                1 => {
                    let block = edits.create("p");
                    let text = edits.create_text("new");
                    edits.insert(block, text, 0);
                    edits.insert(BODY, block, middle.0);
                }
                _ => edits.remove(BODY, all[blocks / 2 + 1].0),
            }
            edits.flush(&mut [&mut engine]);
            engine.update_layout(&frame).unwrap();
            let counts = engine.layout_counts();
            done.push([
                counts.taffy_calls,
                counts.layouts_recomputed,
                counts.boxes_visited,
            ]);
        }
        done
    };
    let (short, long) = (work(1000), work(10_000));
    for (short, long) in short.iter().zip(&long) {
        for (short, long) in short.iter().zip(long) {
            assert!(*long <= short * 2, "{short} {long}");
        }
    }
}
