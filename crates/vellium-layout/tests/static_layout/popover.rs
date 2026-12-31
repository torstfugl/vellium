// SPDX-License-Identifier: MIT
//! Popovers: the user agent stylesheet hides a closed popover and centers an
//! open one, and the top layer puts open popovers above everything else.

use vellium_types::{
    engine::DocumentEngine,
    fragment::FragmentKind,
    journal::{ElementState, Opcode},
};

use super::{BODY, Fixture, layout};

/// A page with one popover and one ordinary box, the popover open or not.
fn page(open: bool) -> (vellium_assets::Pack, u32) {
    let mut fixture = Fixture::new("body { margin: 0 } #box { width: 50px; height: 40px }");
    let popover = fixture.element(BODY, "div", &[("id", "pop"), ("popover", "manual")]);
    fixture.text(popover, "hello");
    if open {
        fixture
            .journal
            .record(
                Opcode::SetState,
                0,
                popover,
                ElementState::POPOVER_OPEN.bits(),
                ElementState::POPOVER_OPEN.bits(),
            )
            .unwrap();
    }
    fixture.element(BODY, "div", &[("id", "box")]);
    (fixture.pack(), popover)
}

#[test]
fn a_closed_popover_is_not_rendered() {
    let (pack, popover) = page(false);
    let tree = layout(&pack);
    assert!(
        tree.nodes
            .values()
            .all(|fragment| fragment.owner.raw() != popover),
        "a closed popover has no box"
    );
}

#[test]
fn an_open_popover_is_a_fixed_box_centered_in_the_viewport() {
    let (pack, popover) = page(true);
    let tree = layout(&pack);
    let fragment = super::find(&tree, popover);
    let viewport = super::VIEWPORT;
    let rect = fragment.border_box;
    // Border and padding are around the text, and the box is shrink-to-fit.
    assert!(rect.size.width > 0.0 && rect.size.width < 200.0, "{rect:?}");
    assert!(
        rect.size.height > 0.0 && rect.size.height < 100.0,
        "{rect:?}"
    );
    let left = rect.origin.x;
    let right = viewport.width - rect.max_x();
    let top = rect.origin.y;
    let bottom = viewport.height - rect.max_y();
    assert!((left - right).abs() < 1.0, "centered across: {rect:?}");
    assert!((top - bottom).abs() < 1.0, "centered down: {rect:?}");
    let border = fragment.border;
    assert_eq!(border.left, 3.0, "`border: solid` is medium wide");
}

fn set_open(fixture: &mut Fixture, id: u32, open: bool) {
    let bit = ElementState::POPOVER_OPEN.bits();
    fixture
        .journal
        .record(Opcode::SetState, 0, id, if open { bit } else { 0 }, bit)
        .unwrap();
}

#[test]
fn open_popovers_join_the_top_layer_in_the_order_they_opened() {
    let mut fixture = Fixture::new("body { margin: 0 }");
    let first = fixture.element(BODY, "div", &[("popover", "manual")]);
    let second = fixture.element(BODY, "div", &[("popover", "manual")]);
    let third = fixture.element(BODY, "div", &[("popover", "manual")]);
    let ordinary = fixture.element(BODY, "div", &[("style", "position: fixed; z-index: 99999")]);
    // Opened out of document order; the first one is closed and opened again.
    set_open(&mut fixture, third, true);
    set_open(&mut fixture, first, true);
    set_open(&mut fixture, second, true);
    set_open(&mut fixture, first, false);
    set_open(&mut fixture, first, true);
    let tree = layout(&fixture.pack());
    let order = |owner| super::find(&tree, owner).style.stacking.top_layer_order;
    assert_eq!(order(third), Some(0));
    assert_eq!(order(second), Some(2));
    assert_eq!(
        order(first),
        Some(3),
        "closing and opening again goes on top"
    );
    assert_eq!(order(ordinary), None);
}

/// A page of many lines with a popover, a field with an open popup in one of the
/// lines and a dialog among them does as much for each as a short page.
#[test]
fn what_opens_among_many_blocks_costs_as_much_as_among_a_few() {
    let css = "
        body { margin: 0; font: 15px/20px sans-serif } p { margin: 0 0 8px }
        #menu { padding: 9px; border: 1px solid } #menu.on { color: red }";
    let pack = Fixture::new(css).pack();
    let input = super::query_tests::input();
    let mut works = Vec::new();
    for count in [1000, 10_000] {
        let mut updated = super::accessibility::engine(&pack);
        let mut reference = super::accessibility::engine(&pack).with_full_layout(true);
        let mut edits = super::editor::Edits::new();
        let mut lines = Vec::new();
        let mut menus = Vec::new();
        for index in 0..count {
            let line = edits.element(BODY, "p", &[]);
            edits.text(line, &super::editor::sentence(index, 5));
            lines.push(line);
            if index == count / 2 {
                menus.push(edits.element(BODY, "div", &[("id", "menu"), ("popover", "manual")]));
                menus.push(edits.element(line, "div", &[("id", "menu"), ("popover", "manual")]));
            }
        }
        for &menu in &menus {
            for word in ["One", "Two"] {
                let item = edits.element(menu, "div", &[]);
                edits.text(item, word);
            }
        }
        let bit = ElementState::POPOVER_OPEN.bits();
        let mut work = Vec::new();
        for step in [
            "load",
            "open",
            "change",
            "edit beside",
            "close",
            "portal",
            "gone",
        ] {
            match step {
                "open" | "close" => {
                    for &menu in &menus {
                        let state = if step == "open" { bit } else { 0 };
                        edits.record(Opcode::SetState, menu, state, bit);
                    }
                }
                "change" => edits.attribute(menus[0], "class", "on"),
                "edit beside" => {
                    edits.text(lines[count / 2 + 3], "more");
                }
                "portal" => {
                    let portal = edits.create("div");
                    edits.attribute(portal, "style", "position: fixed; top: 9px");
                    edits.text(portal, "toast");
                    edits.insert(BODY, portal, 0);
                    menus.push(portal);
                }
                "gone" => edits.remove(BODY, menus.pop().unwrap()),
                _ => {}
            }
            edits.flush(&mut [&mut updated, &mut reference]);
            updated.update_layout(&input).unwrap();
            reference.update_layout(&input).unwrap();
            let shown = super::incremental::dump(updated.snapshot().0);
            let expected = super::incremental::dump(reference.snapshot().0);
            assert!(shown == expected, "{count} lines: {step}");
            let counts = updated.layout_counts();
            let laid_out = counts.layouts_recomputed + counts.segments_recomputed;
            assert!(step == "load" || laid_out < 60, "{count}, {step}: {counts}");
            assert!(
                step == "load" || counts.boxes_visited < 250,
                "{count}, {step}: {counts}"
            );
            work.push(laid_out);
        }
        works.push(work);
    }
    // A long page has a level of segments more.
    let near = |(short, long): (&u64, &u64)| short.abs_diff(*long) < 20;
    let mut pairs = works[0].iter().zip(&works[1]).skip(1);
    assert!(pairs.all(near), "{works:?}");
}

/// The static position after an empty block is below its margins, which the numbers
/// of Chromium show. Those that go out of the container move that as well.
#[test]
fn a_positioned_box_comes_after_the_margins_of_an_empty_block() {
    let cases: [(&str, &[&str], f32); 6] = [
        ("", &["height: 40px", "margin: 0 0 6px"], 46.0),
        (
            "",
            &["height: 40px; margin-bottom: 4px", "margin: 3px 0 9px"],
            49.0,
        ),
        (
            "",
            &["height: 40px; margin-bottom: 4px", "margin: -3px 0 9px"],
            46.0,
        ),
        (
            "",
            &[
                "height: 40px; margin-bottom: 4px",
                "margin: 12px 0 1px",
                "margin: 1px 0 20px",
            ],
            60.0,
        ),
        ("border-top: 1px solid", &["margin: 3px 0 9px"], 10.0),
        ("display: flow-root", &["margin: 3px 0 9px"], 9.0),
    ];
    for (style, blocks, expected) in cases {
        let mut fixture = Fixture::new("body { margin: 0 }");
        let around = fixture.element(BODY, "div", &[("style", style)]);
        for block in blocks {
            fixture.element(around, "div", &[("style", block)]);
        }
        let place = "position: absolute; width: 3px; height: 3px";
        let placed = fixture.element(around, "div", &[("style", place)]);
        fixture.element(around, "div", &[("style", "height: 4px; margin-top: 20px")]);
        let tree = layout(&fixture.pack());
        let at = super::find(&tree, placed).border_box.origin.y;
        assert_eq!(at, expected, "{style:?} {blocks:?}");
    }
}

#[test]
fn a_closed_popover_has_no_top_layer_place() {
    let mut fixture = Fixture::new("body { margin: 0 } [popover] { display: block }");
    let popover = fixture.element(BODY, "div", &[("popover", "manual")]);
    set_open(&mut fixture, popover, true);
    set_open(&mut fixture, popover, false);
    let tree = layout(&fixture.pack());
    assert_eq!(
        super::find(&tree, popover).style.stacking.top_layer_order,
        None
    );
}

/// What `showModal()` journals: the `open` attribute is set separately; the
/// state is these two bits.
fn set_modal(fixture: &mut Fixture, id: u32, open: bool) {
    let bits = ElementState::MODAL.bits() | ElementState::TOPMOST_MODAL.bits();
    fixture
        .journal
        .record(Opcode::SetState, 0, id, if open { bits } else { 0 }, bits)
        .unwrap();
}

#[test]
fn modal_dialogs_and_popovers_share_one_top_layer_order() {
    let mut fixture = Fixture::new("body { margin: 0 }");
    let popover = fixture.element(BODY, "div", &[("popover", "manual")]);
    let dialog = fixture.element(BODY, "dialog", &[("open", "")]);
    let later = fixture.element(BODY, "div", &[("popover", "manual")]);
    set_open(&mut fixture, popover, true);
    set_modal(&mut fixture, dialog, true);
    set_open(&mut fixture, later, true);
    let tree = layout(&fixture.pack());
    let order = |owner| super::find(&tree, owner).style.stacking.top_layer_order;
    assert_eq!(order(popover), Some(0));
    assert_eq!(order(dialog), Some(1), "the modal joined after the popover");
    assert_eq!(order(later), Some(2), "a popover shown over the modal");

    // The modal is not a top layer element once it closes, and an
    // `open` dialog that is not modal never was one.
    let mut fixture = Fixture::new("body { margin: 0 }");
    let plain = fixture.element(BODY, "dialog", &[("open", "")]);
    let closed = fixture.element(BODY, "dialog", &[("open", "")]);
    set_modal(&mut fixture, closed, true);
    set_modal(&mut fixture, closed, false);
    let tree = layout(&fixture.pack());
    assert_eq!(
        super::find(&tree, plain).style.stacking.top_layer_order,
        None
    );
    assert_eq!(
        super::find(&tree, closed).style.stacking.top_layer_order,
        None
    );
}

#[test]
fn a_modal_dialog_is_a_fixed_box_centered_in_the_viewport() {
    let mut fixture = Fixture::new("body { margin: 0 }");
    let dialog = fixture.element(
        BODY,
        "dialog",
        &[
            ("open", ""),
            ("style", "width: 100px; height: 60px; padding: 0; border: 0"),
        ],
    );
    let plain = fixture.element(
        BODY,
        "dialog",
        &[
            ("open", ""),
            ("style", "width: 100px; height: 60px; padding: 0; border: 0"),
        ],
    );
    set_modal(&mut fixture, dialog, true);
    let tree = layout(&fixture.pack());
    let viewport = super::VIEWPORT;
    let rect = super::find(&tree, dialog).border_box;
    assert!(
        (rect.origin.x - (viewport.width - 100.0) / 2.0).abs() < 1.0,
        "{rect:?}"
    );
    assert!(
        (rect.origin.y - (viewport.height - 60.0) / 2.0).abs() < 1.0,
        "{rect:?}"
    );
    // A non-modal open dialog stays in flow, centered across by its auto margins only.
    let flow = super::find(&tree, plain).border_box;
    assert!(flow.origin.y >= 0.0 && flow.origin.y < 100.0, "{flow:?}");
}

#[test]
fn a_dialog_that_is_a_showing_popover_is_rendered_without_the_open_attribute() {
    let mut fixture = Fixture::new("body { margin: 0 }");
    let shown = fixture.element(BODY, "dialog", &[("popover", "manual")]);
    let hidden = fixture.element(BODY, "dialog", &[("popover", "manual")]);
    let plain = fixture.element(BODY, "dialog", &[]);
    set_open(&mut fixture, shown, true);
    let tree = layout(&fixture.pack());
    let rendered = |owner| {
        tree.nodes
            .values()
            .any(|fragment| fragment.owner.raw() == owner)
    };
    assert!(
        rendered(shown),
        "a popover dialog that is showing has a box"
    );
    assert!(!rendered(hidden), "one that is not showing has none");
    assert!(!rendered(plain), "a closed dialog has none");
}

#[test]
fn the_viewport_contains_the_top_layer_inside_of_a_transformed_box() {
    let mut fixture = Fixture::new(
        "body { margin: 0 } #around { margin: 50px; width: 200px; transform: scale(0.5) }
         dialog { width: 100px; height: 60px; padding: 0; border: 0; transform: rotate(3deg) }",
    );
    let around = fixture.element(BODY, "div", &[("id", "around")]);
    let modal = fixture.element(around, "dialog", &[("open", "")]);
    let plain = fixture.element(around, "dialog", &[("open", "")]);
    set_modal(&mut fixture, modal, true);
    let tree = layout(&fixture.pack());
    let viewport = super::VIEWPORT;
    let rect = super::find(&tree, modal).border_box;
    let middle = [viewport.width / 2.0 - 50.0, viewport.height / 2.0 - 30.0];
    assert!((rect.origin.x - middle[0]).abs() < 1.0, "{rect:?}");
    assert!((rect.origin.y - middle[1]).abs() < 1.0, "{rect:?}");
    let backdrops: Vec<_> = tree
        .nodes
        .values()
        .filter(|fragment| fragment.kind == FragmentKind::Backdrop)
        .collect();
    let [backdrop] = backdrops[..] else {
        panic!("{} backdrops, {plain} has none", backdrops.len());
    };
    assert_eq!(backdrop.owner.raw(), modal);
    assert_eq!(backdrop.border_box.origin, Default::default());
    assert_eq!(backdrop.border_box.size, viewport);
}
