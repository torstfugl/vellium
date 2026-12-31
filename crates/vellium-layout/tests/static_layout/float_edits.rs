// SPDX-License-Identifier: MIT
//! What an edit costs in long pages with floats.
use std::time::Instant;

use vellium_layout::{LayoutCounts, StaticDocument};
use vellium_types::{
    NodeId,
    engine::{DocumentEngine, Query, QueryValue},
    fragment::{FragmentKind, PositionKind},
    render::resource_channel,
};

use super::{
    BODY, Fixture,
    editor::{Edits, sentence},
    query_tests::input,
};

/// Lays out a page of `blocks` paragraphs with floats of some kind. Returns the
/// work of typing in the middle and near the start, and of a new line there.
fn work(kind: &str, blocks: usize) -> [LayoutCounts; 4] {
    let css = "body { margin: 0; font: 15px/20px sans-serif } #all { width: 400px }
        p { margin: 10px 0 } i { float: left; width: 50px; height: 34px } .cleared p { clear: left }
        .end { float: right; height: 25px } .shapes i, .tall i { shape-outside: ellipse(); shape-margin: 4px }
        .balanced p { text-wrap: balance }
        .clamped { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 7 }";
    let pack = Fixture::new(css).pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let all = edits.element(BODY, "div", &[("id", "all"), ("class", kind)]);
    if matches!(kind, "sidebar" | "tall") {
        let height = format!("height: {}px", blocks * 50);
        edits.element(all, "i", &[("style", &height)]);
    } else {
        let around = match kind {
            "wrapped" => edits.element(all, "div", &[]),
            _ => all,
        };
        edits.element(around, "i", &[]);
    }
    let mut texts = Vec::new();
    for block in 0..blocks {
        if matches!(kind, "between" | "cleared" | "shapes" | "balanced") {
            edits.element(all, "i", &[]);
        }
        let paragraph = edits.element(all, "p", &[]);
        texts.push(edits.text(paragraph, &sentence(block, 8)));
        if kind == "inside" {
            edits.element(paragraph, "i", &[("class", "end")]);
            edits.text(paragraph, &sentence(block, 3));
        }
    }
    let mut change = |block: usize, text: &str| {
        edits.set_text(texts[block], text);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        engine.layout_counts()
    };
    change(0, "a");
    let middle = blocks / 2;
    let typed = |block, more: &str| format!("{}{more}", sentence(block, 8));
    [
        change(middle, &typed(middle, "x")),
        change(3, &typed(3, "x")),
        change(middle, &sentence(middle, 40)),
        change(3, &sentence(3, 40)),
    ]
}

#[test]
fn an_edit_among_floats_costs_the_same_in_a_long_page() {
    for kind in [
        "first", "wrapped", "between", "cleared", "inside", "sidebar", "shapes", "tall",
        "balanced", "clamped",
    ] {
        let [short, long] = [1000, 10_000].map(|blocks| work(kind, blocks));
        // A new line puts all below it beside another part of a tall shape.
        let changes = if kind == "tall" { 2 } else { 4 };
        for (at, (short, long)) in short.iter().zip(&long).enumerate().take(changes) {
            let work = |counts: &LayoutCounts| {
                [
                    counts.taffy_calls,
                    counts.layouts_recomputed + counts.segments_recomputed,
                    counts.paragraphs_shaped,
                ]
            };
            // The long page has another level of segments or two.
            let [calls, layouts, shaped] = work(long);
            let [short_calls, short_layouts, short_shaped] = work(short);
            let what = format!("{kind} {at}: {short}\n{long}");
            assert!(calls <= short_calls * 2 + 100, "{what}");
            assert!(layouts <= short_layouts * 2 + 10, "{what}");
            assert!(shaped <= short_shaped + 4, "{what}");
        }
    }
}

/// An item is drawn in one go once a float comes into its container, and its own
/// `float` does nothing.
#[test]
fn flex_and_grid_items_are_atomic_while_floats_are_among_them() {
    for display in ["flex", "grid"] {
        let css = "body { margin: 0 } b { float: left }";
        let pack = Fixture::new(css).pack();
        let (send, _updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let mut edits = Edits::new();
        let style = format!("display: {display}");
        let all = edits.element(BODY, "div", &[("style", &style)]);
        let one = edits.element(all, "div", &[]);
        let two = edits.element(all, "div", &[("style", "float: right")]);
        edits.text(one, "one");
        edits.text(two, "two");
        let mut flags = |edits: &mut Edits| {
            edits.flush(&mut [&mut engine]);
            engine.update_layout(&input()).unwrap();
            let (tree, _) = engine.snapshot();
            [one, two].map(|item| {
                let mut boxes = tree.nodes.values();
                let item = boxes
                    .find(|f| f.owner.raw() == item && f.kind == FragmentKind::Box)
                    .unwrap();
                let stacking = &item.style.stacking;
                (stacking.atomic, stacking.floating)
            })
        };
        assert_eq!(flags(&mut edits), [(false, false); 2], "{display}");
        let float = edits.element(one, "b", &[]);
        assert_eq!(flags(&mut edits), [(true, false); 2], "{display}");
        edits.remove(one, float);
        assert_eq!(flags(&mut edits), [(false, false); 2], "{display}");
        edits.inline_style(all, "display", "block");
        assert_eq!(flags(&mut edits), [(false, false), (false, true)]);
        edits.inline_style(all, "display", display);
        assert_eq!(flags(&mut edits), [(false, false); 2], "{display}");
    }
}

/// Like in Chromium, an empty paragraph with `clear` keeps its margin if a float
/// ends further down in the block around both than that margin is high. Neither
/// has to be near the other in a long page.
#[test]
fn an_empty_block_clears_a_float_far_above_it() {
    let css = "body { margin: 0 } #all { width: 300px } #all div { height: 20px }
        p { clear: left; margin: 16px 0 } i { float: left; width: 10px }";
    for blocks in (0..400).step_by(7) {
        let pack = Fixture::new(css).pack();
        let (send, _updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        let mut edits = Edits::new();
        let all = edits.element(BODY, "div", &[("id", "all")]);
        let first = edits.element(all, "div", &[]);
        for _ in 0..blocks {
            edits.element(all, "div", &[]);
        }
        edits.element(all, "p", &[]);
        let mut height = |edits: &mut Edits| {
            edits.flush(&mut [&mut engine]);
            engine.update_layout(&input()).unwrap();
            let bounds = Query::BoundingRect(NodeId::from_raw(all));
            let QueryValue::Rect(rect) = engine.query(&input(), bounds).unwrap() else {
                panic!("expected bounds");
            };
            rect.size.height - 20.0 * (blocks + 1) as f32
        };
        assert_eq!(height(&mut edits), 0.0, "{blocks}");
        let float = edits.create("i");
        edits.insert(all, float, first);
        for (end, more) in [("10px", 0.0), ("17px", 16.0), ("16px", 0.0), ("19px", 16.0)] {
            edits.inline_style(float, "height", end);
            assert_eq!(height(&mut edits), more, "{blocks} {end}");
        }
        edits.remove(all, float);
        assert_eq!(height(&mut edits), 0.0, "{blocks}");
    }
}

/// Run with `cargo test --release -p vellium-layout --test static_layout float_edit_cost -- --ignored --nocapture`.
#[test]
#[ignore = "prints timings"]
fn float_edit_cost() {
    let css = "body { margin: 0; font: 15px/20px sans-serif } #all { width: 400px }
        p { margin: 10px 0 } i { float: left; width: 50px; height: 34px } u { display: block; clear: both }
        .tile { float: left; width: 80px; height: 40px }";
    for kind in ["plain", "between", "rows", "gallery"] {
        for blocks in [1000, 10_000] {
            let pack = Fixture::new(css).pack();
            let (send, updates) = resource_channel();
            let url = "https://app.test/index.html".parse().unwrap();
            let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
            let mut edits = Edits::new();
            let all = edits.element(BODY, "div", &[("id", "all")]);
            let mut texts = Vec::new();
            for block in 0..blocks {
                if kind == "between" {
                    edits.element(all, "i", &[]);
                }
                let around = match kind {
                    "plain" | "between" => edits.element(all, "p", &[]),
                    _ => edits.element(all, "div", &[("class", "tile")]),
                };
                texts.push(edits.text(around, &sentence(block, 3)));
                if kind == "rows" && block % 4 == 3 {
                    edits.element(all, "u", &[]);
                }
            }
            let mut time = |edits: &mut Edits| {
                let start = Instant::now();
                edits.flush(&mut [&mut engine]);
                engine.update_layout(&input()).unwrap();
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
                while updates.try_recv().is_ok() {}
                elapsed
            };
            let open = time(&mut edits);
            let mut typed: Vec<_> = (0..15)
                .map(|run| {
                    edits.set_text(texts[blocks / 2], &sentence(run, 3));
                    time(&mut edits)
                })
                .collect();
            typed.sort_by(f64::total_cmp);
            println!(
                "{kind:>8} {blocks:>6}: open {open:8.2} ms, type {:6.2} ms",
                typed[7]
            );
        }
    }
}

/// A cell is as wide as what is in it wants to be, also if that takes a part of
/// the cell's width.
#[test]
fn a_cell_grows_with_a_box_that_takes_a_part_of_it() {
    for kind in ["float: left", "display: inline-block"] {
        for width in ["100%", "calc(100% - 13px)", "50%", "auto"] {
            let css = format!("i {{ {kind}; width: {width} }}");
            let pack = Fixture::new(&css).pack();
            let measure = |texts: &[&str]| {
                let (send, _updates) = resource_channel();
                let url = "https://app.test/index.html".parse().unwrap();
                let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
                let mut edits = Edits::new();
                let cell = edits.element(BODY, "td", &[]);
                let float = edits.element(cell, "i", &[]);
                let block = edits.element(float, "div", &[]);
                let text = edits.text(block, "");
                for value in texts {
                    edits.set_text(text, value);
                    edits.flush(&mut [&mut engine]);
                    engine.update_layout(&input()).unwrap();
                }
                let bounds = Query::BoundingRect(NodeId::from_raw(cell));
                engine.query(&input(), bounds).unwrap()
            };
            let edited = measure(&["a", "every note"]);
            assert_eq!(edited, measure(&["every note"]), "{kind}, {width}");
            assert_ne!(edited, measure(&["a"]), "{kind}, {width}");
        }
    }
}

/// A relative inline box moves a float in it, alone or beside text.
#[test]
fn a_float_moves_with_its_inline_box_when_text_comes_beside_it() {
    let css = "body { margin: 0 } b { position: relative; top: 7px }
        i { float: left; width: 30px; height: 10px }";
    let pack = Fixture::new(css).pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let around = edits.element(BODY, "div", &[]);
    let inline = edits.element(around, "b", &[]);
    let float = edits.element(inline, "i", &[]);
    let text = edits.create_text("a");
    for step in 0..4 {
        match step {
            1 | 3 => edits.insert(around, text, inline),
            2 => edits.remove(around, text),
            _ => {}
        }
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&input()).unwrap();
        let (tree, _) = engine.snapshot();
        let mut boxes = tree.nodes.values();
        let float = boxes.find(|f| f.owner.raw() == float).unwrap();
        assert_eq!(float.border_box.origin.y, 7.0, "{step}");
        // Beside text the inline box is what is relative.
        let relative = float.style.stacking.position == PositionKind::Relative;
        assert_eq!(relative, step % 2 == 0, "{step}");
    }
}

#[test]
fn lines_follow_the_shape_of_a_float() {
    let css = "body { margin: 0; font: 13px/20px sans-serif } i { float: left; width: 100px; height: 60px }
        b { display: inline-block; width: 30px; height: 20px }";
    let pack = Fixture::new(css).pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let float = edits.element(BODY, "i", &[]);
    let paragraph = edits.element(BODY, "p", &[]);
    let first = edits.element(paragraph, "b", &[]);
    let mut left = |property, value| {
        edits.inline_style(float, property, value);
        edits.flush(&mut [&mut engine]);
        let query = Query::BoundingRect(NodeId::from_raw(first));
        let QueryValue::Rect(rect) = engine.query(&input(), query).unwrap() else {
            panic!("a rect");
        };
        rect.origin.x
    };
    assert_eq!(left("shape-outside", "none"), 100.0);
    assert_eq!(left("shape-outside", "inset(0 40px 0 0)"), 60.0);
    assert_eq!(left("shape-margin", "7px"), 67.0);
    assert_eq!(left("shape-outside", "inset(50px 40px 0 0)"), 0.0);
    assert_eq!(left("shape-outside", "margin-box"), 100.0);
}

/// Its scrollbar alone does not take it below the float.
#[test]
fn a_box_that_scrolls_is_beside_a_float_as_wide_as_the_page() {
    let pack = Fixture::new("body { margin: 0 } div { height: 60px }").pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send)
        .unwrap()
        .with_visible_scrollbars(true);
    let mut edits = Edits::new();
    edits.element(BODY, "div", &[("style", "float: left; width: 100%")]);
    let beside = edits.element(BODY, "div", &[("style", "overflow: scroll")]);
    edits.flush(&mut [&mut engine]);
    let query = Query::BoundingRect(NodeId::from_raw(beside));
    let QueryValue::Rect(rect) = engine.query(&input(), query).unwrap() else {
        panic!("a rect");
    };
    let width = input().tick.viewport.css.width;
    assert_eq!([rect.origin.x, rect.origin.y], [width, 0.0]);
}
