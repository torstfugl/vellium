// SPDX-License-Identifier: MIT
//! What an edit costs in long pages with floats.
use vellium_layout::{LayoutCounts, StaticDocument};
use vellium_types::{engine::DocumentEngine, fragment::FragmentKind, render::resource_channel};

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
        .end { float: right; height: 25px }";
    let pack = Fixture::new(css).pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let all = edits.element(BODY, "div", &[("id", "all"), ("class", kind)]);
    if kind == "sidebar" {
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
        if matches!(kind, "between" | "cleared") {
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
        "first", "wrapped", "between", "cleared", "inside", "sidebar",
    ] {
        let [short, long] = [1000, 10_000].map(|blocks| work(kind, blocks));
        for (at, (short, long)) in short.iter().zip(&long).enumerate() {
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
    }
}
