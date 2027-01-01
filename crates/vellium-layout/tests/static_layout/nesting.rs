// SPDX-License-Identifier: MIT
//! Boxes in each other, as panels in panels.
use std::{ops::Range, sync::mpsc::Receiver};

use vellium_assets::Pack;
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Rect,
    engine::{DocumentEngine, Query, QueryValue, ScrollbarTheme},
    fragment::FragmentTree,
    render::{ResourceMessage, resource_channel},
};

use super::{
    BODY, Fixture,
    editor::Edits,
    find,
    incremental::{Random, dump_resolved},
    scrollbar_tests::input,
};

fn engine(pack: &Pack) -> (StaticDocument<'_>, Receiver<ResourceMessage>) {
    let (send, updates) = resource_channel();
    let url = "https://app.test/".parse().unwrap();
    let engine = StaticDocument::from_pack(pack, url, send).unwrap();
    (engine, updates)
}

/// The layout calls for a page of some panels in each other, and for an edit in the
/// innermost one. Without optimization they need a larger stack than a test has.
fn laid_out(panel: &[&str], depth: usize, scrolls: bool) -> [u64; 2] {
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(64 << 20);
        let run = || lay_out(panel, depth, scrolls);
        thread.spawn_scoped(scope, run).unwrap().join().unwrap()
    })
}

fn lay_out(panel: &[&str], depth: usize, scrolls: bool) -> [u64; 2] {
    let pack = Fixture::new("body { margin: 0 } main { width: 9000px; height: 600px }").pack();
    let (mut engine, _updates) = engine(&pack);
    let mut edits = Edits::new();
    let mut parent = edits.element(BODY, "main", &[]);
    for _ in 0..depth {
        for style in panel {
            if *style == panel[0] {
                edits.block(parent, 1);
            }
            parent = edits.element(parent, "div", &[("style", style)]);
        }
    }
    let text = edits.text(parent, "text");
    let frame = input(ScrollbarTheme::Fluent);
    let mut count = |edits: &mut Edits| {
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&frame).unwrap();
        let bars = engine.snapshot().0.nodes.values().filter(|fragment| {
            let scroll = fragment.scroll.as_deref();
            scroll.is_some_and(|scroll| scroll.gutter.right > 0.0)
        });
        assert!(!scrolls || bars.count() >= depth - 1, "{panel:?}");
        engine.layout_counts().taffy_calls
    };
    let first = count(&mut edits);
    edits.set_text(text, "other text");
    [first, count(&mut edits)]
}

#[test]
fn panels_in_panels_cost_as_much_as_there_are() {
    for panel in [
        &["height: 100%; overflow: auto"][..],
        &["height: 300px; overflow: auto"],
        &[
            "display: flex; flex-direction: column; height: 200px",
            "flex: 1; min-height: 0; overflow: auto",
        ],
    ] {
        let [few, many] = [20, 160].map(|depth| laid_out(panel, depth, true));
        assert!(many[0] < few[0] * 10, "{panel:?}: {few:?} {many:?}");
        assert!(many[1] < few[1] + 20, "{panel:?}: {few:?} {many:?}");
    }
}

#[test]
fn flex_boxes_in_each_other_cost_as_much_as_there_are() {
    for panel in [
        "display: flex; flex-wrap: wrap",
        "display: flex; flex-wrap: wrap; align-items: center",
        "display: flex",
    ] {
        let [few, many] = [20, 160].map(|depth| laid_out(&[panel], depth, false));
        for at in 0..2 {
            assert!(many[at] < few[at] * 10, "{panel:?}: {few:?} {many:?}");
        }
    }
}

const SIZES: [&str; 20] = [
    "height: 100%",
    "height: 80px",
    "height: 30px; width: 70px",
    "width: 120px; height: 50%",
    "max-height: 90px",
    "min-height: 40px; max-height: 120px",
    "max-width: 150px",
    "flex: 1; min-height: 0",
    "flex: 1 1 auto",
    "flex: none; width: 60%",
    "width: fit-content; height: 60px",
    "width: max-content; max-width: 130px",
    "height: 12px",
    "aspect-ratio: 2; height: 90px",
    "box-sizing: border-box; height: 70px; width: 90px",
    "min-height: 60%",
    "max-height: 40%; min-width: 30px",
    "aspect-ratio: 3 / 2",
    "",
    "",
];
const OVERFLOWS: [&str; 9] = [
    "auto",
    "auto",
    "auto",
    "auto",
    "auto scroll",
    "hidden auto",
    "scroll",
    "hidden",
    "visible",
];
const FLEXES: [&str; 8] = [
    "display: flex",
    "display: flex; flex-wrap: wrap",
    "display: flex; flex-wrap: wrap-reverse; align-content: center; gap: 10%",
    "display: flex; flex-direction: row-reverse; align-items: flex-end",
    "display: flex; flex-direction: column",
    "display: flex; flex-flow: column wrap; height: 90px",
    "display: inline-flex",
    "display: block",
];
const LOOKS: [&str; 20] = [
    "display: flex",
    "display: flex; flex-direction: column",
    "display: flex; align-items: baseline",
    "display: flex; flex-wrap: wrap; align-items: center",
    "display: grid; grid-template-columns: auto 1fr",
    "display: grid; align-items: baseline; grid-auto-flow: column",
    "display: inline-block",
    "display: inline-flex; vertical-align: middle",
    "display: table-cell",
    "position: absolute; inset: 5px 10px",
    "position: absolute",
    "position: relative",
    "float: left",
    "direction: rtl",
    "scrollbar-gutter: stable",
    "scrollbar-gutter: stable both-edges",
    "padding: 5px; border: 2px solid",
    "font-size: 30px",
    "scrollbar-width: thin",
    "margin: 7px auto",
];

fn style(random: &mut Random, flexes: bool) -> String {
    let first = match flexes {
        true if random.below(8) != 0 => random.pick(&FLEXES).to_owned(),
        _ => format!("overflow: {}", random.pick(&OVERFLOWS)),
    };
    let mut style = format!("{first}; {}", random.pick(&SIZES));
    for _ in 0..random.below(3) {
        style = format!("{style}; {}", random.pick(&LOOKS));
    }
    style
}

fn content(edits: &mut Edits, random: &mut Random, parent: u32) -> Option<u32> {
    match random.below(5) {
        0 => {
            let width = [20, 90, 200, 400][random.below(4)];
            let height = [8, 40, 150][random.below(3)];
            let style = format!("width: {width}px; height: {height}px");
            edits.element(parent, "div", &[("style", &style)]);
            None
        }
        1 => {
            edits.element(parent, "div", &[("style", "height: 100%; width: 100%")]);
            None
        }
        _ => {
            let words = "some words in a panel that can need a line more ";
            Some(edits.text(parent, &words[..4 + random.below(44)]))
        }
    }
}

/// Whether a scrollbar is wider than the box that it is in. A flexible box that shrinks
/// with its scrollbar gets another width in each pass, and there is no last one.
fn has_narrow_scrollbar(tree: &FragmentTree) -> bool {
    tree.nodes.values().any(|fragment| {
        let gutter = fragment.scroll.as_deref().map(|scroll| scroll.gutter);
        gutter.is_some_and(|gutter| {
            [gutter.left, gutter.right, gutter.bottom]
                .iter()
                .any(|side| side.fract() != 0.0)
        })
    })
}

/// The viewport has its scrollbars from the page before, and keeps them for a box that
/// reaches out of it. That takes nothing from the boxes in it, as in Chromium.
#[test]
fn scrollers_that_reach_out_of_each_other_keep_their_scrollbars() {
    let pack = Fixture::new("body { margin: 0 } div { position: absolute }").pack();
    let (mut engine, _updates) = engine(&pack);
    let frame = input(ScrollbarTheme::Fluent);
    let mut edits = Edits::new();
    let large = edits.element(BODY, "div", &[("style", "width: 2000px; height: 2000px")]);
    edits.flush(&mut [&mut engine]);
    engine.update_layout(&frame).unwrap();
    edits.remove(BODY, large);
    edits.element(BODY, "div", &[("style", "inset: -9px")]);
    let mut parent = BODY;
    let scrollers = ["inset: 1px; overflow: auto", "inset: -3px; overflow: auto"].map(|style| {
        parent = edits.element(parent, "div", &[("style", style)]);
        parent
    });
    let moved = "inset: 0; transform: translate(4px, 2px)";
    edits.element(parent, "div", &[("style", moved)]);
    edits.flush(&mut [&mut engine]);
    engine
        .update_layout(&input(ScrollbarTheme::Fluent))
        .unwrap();
    for id in scrollers {
        let scroll = find(engine.snapshot().0, id).scroll.as_deref().unwrap();
        assert_eq!((scroll.gutter.right, scroll.gutter.bottom), (15.0, 15.0));
    }
}

/// What a flex box was asked before its item got a ratio had no heights in it.
#[test]
fn a_box_that_starts_to_go_by_its_height_gets_another_width() {
    let pack = Fixture::new("body { margin: 0 }").pack();
    let (mut engine, _updates) = engine(&pack);
    let mut edits = Edits::new();
    let outer = edits.element(BODY, "div", &[("style", "display: flex")]);
    let inner = edits.element(outer, "div", &[("style", "display: flex; height: 80px")]);
    let item = edits.element(inner, "div", &[]);
    let frame = input(ScrollbarTheme::Fluent);
    for (style, width) in [
        ("overflow: auto", 0.0),
        (
            "display: flex; flex-direction: column; aspect-ratio: 3 / 2",
            120.0,
        ),
        ("overflow: auto", 0.0),
    ] {
        edits.attribute(item, "style", style);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&frame).unwrap();
        let size = find(engine.snapshot().0, inner).border_box.size;
        assert_eq!(size.width, width, "{style}");
    }
}

#[test]
fn the_shortcuts_give_what_the_full_work_gives() {
    let seeds = std::env::var("VELLIUM_NESTING_SEEDS").unwrap_or_else(|_| "0..60".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    let seeds: Range<u64> = from.parse().unwrap()..to.parse().unwrap();
    let count = seeds.clone().count();
    let pack = Fixture::new("body { margin: 0; font: 14px 'Liberation Sans' }").pack();
    let mut fewer = 0;
    let mut narrow = 0;
    let mut failed = Vec::new();
    for seed in seeds {
        let random = &mut Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let flexes = seed % 2 == 1;
        let (mut short, _first) = engine(&pack);
        let (full, _second) = engine(&pack);
        let mut full = full.with_nesting_shortcuts(false);
        let mut edits = Edits::new();
        let (mut panels, mut texts) = (Vec::new(), Vec::new());
        let mut parent = BODY;
        for _ in 0..2 + random.below(10) {
            texts.extend(content(&mut edits, random, parent));
            let panel = edits.element(parent, "div", &[("style", &style(random, flexes))]);
            panels.push(panel);
            if random.below(4) != 0 {
                parent = panel;
            }
            if random.below(3) == 0 {
                texts.extend(content(&mut edits, random, panel));
            }
        }
        let mut frame = input(ScrollbarTheme::Fluent);
        for step in 0..8 {
            edits.flush(&mut [&mut short, &mut full]);
            short.update_layout(&frame).unwrap();
            full.update_layout(&frame).unwrap();
            let trees = [&short, &full].map(|engine| engine.snapshot().0);
            let [a, b] = trees.map(dump_resolved);
            if a != b && trees.into_iter().any(has_narrow_scrollbar) {
                narrow += 1;
                break;
            }
            if a != b {
                let line = a.lines().zip(b.lines()).find(|(a, b)| a != b);
                eprintln!("seed {seed}, step {step}: {line:#?}");
                failed.push(seed);
                break;
            }
            let [a, b] = [&short, &full].map(|engine| engine.layout_counts().taffy_calls);
            fewer += usize::from(a < b);
            match random.below(4) {
                0 if !texts.is_empty() => {
                    let words = "another text that is somewhat longer than it was";
                    edits.set_text(random.pick(&texts), &words[..3 + random.below(44)]);
                }
                1 => {
                    let panel = random.pick(&panels);
                    texts.extend(content(&mut edits, random, panel));
                }
                2 => frame.tick.viewport.css.width = 200.0 + random.below(500) as f32,
                _ => edits.attribute(random.pick(&panels), "style", &style(random, flexes)),
            }
        }
    }
    assert!(failed.is_empty(), "seeds {failed:?}");
    assert!(fewer > 0);
    assert!(narrow * 100 <= count, "{narrow} of {count}");
}

/// The groups that a long list is in have spaces of their own, which the boxes around
/// them are not in.
#[test]
fn transforms_around_a_long_list_show_its_items_where_a_flat_one_does() {
    let pack = Fixture::new("body { margin: 0 } p { margin: 0; height: 10px }").pack();
    let (mut grouped, _first) = engine(&pack);
    let (flat, _second) = engine(&pack);
    let mut flat = flat.with_stack_segments(false);
    let mut edits = Edits::new();
    let mut parent = BODY;
    let mut items = Vec::new();
    for style in [
        "perspective: 800px",
        "transform: rotateY(20deg) translateX(9px)",
        "perspective: 500px; perspective-origin: 10px 20px",
        "transform: scale(0.9) rotateX(10deg)",
    ] {
        parent = edits.element(parent, "div", &[("style", style)]);
        let list: Vec<_> = (0..200)
            .map(|_| edits.element(parent, "p", &[("style", "transform: rotate(5deg)")]))
            .collect();
        items.push(list[150]);
        parent = edits.element(parent, "div", &[]);
    }
    edits.flush(&mut [&mut grouped, &mut flat]);
    let frame = input(ScrollbarTheme::Fluent);
    for item in items {
        let rect = |engine: &mut StaticDocument<'_>| {
            let query = Query::BoundingRect(NodeId::from_raw(item));
            let QueryValue::Rect(Rect { origin, size }) = engine.query(&frame, query).unwrap()
            else {
                panic!("a rect");
            };
            [origin.x, origin.y, size.width, size.height]
        };
        let (a, b) = (rect(&mut grouped), rect(&mut flat));
        let near = a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.05);
        assert!(near, "{a:?} {b:?}");
    }
    assert!(grouped.layout_counts().stacks_segmented > 0);
}

#[test]
fn the_parts_of_an_inline_box_stay_in_order_in_many_boxes() {
    let pack =
        Fixture::new("body { margin: 0; width: 200px; font: 14px 'Liberation Sans' }").pack();
    let (mut engine, _updates) = engine(&pack);
    let mut edits = Edits::new();
    let mut parent = BODY;
    for _ in 0..40 {
        parent = edits.element(parent, "div", &[]);
    }
    let inline = edits.element(parent, "span", &[("style", "border: 1px solid")]);
    let text = edits.text(inline, "some words that need more than one line of it");
    // A block in an inline box has the parts after it in another box.
    edits.element(inline, "div", &[("style", "height: 9px")]);
    edits.text(
        inline,
        "and others after a block that are on a few lines too",
    );
    let frame = input(ScrollbarTheme::Fluent);
    for words in [
        "some words",
        "other words that need more than one line of it, or even three",
    ] {
        edits.flush(&mut [&mut engine]);
        let query = Query::ClientRects(NodeId::from_raw(inline));
        let QueryValue::Rects(rects) = engine.query(&frame, query).unwrap() else {
            panic!("rects");
        };
        assert!(rects.len() > 3, "{rects:?}");
        assert!(
            rects.is_sorted_by(|a, b| a.origin.y < b.origin.y),
            "{rects:?}"
        );
        edits.set_text(text, words);
    }
}
