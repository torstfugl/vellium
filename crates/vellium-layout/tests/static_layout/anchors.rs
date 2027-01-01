// SPDX-License-Identifier: MIT
//! Boxes beside anchors that scroll, move or go. `anchors.jsonl` has the places
//! that they have in Chromium on their own, and the numbers here are from there
//! as well.
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, engine::DocumentEngine, fragment::Fragment, journal::Opcode, render::resource_channel,
};

use super::{BODY, Fixture, editor::Edits, pages::measure_element};

const CSS: &str = "body { margin: 0 }
    .port { width: 200px; height: 100px; overflow: hidden }
    .anchor { width: 50px; height: 20px; anchor-name: --a }
    .box { position: absolute; position-anchor: --a; width: 30px; height: 10px }";

/// A page with an anchor 60px down in a box that scrolls, and a box outside.
struct Page<'a> {
    engine: StaticDocument<'a>,
    _updates: std::sync::mpsc::Receiver<vellium_types::render::ResourceMessage>,
    edits: Edits,
    port: u32,
    anchor: u32,
    beside: u32,
}

impl<'a> Page<'a> {
    fn new(pack: &'a vellium_assets::Pack, style: &str) -> Self {
        let (send, updates) = resource_channel();
        let url = "https://app.test/index.html".parse().unwrap();
        let engine = StaticDocument::from_pack(pack, url, send).unwrap();
        let mut edits = Edits::new();
        let port = edits.element(BODY, "div", &[("class", "port")]);
        edits.element(port, "div", &[("style", "height: 60px")]);
        let anchor = edits.element(port, "div", &[("class", "anchor")]);
        edits.element(port, "div", &[("style", "height: 600px")]);
        let beside = edits.element(BODY, "div", &[("class", "box"), ("style", style)]);
        Self {
            engine,
            _updates: updates,
            edits,
            port,
            anchor,
            beside,
        }
    }

    fn place(&mut self) -> [f32; 2] {
        self.edits.flush(&mut [&mut self.engine]);
        let rect = measure_element(&mut self.engine, self.beside).0;
        [rect[0], rect[1]]
    }

    fn scroll(&mut self, y: f32) -> [f32; 2] {
        self.edits
            .record(Opcode::ScrollTo, self.port, 0, y.to_bits());
        self.place()
    }

    fn is_hidden(&self) -> bool {
        let shown = |fragment: &&Fragment| fragment.owner == NodeId::from_raw(self.beside);
        let nodes = &self.engine.snapshot().0.nodes;
        let fragment = nodes.values().find(shown).unwrap();
        fragment.style.properties.clip_rect.is_some()
    }
}

#[test]
fn a_box_follows_its_anchor_where_that_scrolls() {
    let pack = Fixture::new(CSS).pack();
    let mut page = Page::new(&pack, "position-area: right");
    assert_eq!(page.place(), [50.0, 65.0]);
    assert_eq!(page.scroll(40.0), [50.0, 25.0]);
    assert!(!page.is_hidden());
    // The anchor is out of sight, and the box with it.
    assert_eq!(page.scroll(80.0), [50.0, -15.0]);
    assert!(page.is_hidden());
    assert_eq!(page.scroll(79.0), [50.0, -14.0]);
    assert!(!page.is_hidden());
    // Only the default anchor counts with where it is scrolled to.
    let mut page = Page::new(
        &pack,
        "position-anchor: auto; left: anchor(--a right); top: anchor(--a top)",
    );
    assert_eq!(page.place(), [50.0, 60.0]);
    assert_eq!(page.scroll(40.0), [50.0, 60.0]);
}

#[test]
fn a_fixed_box_follows_a_new_page_that_scrolls() {
    let css = format!("{CSS} html {{ overflow-y: scroll }} body {{ height: 2000px }}");
    let pack = Fixture::new(&css).pack();
    let mut page = Page::new(&pack, "position: fixed; position-area: right");
    page.edits
        .record(Opcode::ScrollTo, 1, 0, 40.0_f32.to_bits());
    assert_eq!(page.place(), [50.0, 25.0]);
}

#[test]
fn a_box_keeps_a_fallback_for_as_long_as_that_fits() {
    let pack = Fixture::new(CSS).pack();
    let style = "position-area: top; position-try-fallbacks: flip-block; height: 50px";
    let mut page = Page::new(&pack, style);
    assert_eq!(page.place(), [10.0, 10.0]);
    assert_eq!(page.scroll(40.0), [10.0, 40.0]);
    // There is room above again, but there is below as well.
    assert_eq!(page.scroll(0.0), [10.0, 80.0]);
    page.edits.text(page.beside, "x");
    assert_eq!(page.place(), [10.0, 80.0]);
    page.edits
        .inline_style(page.beside, "position-try-fallbacks", "flip-block, right");
    assert_eq!(page.place(), [10.0, 10.0]);
}

#[test]
fn a_box_follows_an_anchor_that_changes() {
    let pack = Fixture::new(CSS).pack();
    let mut page = Page::new(&pack, "position-area: right");
    assert_eq!(page.place(), [50.0, 65.0]);
    page.edits.inline_style(page.anchor, "margin-left", "7px");
    assert_eq!(page.place(), [57.0, 65.0]);
    page.edits
        .inline_style(page.anchor, "transform", "translate(0px, 5px)");
    assert_eq!(page.place(), [57.0, 70.0]);
    page.edits.inline_style(page.anchor, "anchor-name", "none");
    assert_eq!(page.place(), [0.0, 100.0]);
    page.edits.inline_style(page.port, "anchor-name", "--a");
    assert_eq!(page.place(), [200.0, 45.0]);
}

#[test]
fn a_box_follows_the_rules_for_its_fallbacks() {
    let pack = Fixture::new(CSS).pack();
    let style = "position-area: top; position-try-fallbacks: --x; height: 90px";
    let mut page = Page::new(&pack, style);
    // Without the rule it goes on over its anchor.
    assert_eq!(page.place(), [10.0, 0.0]);
    let rule = "@position-try --x { position-area: right }";
    let sheet = page.edits.create_sheet(rule);
    page.edits.record(Opcode::AdoptSheet, 1, sheet, 0);
    assert_eq!(page.place(), [50.0, 25.0]);
    let rule = page
        .edits
        .string("@position-try --x { position-area: bottom }");
    page.edits.record(Opcode::SheetInsert, sheet, 1, rule);
    assert_eq!(page.place(), [10.0, 80.0]);
}

#[test]
fn a_popover_is_beside_what_opened_it() {
    let pack = Fixture::new(CSS).pack();
    let mut page = Page::new(&pack, "position-area: right; position-anchor: auto");
    assert_eq!(page.place(), [0.0, 100.0]);
    page.edits
        .record(Opcode::SetInvoker, page.beside, page.anchor, 0);
    assert_eq!(page.place(), [50.0, 65.0]);
    page.edits.record(Opcode::SetInvoker, page.beside, 0, 0);
    assert_eq!(page.place(), [0.0, 100.0]);
}

#[test]
fn a_box_only_shows_with_its_anchor_if_it_says_so() {
    let pack = Fixture::new(CSS).pack();
    let style = "position-area: right; position-visibility: anchor-valid";
    let mut page = Page::new(&pack, style);
    page.place();
    assert!(!page.is_hidden());
    page.edits.inline_style(page.anchor, "anchor-name", "none");
    page.place();
    assert!(page.is_hidden());
}

#[test]
fn the_last_of_the_anchors_with_a_name_counts() {
    // What comes after the content of a box comes after all that is in it.
    for (css, place) in [
        (
            "body::after { content: 'x'; anchor-name: --a }",
            [0.0, 100.0],
        ),
        (
            ".port::before { content: 'x'; anchor-name: --a }",
            [0.0, 80.0],
        ),
        (
            ".anchor::after, .anchor::before { content: 'x'; display: block; anchor-name: --a }",
            [0.0, 80.0],
        ),
    ] {
        let pack = Fixture::new(&format!("{CSS} body {{ line-height: 20px }} {css}")).pack();
        let style = "position-anchor: auto; left: anchor(--a left); top: anchor(--a top)";
        let mut page = Page::new(&pack, style);
        // An inline box starts where its font does, a pixel or so into the line.
        let [x, y] = page.place();
        assert!(x == place[0] && (y - place[1]).abs() < 2.0, "{y} {css}");
    }
}

/// An inline box is all of its parts together, but for those without any area.
/// If none has any, the last one counts.
#[test]
fn an_empty_block_in_an_empty_inline_box_is_its_place() {
    let css = "body { margin: 8px; font: 15px/18px monospace }
        .anchor { anchor-name: --a }
        .box { position: fixed; position-anchor: --a; top: anchor(bottom); left: anchor(left) }";
    let pack = Fixture::new(css).pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = Edits::new();
    let around = edits.element(BODY, "div", &[]);
    edits.text(around, "a");
    let anchor = edits.element(around, "span", &[("class", "anchor")]);
    let beside = edits.element(BODY, "div", &[("class", "box")]);
    let mut place = |edits: &mut Edits| {
        edits.flush(&mut [&mut engine]);
        let rect = measure_element(&mut engine, beside).0;
        [rect[0], rect[1]]
    };
    assert!(place(&mut edits)[0] > 8.0);
    edits.element(anchor, "div", &[]);
    assert_eq!(place(&mut edits), [8.0, 26.0]);
}

/// It goes by the first one, which the later box comes after.
#[test]
fn a_box_shows_beside_its_anchor_whatever_comes_after_it() {
    let pack = Fixture::new(CSS).pack();
    let mut page = Page::new(&pack, "position-area: right");
    let style = "position: absolute; overflow: hidden; height: 0";
    let later = page.edits.element(BODY, "div", &[("style", style)]);
    let anchor = [("class", "anchor")];
    page.edits.element(later, "div", &anchor);
    assert_eq!(page.place(), [50.0, 65.0]);
    assert!(!page.is_hidden());
}
