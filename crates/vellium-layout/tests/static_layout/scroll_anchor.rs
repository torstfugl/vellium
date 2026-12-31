// SPDX-License-Identifier: MIT
//! What a scrolled box shows stays in place when the content above it changes.
//! `tests/compat/src/scroll-anchor.test.mjs` compares more cases with Chromium.
use vellium_layout::StaticDocument;
use vellium_types::{
    DocumentId, NodeId, Point, ScrollOffset,
    engine::{DocumentEngine, ScrollSync},
    journal::Opcode,
    render::resource_channel,
};

use super::{BODY, Fixture, editor::Edits, find, query_tests::input};

const CSS: &str = "body { margin: 0 }
    .box { width: 80px; height: 100px; overflow: auto }
    .a { height: 20px } .b { height: 33px } .c { height: 7.5px; margin: 3px 0 }
    .none { overflow-anchor: none }
    .inner { height: 60px; overflow: auto }";

struct Page {
    engine: StaticDocument<'static>,
    edits: Edits,
    scroller: u32,
    rows: Vec<u32>,
}

impl Page {
    fn new(class: &str, rows: usize) -> Self {
        let mut fixture = Fixture::new(CSS);
        let scroller = fixture.element(BODY, "div", &[("class", class)]);
        let rows = (0..rows)
            .map(|_| fixture.element(scroller, "div", &[("class", "a")]))
            .collect();
        let (send, updates) = resource_channel();
        std::mem::forget(updates);
        let pack = Box::leak(Box::new(fixture.pack()));
        let url = "https://app.test/index.html".parse().unwrap();
        let mut page = Self {
            engine: StaticDocument::from_pack(pack, url, send).unwrap(),
            edits: Edits::new(),
            scroller,
            rows,
        };
        page.update();
        page
    }

    fn update(&mut self) {
        self.edits.flush(&mut [&mut self.engine]);
        self.engine.update_layout(&input()).unwrap();
    }

    fn scroll_to(&mut self, y: f32) {
        self.edits
            .record(Opcode::ScrollTo, self.scroller, 0, y.to_bits());
        self.update();
    }

    fn insert(&mut self, index: usize, class: &str) {
        let row = self.edits.create("div");
        self.edits.attribute(row, "class", class);
        let before = self.rows.get(index).copied().unwrap_or(0);
        self.edits.insert(self.scroller, row, before);
        self.rows.insert(index, row);
    }

    fn offset(&self) -> f32 {
        let tree = self.engine.snapshot().0;
        find(tree, self.scroller)
            .scroll
            .as_deref()
            .unwrap()
            .offset
            .y
    }

    /// Where the top of a row shows in the box.
    fn shown(&self, row: u32) -> f32 {
        let tree = self.engine.snapshot().0;
        let fragment = find(tree, row);
        tree.resolve(fragment.id, fragment.border_box).origin.y - self.offset()
    }
}

#[test]
fn an_insert_above_scrolls_the_box_along() {
    let mut page = Page::new("box", 30);
    page.scroll_to(200.0);
    page.engine.take_scroll_changes();
    page.insert(3, "b");
    page.update();
    assert_eq!(page.offset(), 233.0);
    assert!(page.engine.take_scroll_changes());
    page.insert(14, "b");
    page.update();
    assert_eq!(page.offset(), 233.0);
    assert!(!page.engine.take_scroll_changes());

    let mut page = Page::new("box none", 30);
    page.scroll_to(200.0);
    page.insert(3, "b");
    page.update();
    assert_eq!(page.offset(), 200.0);
}

/// The outer box holds on to something in the inner one, which scrolls along.
#[test]
fn a_box_around_one_that_scrolls_along_stays() {
    let mut page = Page::new("box", 30);
    page.insert(0, "inner");
    let inner = page.rows[0];
    let rows: Vec<_> = (0..20)
        .map(|_| {
            let row = page.edits.create("div");
            page.edits.attribute(row, "class", "a");
            page.edits.insert(inner, row, 0);
            row
        })
        .collect();
    page.update();
    page.edits
        .record(Opcode::ScrollTo, inner, 0, 100_f32.to_bits());
    page.scroll_to(10.0);
    let row = page.edits.create("div");
    page.edits.attribute(row, "class", "b");
    page.edits.insert(inner, row, rows[1]);
    page.update();
    let tree = page.engine.snapshot().0;
    let frame = find(tree, inner).scroll.as_deref().unwrap();
    assert_eq!((frame.offset.y, page.offset()), (133.0, 10.0));
}

/// The compositor scrolled further since the last layout, so the box holds on
/// to what it shows now.
#[test]
fn a_box_stays_when_what_is_above_it_changes() {
    let mut page = Page::new("box", 20);
    page.scroll_to(90.0);
    let above = page.edits.create("div");
    page.edits.attribute(above, "class", "a");
    page.edits.insert(BODY, above, page.scroller);
    page.update();
    assert_eq!(page.offset(), 90.0);
    // Only what moved in the box counts, when both change at once.
    page.edits.attribute(above, "class", "b");
    page.insert(0, "a");
    page.update();
    assert_eq!(page.offset(), 110.0);
}

#[test]
fn a_scroll_by_the_user_gives_another_anchor() {
    let mut page = Page::new("box", 40);
    page.scroll_to(200.0);
    page.insert(3, "b");
    page.update();
    page.insert(20, "b");
    page.insert(3, "a");
    page.edits.flush(&mut [&mut page.engine]);
    let offsets = [ScrollOffset {
        owner: DocumentId::ROOT.node(NodeId::from_raw(page.scroller)),
        offset: Point { x: 0.0, y: 500.0 },
        generation: 100,
    }];
    let mut frame = input();
    frame.scroll = ScrollSync {
        frame: 1,
        tick: 1,
        offsets: &offsets,
    };
    page.engine.update_layout(&frame).unwrap();
    assert_eq!(page.offset(), 553.0);
}

#[test]
fn what_shows_first_stays_in_place_through_random_edits() {
    let mut state = 7u32;
    let mut random = move |below: usize| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state as usize % below
    };
    for run in 0..40 {
        // Many rows are in groups, and those out of view are skipped.
        let rows = [60, 400][run % 2];
        let mut page = Page::new("box", rows);
        page.scroll_to(300.0 + random(rows * 7) as f32);
        for _ in 0..12 {
            // The first row that shows as a whole, or else the one across the
            // top, is the anchor. Rows next to it stay as they are.
            let top = |row: &u32| page.shown(*row);
            let first = page.rows.iter().position(|row| top(row) >= 0.0).unwrap();
            let across = first.saturating_sub(1);
            let row = page.rows[across];
            let before = page.shown(row);
            for _ in 0..=random(3) {
                let above = across.min(page.rows.len());
                let index = random(above.max(1));
                if random(3) == 0 && page.rows.iter().position(|&r| r == row).unwrap() > index {
                    let gone = page.rows.remove(index);
                    page.edits.remove(page.scroller, gone);
                } else {
                    page.insert(index, ["a", "b", "c"][random(3)]);
                }
            }
            page.update();
            let after = page.shown(row);
            assert!((after - before).abs() < 1.0, "{before} to {after}");
        }
    }
}
