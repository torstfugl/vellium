// SPDX-License-Identifier: MIT
//! Boxes that only clip (`overflow: clip`, paint containment) are not scroll
//! containers: they keep no offset and stay out of the scroll index.
use vellium_layout::StaticDocument;
use vellium_types::{
    DocumentId, NodeId, Point, ScrollOffset,
    engine::{DocumentEngine, FrameInput, ScrollSync, ScrollerOffset},
    fragment::ScrollFrame,
    journal::Opcode,
    render::resource_channel,
};

use super::{BODY, Fixture, editor::Edits, find, query_tests::input};

const CSS: &str = "body { margin: 0 }
    div { width: 80px; height: 50px }
    .auto { overflow: auto } .scroll { overflow: scroll } .hidden { overflow: hidden }
    .clip { overflow: clip } .paint { contain: paint }
    .tall { width: 300px; height: 300px }";

struct Page {
    engine: StaticDocument<'static>,
    edits: Edits,
    boxes: Vec<u32>,
}

impl Page {
    /// One box per class, each with a tall child.
    fn new(classes: &[&str]) -> Self {
        let mut fixture = Fixture::new(CSS);
        let boxes: Vec<u32> = classes
            .iter()
            .map(|class| {
                let element = fixture.element(BODY, "div", &[("class", class)]);
                fixture.element(element, "div", &[("class", "tall")]);
                element
            })
            .collect();
        let (send, updates) = resource_channel();
        std::mem::forget(updates);
        let pack = Box::leak(Box::new(fixture.pack()));
        let engine =
            StaticDocument::from_pack(pack, "https://app.test/index.html".parse().unwrap(), send)
                .unwrap();
        let mut page = Self {
            engine,
            edits: Edits::new(),
            boxes,
        };
        page.update(input());
        page
    }

    fn update(&mut self, frame: FrameInput<'_>) {
        self.edits.flush(&mut [&mut self.engine]);
        self.engine.update_layout(&frame).unwrap();
    }

    fn frame(&self, index: usize) -> ScrollFrame {
        let tree = self.engine.snapshot().0;
        *find(tree, self.boxes[index]).scroll.as_deref().unwrap()
    }

    fn reported(&self, index: usize) -> Option<ScrollerOffset> {
        let owner = NodeId::from_raw(self.boxes[index]);
        let reported: Vec<_> = self
            .engine
            .scroll_offsets()
            .into_iter()
            .filter(|scroller| scroller.owner == owner)
            .collect();
        assert!(reported.len() <= 1);
        reported.first().copied()
    }

    fn scroll_to(&mut self, index: usize, offset: Point) {
        let owner = self.boxes[index];
        self.edits.record(
            Opcode::ScrollTo,
            owner,
            offset.x.to_bits(),
            offset.y.to_bits(),
        );
        self.update(input());
    }

    fn set_class(&mut self, index: usize, class: &str) {
        self.edits.attribute(self.boxes[index], "class", class);
        self.update(input());
    }
}

const DOWN: Point = Point { x: 0.0, y: 40.0 };

#[test]
fn boxes_that_only_clip_stay_out_of_the_scroll_index() {
    let mut page = Page::new(&["clip", "paint", "auto"]);
    let generation = |page: &Page| page.engine.snapshot().0.generation;
    for (index, scrolls) in [(0, false), (1, false), (2, true)] {
        let owner = DocumentId::ROOT.node(NodeId::from_raw(page.boxes[index]));
        let offsets = [ScrollOffset {
            owner,
            offset: DOWN,
            generation: 1,
        }];
        let before = generation(&page);
        let revision = page.engine.snapshot().0.scroll_revision;
        let mut frame = input();
        frame.scroll = ScrollSync {
            frame: 1,
            tick: 1,
            offsets: &offsets,
        };
        page.update(frame);
        assert_eq!(generation(&page), before, "box {index}");
        assert_eq!(
            page.engine.snapshot().0.scroll_revision != revision,
            scrolls,
            "box {index}"
        );
        assert_eq!(
            page.frame(index).offset,
            if scrolls { DOWN } else { Point::default() }
        );
    }
}

#[test]
fn a_scroll_moves_the_scroll_revision_and_a_scroll_with_a_change_moves_the_generation() {
    let mut page = Page::new(&["auto", "auto"]);
    let tree = |page: &Page| {
        let tree = page.engine.snapshot().0;
        (tree.generation, tree.scroll_revision)
    };
    let (generation, revision) = tree(&page);
    page.update(input());
    assert_eq!(tree(&page), (generation, revision), "an idle frame");

    page.scroll_to(0, DOWN);
    let (scrolled_generation, scrolled) = tree(&page);
    assert_eq!(scrolled_generation, generation);
    assert_ne!(scrolled, revision);

    // A change in the same frame as a scroll is a change of the tree.
    page.edits.attribute(page.boxes[1], "class", "scroll");
    page.edits.record(
        Opcode::ScrollTo,
        page.boxes[0],
        0.0f32.to_bits(),
        0.0f32.to_bits(),
    );
    page.update(input());
    let (changed_generation, _) = tree(&page);
    assert_ne!(changed_generation, scrolled_generation);
    assert_eq!(page.frame(0).offset, Point::default());
}

#[test]
fn a_box_switching_from_scrolling_to_clip_keeps_no_offset() {
    for scrolling in ["auto", "scroll", "hidden"] {
        let mut page = Page::new(&[scrolling]);
        page.scroll_to(0, DOWN);
        let scrolled = page.frame(0);
        assert_eq!((scrolled.offset, scrolled.generation > 0), (DOWN, true));

        page.set_class(0, "clip");
        let frame = page.frame(0);
        assert_eq!(
            (frame.offset, frame.generation, frame.moved),
            (Point::default(), 0, Point::default()),
            "{scrolling} to clip"
        );

        // A scroll request on a box that only clips changes nothing.
        page.scroll_to(0, Point { x: 0.0, y: 20.0 });
        assert_eq!(page.frame(0).offset, Point::default());

        // As in Chromium, the offset comes back with the scrolling.
        page.set_class(0, scrolling);
        assert_eq!(page.frame(0).offset, DOWN, "clip to {scrolling}");
    }
}

#[test]
fn a_box_switching_from_clip_to_scrolling_scrolls() {
    let mut page = Page::new(&["clip"]);
    page.set_class(0, "auto");
    page.scroll_to(0, DOWN);
    assert_eq!(page.frame(0).offset, DOWN);
}

#[test]
fn the_engine_reports_the_boxes_that_scroll_and_those_that_stopped() {
    let mut page = Page::new(&["clip", "auto"]);
    // A box that only clips and never scrolled is not reported.
    assert_eq!(page.reported(0), None);
    assert_eq!(
        page.reported(1).map(|scroller| scroller.offset),
        Some(Point::default())
    );
    assert!(!page.engine.take_scroll_changes());

    page.scroll_to(1, DOWN);
    let scrolled = page.reported(1).unwrap();
    assert_eq!(scrolled.offset, DOWN);

    // Once it clips it reports zero with a newer generation, which the
    // document delivers, and the offset comes back with a newer one again.
    page.set_class(1, "clip");
    let stopped = page.reported(1).unwrap();
    assert_eq!(stopped.offset, Point::default());
    assert!(stopped.generation > scrolled.generation);
    assert!(page.engine.take_scroll_changes());
    assert!(!page.engine.take_scroll_changes());

    page.set_class(1, "auto");
    let resumed = page.reported(1).unwrap();
    assert_eq!(resumed.offset, DOWN);
    assert!(resumed.generation > stopped.generation);
    assert!(page.engine.take_scroll_changes());
}

/// Whoever reads the tree goes over every fragment that may have changed.
#[test]
fn an_update_elsewhere_leaves_the_fragments_of_scroll_containers_alone() {
    let mut page = Page::new(&["auto", "hidden", "scroll"]);
    page.scroll_to(0, Point { x: 0.0, y: 30.0 });
    let text = page.edits.create_text("a");
    page.edits.insert(BODY, text, 0);
    page.update(input());
    page.edits.set_text(text, "b");
    let seen = page.engine.snapshot().0.nodes.seen();
    page.update(input());
    let tree = page.engine.snapshot().0;
    let changed = tree.nodes.changes_since(seen).unwrap();
    assert!(!changed.is_empty());
    for &owner in &page.boxes {
        let scroller = find(tree, owner).id;
        assert!(!changed.contains(&scroller), "{changed:?}");
    }
    assert_eq!(page.frame(0).offset.y, 30.0);
}
