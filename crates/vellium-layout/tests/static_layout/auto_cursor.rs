// SPDX-License-Identifier: MIT
//! What `cursor: auto` is at a point. The answers are those of Chromium 159.
use vellium_types::{NodeId, Point, engine::DocumentEngine, fragment::Cursor};

use super::{
    Fixture,
    inline_tests::{Page, build},
};

const CSS: &str = "@font-face { font-family: Sans; src: url(/sans.woff2) }
    body { margin: 0; font: 16px/40px Sans } p, div { margin: 0 } p { padding-left: 20px }
    .none { user-select: none } .text { user-select: text } .auto { cursor: auto }";

/// Asks for the element `x` at the place that `at` makes of its first text.
fn ask(markup: &str, at: impl Fn([f32; 4]) -> (f32, f32)) -> bool {
    let mut fixture = Fixture::new(CSS);
    let built = build(&mut fixture, markup);
    let pack = fixture.pack();
    let mut page = Page::open(&pack, built);
    let rect = page.text_rects(0)[0];
    let (x, y) = at([rect.origin.x, rect.origin.y, rect.max_x(), rect.max_y()]);
    let hit = NodeId::from_raw(page.ids["x"]);
    match page.engine.auto_cursor(hit, Point { x, y }) {
        Cursor::Text => true,
        Cursor::Default => false,
        cursor => panic!("{cursor:?}"),
    }
}

#[test]
fn text_to_select_has_the_cursor_of_text() {
    for (markup, is_text) in [
        (r#"<p id="x">some text</p>"#, true),
        (r#"<p><b><i id="x">some</i></b> text</p>"#, true),
        (r#"<label id="x" class="auto">label</label>"#, true),
        (r#"<label id="x">label</label>"#, false),
        (r##"<a id="x" class="auto" href="#">link</a>"##, true),
        (r#"<p id="x" class="none">none</p>"#, false),
        (r#"<div class="none"><p id="x">none</p></div>"#, false),
        (
            r#"<div class="none"><p id="x" class="text">text</p></div>"#,
            true,
        ),
        (r#"<p id="x" style="user-select: all">all</p>"#, true),
        (r#"<div inert=""><p id="x">inert</p></div>"#, false),
        (r#"<p id="x" draggable="true">card</p>"#, false),
        (r#"<button id="x" class="auto">press</button>"#, false),
        (
            r#"<button class="auto"><b id="x">press</b></button>"#,
            false,
        ),
        (
            r#"<button class="auto"><b id="x" class="text">press</b></button>"#,
            true,
        ),
        (
            r#"<div contenteditable=""><p id="x" class="none">edit</p></div>"#,
            true,
        ),
        (
            r#"<div class="none"><p id="x" contenteditable="">edit</p></div>"#,
            true,
        ),
        (
            r#"<div contenteditable=""><p id="x" contenteditable="false">island</p></div>"#,
            true,
        ),
        (
            r#"<div contenteditable=""><p id="x" class="none" contenteditable="false">island</p></div>"#,
            false,
        ),
    ] {
        let middle = |[left, top, right, bottom]: [f32; 4]| {
            (f32::midpoint(left, right), f32::midpoint(top, bottom))
        };
        assert_eq!(ask(markup, middle), is_text, "{markup}");
    }
}

#[test]
fn beside_text_only_editable_content_has_the_cursor_of_text() {
    let plain = r#"<p id="x">some text</p>"#;
    let editable = r#"<p id="x" contenteditable="">some text</p>"#;
    type Place = fn([f32; 4]) -> (f32, f32);
    let places: [(Place, bool); 7] = [
        (|[left, top, ..]| (left + 1.0, top + 1.0), true),
        (|[left, top, ..]| (left - 1.0, top + 1.0), false),
        (|[left, top, ..]| (left + 1.0, top - 1.0), false),
        (|[left, _, _, bottom]| (left + 1.0, bottom - 1.0), true),
        (|[left, _, _, bottom]| (left + 1.0, bottom + 1.0), false),
        (|[_, top, right, _]| (right - 1.0, top + 1.0), true),
        (|[_, top, right, _]| (right + 200.0, top + 1.0), false),
    ];
    for (index, (place, is_text)) in places.into_iter().enumerate() {
        assert_eq!(ask(plain, place), is_text, "{index}");
        assert!(ask(editable, place), "{index}");
    }
    // Text that the mouse goes through is not part of what is under it.
    let passed = r#"<p id="x"><b style="pointer-events: none">some</b> text</p>"#;
    assert!(!ask(passed, places[0].0));
    // Between two lines, and on text that sits below its line.
    let lines = r#"<p id="x" style="width: 60px">some text</p>"#;
    assert!(!ask(lines, |[left, _, _, bottom]| (
        left + 1.0,
        bottom + 10.0
    )));
    assert!(ask(lines, |[left, top, ..]| (left + 1.0, top + 41.0)));
    let moved = r#"<p><b id="x" style="position: relative; top: 30px">some</b></p>"#;
    assert!(ask(moved, places[0].0));
    assert!(!ask(moved, |[left, top, ..]| (left + 1.0, top - 29.0)));
}

#[test]
fn a_field_has_the_cursor_of_text_while_it_can_be_edited() {
    let markup = |control: &str| format!(r#"<p>some</p><p style="cursor: auto">{control}</p>"#);
    for (control, is_text) in [
        (r#"<input id="x" class="auto"></input>"#, true),
        (r#"<input id="x"></input>"#, true),
        (r#"<input id="x" class="auto" disabled=""></input>"#, false),
        (r#"<input id="x" class="auto" readonly=""></input>"#, false),
        (r#"<input id="x" class="auto" type="range"></input>"#, false),
        (r#"<textarea id="x" class="auto"></textarea>"#, true),
        (r#"<select id="x" class="auto"></select>"#, false),
    ] {
        let inside = |[left, top, ..]: [f32; 4]| (left + 5.0, top + 40.0);
        assert_eq!(ask(&markup(control), inside), is_text, "{control}");
    }
}
