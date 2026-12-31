// SPDX-License-Identifier: MIT

use std::time::Instant;

use vellium_assets::Pack;
use vellium_journal::{BatchDecoder, BatchWriter};
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId, Point, Rect,
    engine::{
        Affinity, CaretPosition, DocumentEngine, FrameInput, HitSelection, Query, QueryValue,
        SelectMode,
    },
    fragment::{
        DecorationKind, Fragment, FragmentContent, FragmentKind, FragmentTree, PaintColor,
        PathCommand,
    },
    journal::{
        ElementState as State, FOCUS_PREVENT_SCROLL, Opcode, SELECTION_BACKWARD,
        SELECTION_KEEP_SCROLL, SELECTION_UPSTREAM,
    },
    render::{FrameTick, Viewport, resource_channel},
};

use super::{BODY, Fixture, VIEWPORT, apply, layout};
#[cfg(target_os = "macos")]
use super::{Cascade, LayoutEngine, Url, screen};

fn box_fragment(tree: &FragmentTree, owner: u32) -> &Fragment {
    tree.nodes
        .values()
        .find(|f| {
            f.owner.raw() == owner && matches!(f.kind, FragmentKind::Replaced | FragmentKind::Box)
        })
        .unwrap()
}

fn glyphs(tree: &FragmentTree, owner: u32) -> Vec<u32> {
    tree.nodes
        .values()
        .filter(|f| f.owner.raw() == owner)
        .flat_map(|f| match &f.content {
            FragmentContent::Text(runs) => runs.as_ref(),
            _ => &[],
        })
        .flat_map(|run| run.glyphs.iter().map(|glyph| glyph.glyph_id))
        .collect()
}

fn frame() -> FrameInput<'static> {
    let now = Instant::now();
    FrameInput {
        tick: FrameTick {
            sequence: 1,
            vsync: now,
            present_at: now,
            commit_deadline: now,
            viewport: Viewport {
                css: VIEWPORT,
                device: [640, 480],
                scale: 1.0,
                epoch: 1,
            },
        },
        media: Default::default(),
        scroll: Default::default(),
    }
}

pub(super) fn decoder(pack: &Pack) -> BatchDecoder {
    let document = pack.document().unwrap();
    let mut decoder = BatchDecoder::new(document.id).unwrap();
    for bytes in document.batches() {
        decoder.validate(bytes).unwrap().commit();
    }
    decoder
}

fn caret(engine: &mut StaticDocument<'_>, field: u32, offset: u32) -> Rect {
    let QueryValue::Rect(rect) = engine
        .query(&frame(), Query::CaretRect(NodeId::from_raw(field), offset))
        .unwrap()
    else {
        panic!("expected caret rect")
    };
    rect
}

#[test]
fn paints_preedit_and_selection_and_round_trips_utf16_positions() {
    let mut fixture = Fixture::new("
        body { margin: 0 }
        input { font: 20px monospace; width: 200px; caret-color: green; transform: translate(7px, 9px) }
        input::selection { background-color: red; color: yellow }
    ");
    let field = fixture.element(BODY, "input", &[("value", "A😀BC")]);
    let empty = fixture.element(BODY, "textarea", &[("placeholder", "Write here")]);
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let mut journal = decoder(&pack);
    let mut writer = BatchWriter::new();
    writer
        .record(Opcode::SetSelection, SELECTION_BACKWARD, field, 1, 3)
        .unwrap();
    writer
        .record(Opcode::SetValue, 0, field, "A😀BC", 0)
        .unwrap();
    writer
        .record(Opcode::Focus, 0, field, FOCUS_PREVENT_SCROLL, 0)
        .unwrap();
    apply(&mut engine, &mut journal, writer);

    let start = caret(&mut engine, field, 1);
    let end = caret(&mut engine, field, 3);
    assert!(start.origin.y >= 9.0 && start.origin.x >= 7.0);
    assert!(end.origin.x > start.origin.x + 6.0);
    let offset = |engine: &mut StaticDocument<'_>, rect: Rect| {
        engine
            .query(
                &frame(),
                Query::CaretInField(
                    NodeId::from_raw(field),
                    Point {
                        x: rect.origin.x,
                        y: rect.origin.y + rect.size.height / 2.0,
                    },
                ),
            )
            .unwrap()
    };
    assert_eq!(
        offset(&mut engine, start),
        caret_in(field, 1, Affinity::Downstream)
    );
    assert_eq!(
        offset(&mut engine, end),
        caret_in(field, 3, Affinity::Downstream)
    );
    let has_fill = |tree: &FragmentTree, color| {
        tree.nodes.values().any(|fragment| {
            fragment.owner.raw() == field
                && matches!(&fragment.content, FragmentContent::EditingRect(fill) if *fill == color)
        })
    };
    assert!(has_fill(
        engine.snapshot().0,
        PaintColor::srgb(1.0, 0.0, 0.0, 1.0)
    ));
    assert!(engine.snapshot().0.nodes.values().any(|fragment| {
        fragment.owner.raw() == field
            && fragment.style.art.color == PaintColor::srgb(1.0, 1.0, 0.0, 1.0)
            && matches!(&fragment.content, FragmentContent::Text(runs) if runs.iter().any(|run| !run.glyphs.is_empty()))
    }));
    let base = glyphs(engine.snapshot().0, field);

    let mut writer = BatchWriter::new();
    writer
        .record(Opcode::SetPreedit, 0, field, "xy", 1)
        .unwrap();
    writer
        .record(Opcode::SetValue, 0, field, "A😀BC", 0)
        .unwrap();
    apply(&mut engine, &mut journal, writer);
    let cursor = caret(&mut engine, field, 1);
    assert!(cursor.origin.x > start.origin.x);
    assert_eq!(
        offset(&mut engine, cursor),
        caret_in(field, 1, Affinity::Downstream)
    );
    let tree = engine.snapshot().0;
    assert_ne!(glyphs(tree, field), base);
    assert!(has_fill(
        tree,
        PaintColor::srgb(0.0, 128.0 / 255.0, 0.0, 1.0)
    ));
    assert!(
        tree.nodes
            .values()
            .any(|fragment| matches!(&fragment.content,
        FragmentContent::Text(runs) if runs.iter().flat_map(|r| r.decoration_spans.iter())
            .any(|span| span.kind == DecorationKind::Underline)))
    );

    let mut writer = BatchWriter::new();
    writer.record(Opcode::SetPreedit, 0, field, "", 0).unwrap();
    apply(&mut engine, &mut journal, writer);
    assert_eq!(caret(&mut engine, field, 1), start);
    assert_eq!(glyphs(engine.snapshot().0, field), base);
    let empty_caret = caret(&mut engine, empty, 0);
    assert!(empty_caret.size.height > 0.0);
    assert_eq!(
        engine
            .query(
                &frame(),
                Query::CaretInField(
                    NodeId::from_raw(empty),
                    Point {
                        x: empty_caret.origin.x + 24.0,
                        y: empty_caret.origin.y + 4.0,
                    }
                )
            )
            .unwrap(),
        caret_in(empty, 0, Affinity::Downstream)
    );
}

/// The numbers of Chromium, which counts no room for the caret.
#[test]
fn a_field_scrolls_as_far_as_its_text() {
    let mut fixture = Fixture::new(
        "@font-face { font-family: Sans; src: url(/sans.woff2) }
         body { margin: 0 }
         input { width: 100px; padding: 0; border: 0; font: 16px Sans }",
    );
    let cases = [
        ("a long line of text that does not fit in there", 293.0),
        ("abcdefghijklmnop", 125.0),
        ("WWWWWWWWWWWW", 181.0),
        ("iiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiiii", 124.0),
        ("the quick brown fox jumps", 185.0),
        ("Hello, wide world! 0123456789", 219.0),
        ("fits", 100.0),
    ];
    let fields = cases.map(|(value, _)| fixture.element(BODY, "input", &[("value", value)]));
    let pack = fixture.pack_with_assets(&[("/sans.woff2", 5, super::inline_tests::SANS)]);
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut journal = decoder(&pack);
    for (field, (value, width)) in fields.into_iter().zip(cases) {
        let end = value.len() as u32;
        let mut writer = BatchWriter::new();
        (writer.record(Opcode::SetSelection, 0, field, end, end)).unwrap();
        (writer.record(Opcode::Focus, 0, field, FOCUS_PREVENT_SCROLL, 0)).unwrap();
        apply(&mut engine, &mut journal, writer);
        let last = caret(&mut engine, field, end);
        let input = box_fragment(engine.snapshot().0, field);
        let scroll = input.scroll.as_deref().unwrap();
        assert_eq!(scroll.content.size.width, width, "{value}");
        // It scrolls to its end, where the caret still shows.
        assert_eq!(scroll.offset.x, width - 100.0, "{value}");
        assert!(
            last.max_x() <= scroll.scrollport.max_x() + 0.01,
            "{value}: {last:?}"
        );
    }
}

#[test]
fn reveals_the_caret_in_scrolled_inputs_and_wrapped_textareas() {
    let mut fixture = Fixture::new(
        "
        body { margin: 0 }
        input, textarea { width: 95px; height: 34px; font: 16px/18px monospace }
        textarea { box-sizing: border-box }
    ",
    );
    let input = fixture.element(BODY, "input", &[]);
    let textarea = fixture.element(BODY, "textarea", &[]);
    let unwrapped = fixture.element(BODY, "textarea", &[("wrap", "off")]);
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let mut journal = decoder(&pack);
    let value = "one two three four five six seven eight nine ten";
    let end = value.len() as u32;
    for (field, want_horizontal) in [(input, true), (textarea, false), (unwrapped, true)] {
        let mut writer = BatchWriter::new();
        writer.record(Opcode::SetValue, 0, field, value, 0).unwrap();
        writer
            .record(Opcode::SetSelection, 0, field, end, end)
            .unwrap();
        writer
            .record(Opcode::Focus, 0, field, FOCUS_PREVENT_SCROLL, 0)
            .unwrap();
        apply(&mut engine, &mut journal, writer);
        let last = caret(&mut engine, field, end);
        let scroll = box_fragment(engine.snapshot().0, field)
            .scroll
            .as_deref()
            .unwrap();
        assert!(scroll.generation > 0);
        assert_eq!(scroll.offset.x > 0.0, want_horizontal);
        if !want_horizontal {
            assert!(scroll.offset.y > 0.0);
        }
        assert!(last.max_x() <= scroll.scrollport.max_x() + 0.01);
        assert!(
            if last.size.height <= scroll.scrollport.size.height {
                last.max_y() <= scroll.scrollport.max_y() + 0.01
            } else {
                last.origin.y < scroll.scrollport.max_y()
                    && last.max_y() > scroll.scrollport.origin.y
            },
            "{field}: caret {last:?} exceeded {scroll:?}"
        );
        assert_eq!(
            engine
                .query(
                    &frame(),
                    Query::CaretInField(
                        NodeId::from_raw(field),
                        Point {
                            x: last.origin.x,
                            y: last.origin.y + last.size.height / 2.0,
                        }
                    )
                )
                .unwrap(),
            caret_in(field, end, Affinity::Downstream)
        );

        let mut writer = BatchWriter::new();
        writer.record(Opcode::ScrollTo, 0, field, 0, 0).unwrap();
        apply(&mut engine, &mut journal, writer);
        let first = caret(&mut engine, field, 0);
        let last = caret(&mut engine, field, end);
        if want_horizontal {
            assert!(last.origin.x > first.origin.x + 100.0);
        } else {
            assert!(last.origin.y > first.origin.y + 36.0);
        }
    }
}

#[test]
fn measures_control_intrinsic_sizes_and_respects_appearance_none() {
    let mut fixture = Fixture::new(
        "
        body { margin: 0 }
        .row { display: flex; align-items: start; gap: 6px }
        .custom { appearance: none; width: 38px; height: 17px; border: 1px solid red }
    ",
    );
    let row = fixture.element(BODY, "div", &[("class", "row")]);
    let input = fixture.element(row, "input", &[("value", "Hello")]);
    let smaller = fixture.element(row, "input", &[("size", "10")]);
    let button = fixture.element(row, "button", &[]);
    fixture.text(button, "Action");
    let checkbox = fixture.element(row, "input", &[("type", "checkbox"), ("checked", "")]);
    let radio = fixture.element(row, "input", &[("type", "radio")]);
    let custom = fixture.element(
        row,
        "input",
        &[("type", "checkbox"), ("checked", ""), ("class", "custom")],
    );
    let plain = fixture.element(
        row,
        "input",
        &[("type", "radio"), ("style", "appearance:none")],
    );
    let select = fixture.element(BODY, "select", &[]);
    let option = fixture.element(select, "option", &[]);
    fixture.text(option, "First");
    let wide_option = fixture.element(select, "option", &[]);
    fixture.text(wide_option, "Longer Option");
    let tree = layout(&fixture.pack());
    let size = |id| {
        let r = box_fragment(&tree, id).border_box;
        (r.size.width, r.size.height)
    };
    assert_eq!(size(checkbox), (13.0, 13.0));
    assert_eq!(size(radio), (13.0, 13.0));
    assert_eq!(size(custom), (38.0, 17.0));
    assert_eq!(size(plain), (0.0, 0.0));
    assert!(matches!(
        box_fragment(&tree, checkbox).content,
        FragmentContent::Svg(_)
    ));
    assert!(matches!(
        box_fragment(&tree, custom).content,
        FragmentContent::None
    ));
    let (w, h) = size(input);
    let (w_small, h_small) = size(smaller);
    #[cfg(target_os = "macos")]
    assert_eq!((w, w_small), (153.0, 83.0));
    // Pinned Chromium 159.0.8154.6 on Windows x64 (13.3333px Arial).
    #[cfg(target_os = "windows")]
    assert_eq!((w, w_small), (177.0, 107.0));
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    assert!(
        (183.0..=187.0).contains(&w) && (103.0..=107.0).contains(&w_small),
        "{w}, {w_small}"
    );
    assert_eq!((h, h_small), (21.0, 21.0));
    let (w, h) = size(button);
    assert!(
        (52.0..=54.0).contains(&w) && (20.0..=22.0).contains(&h),
        "{w}, {h}"
    );
    assert_eq!(size(select), (107.0, 19.0));
    assert_eq!(glyphs(&tree, select).len(), "First".len());
}

#[cfg(target_os = "macos")]
#[test]
fn matches_chromium_text_input_widths_across_sizes_and_fonts_on_macos() {
    // Expected border-box sizes measured directly in pinned Chromium
    // 159.0.8154.6 (`scripts/chromium-path.mjs`) via Playwright on macOS arm64.
    let mut fixture = Fixture::new(
        "
        body { margin: 0 }
        .row { display: flex; align-items: start; gap: 6px }
        .arial16 { font: 16px Arial }
        .helvetica { font: 13.3333px Helvetica }
    ",
    );
    let row = fixture.element(BODY, "div", &[("class", "row")]);
    let size5 = fixture.element(row, "input", &[("size", "5")]);
    let arial16_20 = fixture.element(row, "input", &[("class", "arial16")]);
    let arial16_5 = fixture.element(row, "input", &[("size", "5"), ("class", "arial16")]);
    let helv_20 = fixture.element(row, "input", &[("class", "helvetica")]);
    let helv_5 = fixture.element(row, "input", &[("size", "5"), ("class", "helvetica")]);
    let tree = layout(&fixture.pack());
    let size = |id| {
        let r = box_fragment(&tree, id).border_box;
        (r.size.width, r.size.height)
    };
    assert_eq!(size(size5), (48.0, 21.0));
    assert_eq!(size(arial16_20), (174.0, 24.0));
    assert_eq!(size(arial16_5), (54.0, 24.0));
    // Helvetica is in Blink's invalid-avg-char-width list, so widths fall back
    // to `'0'` advance with no extra max_char_width allowance.
    assert_eq!(size(helv_20).0, 157.0);
    assert_eq!(size(helv_5).0, 46.0);
}

#[cfg(target_os = "macos")]
fn layout_at_scale(pack: &Pack, scale: f32) -> FragmentTree {
    let media = screen(VIEWPORT.width, VIEWPORT.height, scale);
    let (mut document, _, mut cascade) = Cascade::from_pack(
        pack,
        Url::parse("https://app.test/index.html").unwrap(),
        media.clone(),
    )
    .unwrap();
    cascade.update(&mut document, media).unwrap();
    LayoutEngine::default().layout(&document, &cascade, VIEWPORT)
}

#[cfg(target_os = "macos")]
#[test]
fn matches_chromium_text_control_widths_for_generic_families_and_scales_on_macos() {
    // Border-box widths from pinned Chromium 159.0.8154.6 on macOS arm64,
    // launched with `--force-device-scale-factor`. Playwright's emulated
    // scale does not change them; a real display's does.
    let mut fixture = Fixture::new(
        "
        body { margin: 0 }
        .row { display: flex; align-items: start; gap: 6px; flex-wrap: wrap }
        .sans { font: 16px sans-serif }
        .serif { font: 16px serif }
        .mono { font: 16px monospace }
        textarea { overflow: hidden }
    ",
    );
    let row = fixture.element(BODY, "div", &[("class", "row")]);
    let ids = [
        fixture.element(row, "input", &[]),
        fixture.element(row, "input", &[("size", "100")]),
        fixture.element(row, "input", &[("class", "sans")]),
        fixture.element(row, "input", &[("class", "serif")]),
        fixture.element(row, "input", &[("class", "mono")]),
        fixture.element(row, "textarea", &[]),
    ];
    let pack = fixture.pack();
    for (scale, expected) in [
        (1.0, [153.0, 713.0, 174.0, 174.0, 212.0, 166.0]),
        (1.5, [146.667, 680.0, 174.667, 174.667, 205.333, 166.0]),
        (2.0, [147.0, 680.0, 175.0, 174.5, 205.0, 166.0]),
    ] {
        let tree = layout_at_scale(&pack, scale);
        let widths = ids.map(|id| box_fragment(&tree, id).border_box.size.width);
        assert!(
            widths
                .iter()
                .zip(expected)
                .all(|(width, expected): (&f32, f32)| (width - expected).abs() < 0.02),
            "at {scale}x: {widths:?}, Chromium {expected:?}"
        );
    }
}

#[cfg(target_os = "windows")]
#[test]
fn matches_chromium_text_input_widths_across_sizes_and_fonts_on_windows() {
    // Expected border-box widths measured directly in pinned Chromium
    // 159.0.8154.6 (`scripts/chromium-path.mjs`) via Playwright on Windows x64,
    // with the fonts Windows ships. Each is 'x' advance * size plus the head
    // x range minus the 'x' advance, plus 8px of padding and border.
    let mut fixture = Fixture::new(
        "
        body { margin: 0 }
        .row { display: flex; align-items: start; gap: 6px; flex-wrap: wrap }
        .arial16 { font: 16px Arial }
        .times { font: 13.3333px 'Times New Roman' }
        .consolas { font: 14px Consolas }
        .courier { font: 13.3333px 'Courier New' }
    ",
    );
    let row = fixture.element(BODY, "div", &[("class", "row")]);
    let cases = [
        ("", "5", 72.0),
        ("arial16", "20", 203.0),
        ("arial16", "5", 83.0),
        ("times", "20", 176.0),
        ("times", "5", 71.0),
        ("consolas", "20", 176.0),
        ("consolas", "5", 56.0),
        ("courier", "20", 170.0),
    ];
    let inputs: Vec<_> = cases
        .iter()
        .map(|(class, size, _)| fixture.element(row, "input", &[("class", class), ("size", size)]))
        .collect();
    let tree = layout(&fixture.pack());
    let widths: Vec<_> = inputs
        .iter()
        .map(|&id| box_fragment(&tree, id).border_box.size.width)
        .collect();
    let expected: Vec<_> = cases.iter().map(|case| case.2).collect();
    assert_eq!(widths, expected);
}

#[test]
fn authored_line_height_preserves_centered_control_baseline() {
    // Measured in pinned Chromium 159.0.8154.6 (`scripts/chromium-path.mjs`) on
    // macOS arm64: for `font: 14px/40px Arial; padding: 0; border: 0; appearance: none`
    // in `display: flex; align-items: baseline`, a 10x10 sibling box sits at
    // y = 15px (bottom / baseline = 25px) beside both `<input>` and
    // `<input type="submit">`.
    let mut fixture = Fixture::new(
        "
        body { margin: 0 }
        .row { display: flex; align-items: baseline }
        input {
            font: 14px/40px Arial, Liberation Sans, sans-serif;
            padding: 0;
            border: 0;
            margin: 0;
            appearance: none;
        }
        .marker { width: 10px; height: 10px }
    ",
    );
    let input_row = fixture.element(BODY, "div", &[("class", "row")]);
    let input = fixture.element(input_row, "input", &[("value", "A")]);
    let input_marker = fixture.element(input_row, "div", &[("class", "marker")]);

    let submit_row = fixture.element(BODY, "div", &[("class", "row")]);
    let submit = fixture.element(submit_row, "input", &[("type", "submit"), ("value", "A")]);
    let submit_marker = fixture.element(submit_row, "div", &[("class", "marker")]);

    let tree = layout(&fixture.pack());
    for (label, control, marker) in [
        ("input[type=text]", input, input_marker),
        ("input[type=submit]", submit, submit_marker),
    ] {
        let control_box = box_fragment(&tree, control).border_box;
        let marker_box = box_fragment(&tree, marker).border_box;
        assert_eq!(control_box.size.height, 40.0, "{label} height");
        // The 10x10 marker has no text, so its baseline is its bottom edge.
        // Its distance from the control's top equals the baseline vellium-layout reported.
        let baseline = (marker_box.origin.y + marker_box.size.height) - control_box.origin.y;
        assert!(
            (24.0..=26.0).contains(&baseline),
            "{label} baseline should include half-leading (~25px in Chromium), got {baseline}"
        );
        // The text fragment inside the 40px control must be vertically centered
        // by half-leading (~12px below the control's top), not pinned near y = 0.
        let text_fragment = tree
            .nodes
            .values()
            .find(|f| f.owner.raw() == control && matches!(f.content, FragmentContent::Text(_)))
            .unwrap();
        let text_offset = text_fragment.border_box.origin.y - control_box.origin.y;
        assert!(
            (10.0..=14.0).contains(&text_offset),
            "{label} inner text offset should be centered (~12px half-leading), got {text_offset}"
        );
    }
}

#[test]
fn shapes_set_value_and_masks_passwords_without_moving_following_boxes() {
    let mut fixture = Fixture::new(
        "
        body { margin: 0 }
        #row { display: flex; align-items: start; gap: 6px }
        input { width: 120px; font: 16px/19px Arial, Liberation Sans, sans-serif; appearance: none }
    ",
    );
    let row = fixture.element(BODY, "div", &[("id", "row")]);
    let input = fixture.element(row, "input", &[("value", "Old")]);
    let expected = fixture.element(row, "input", &[("value", "New!")]);
    let password = fixture.element(row, "input", &[("type", "password"), ("value", "gyp")]);
    let bullets = fixture.element(row, "input", &[("value", "•••")]);
    let pack = fixture.pack();
    let (sender, _receiver) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://forms.test/".parse().unwrap(), sender).unwrap();
    let mut decoder = decoder(&pack);
    let input_frame = frame();
    engine.update_layout(&input_frame).unwrap();
    let (before, _) = engine.snapshot();
    assert_eq!(glyphs(before, input).len(), 3);
    assert_eq!(glyphs(before, password), glyphs(before, bullets));
    let following = box_fragment(before, expected).border_box;
    let mut value = BatchWriter::new();
    value.record(Opcode::SetValue, 0, input, "New!", 0).unwrap();
    apply(&mut engine, &mut decoder, value);
    engine.update_layout(&input_frame).unwrap();
    let (updated, _) = engine.snapshot();
    assert_eq!(glyphs(updated, input), glyphs(updated, expected));
    assert_eq!(box_fragment(updated, expected).border_box, following);
    let mut value = BatchWriter::new();
    value.record(Opcode::SetValue, 0, input, "", 0).unwrap();
    apply(&mut engine, &mut decoder, value);
    engine.update_layout(&input_frame).unwrap();
    assert!(glyphs(engine.snapshot().0, input).is_empty());
}

#[test]
fn restyles_controls_that_become_valid_or_invalid() {
    let mut fixture = Fixture::new(
        "
        body { margin: 0 }
        input { appearance: none; border: 0; padding: 0; width: 20px; }
        input:valid { width: 31px; }
        input:invalid { width: 42px; }
        input:out-of-range { width: 53px; }
        input:user-invalid { width: 64px; }
        input:user-valid { width: 75px; }
        input:required { height: 9px; }
        input:optional { height: 7px; }
        form:invalid input + input { height: 5px; }
    ",
    );
    let form = fixture.element(BODY, "form", &[]);
    let input = fixture.element(form, "input", &[("type", "number"), ("required", "")]);
    let other = fixture.element(form, "input", &[("type", "hidden"), ("required", "")]);
    let other_text = fixture.element(form, "input", &[("readonly", "")]);
    let pack = fixture.pack();
    let (sender, _receiver) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://forms.test/".parse().unwrap(), sender).unwrap();
    let input_frame = frame();
    let mut decoder = decoder(&pack);
    engine.update_layout(&input_frame).unwrap();
    let mask = [State::INVALID, State::TOUCHED, State::OUT_OF_RANGE]
        .into_iter()
        .fold(0, |mask, bit| mask | bit.bits());
    for (state, width) in [
        (0, 31.0),
        (State::INVALID.bits(), 42.0),
        (State::INVALID.bits() | State::OUT_OF_RANGE.bits(), 53.0),
        (State::INVALID.bits() | State::TOUCHED.bits(), 64.0),
        (State::TOUCHED.bits(), 75.0),
    ] {
        let mut update = BatchWriter::new();
        let invalid = state & State::INVALID.bits();
        update
            .record(Opcode::SetState, 0, input, state, mask)
            .unwrap();
        update
            .record(Opcode::SetState, 0, form, invalid, State::INVALID.bits())
            .unwrap();
        apply(&mut engine, &mut decoder, update);
        engine.update_layout(&input_frame).unwrap();
        let (after, _) = engine.snapshot();
        let size = box_fragment(after, input).border_box.size;
        assert_eq!((size.width, size.height), (width, 9.0));
        // One that cannot be edited is neither valid nor invalid.
        let size = box_fragment(after, other_text).border_box.size;
        assert_eq!(size.width, 20.0);
        assert_eq!(size.height, if invalid == 0 { 7.0 } else { 5.0 });
    }
    let matches = |engine: &mut StaticDocument, id, selector| {
        let query = Query::Selector {
            scope: NodeId::from_raw(id),
            selector,
            mode: SelectMode::Match,
        };
        engine.query(&input_frame, query).unwrap() == QueryValue::Bool(true)
    };
    assert!(matches(&mut engine, other, ":optional"));
    assert!(!matches(&mut engine, other, ":valid, :invalid, :required"));
}

#[test]
fn restyles_control_pseudo_classes_from_masked_journal_state() {
    let mut fixture = Fixture::new(
        "
        body { margin: 0 }
        input { appearance: none; height: 15px; width: 20px; }
        input:hover { width: 31px; }
        input:active { width: 42px; }
        input:focus { width: 53px; }
        input:focus-visible { width: 64px; }
        input:checked { width: 75px; }
        input:disabled { width: 86px; }
        .group:has(> :checked) > button { color: red; }
    ",
    );
    let group = fixture.element(BODY, "div", &[("class", "group")]);
    let input = fixture.element(group, "input", &[("type", "checkbox"), ("checked", "")]);
    let sibling = fixture.element(group, "button", &[]);
    fixture.text(sibling, "Check");
    let pack = fixture.pack();
    let (sender, _receiver) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://forms.test/".parse().unwrap(), sender).unwrap();
    let input_frame = frame();
    let mut decoder = decoder(&pack);
    engine.update_layout(&input_frame).unwrap();
    let (before, _) = engine.snapshot();
    assert_eq!(box_fragment(before, input).border_box.size.width, 75.0);
    assert_eq!(
        box_fragment(before, sibling).style.art.color,
        PaintColor::srgb(1.0, 0.0, 0.0, 1.0)
    );
    let mask = [
        State::CHECKED,
        State::HOVER,
        State::ACTIVE,
        State::FOCUS,
        State::FOCUS_VISIBLE,
        State::DISABLED,
    ]
    .into_iter()
    .fold(0, |mask, bit| mask | bit.bits());
    for (state, selector, width) in [
        (State::default(), ":checked", 20.0),
        (State::HOVER, ":hover", 31.0),
        (State::ACTIVE, ":active", 42.0),
        (State::FOCUS, ":focus", 53.0),
        (State::FOCUS_VISIBLE, ":focus-visible", 64.0),
        (State::CHECKED, ":checked", 75.0),
        (State::DISABLED, ":disabled", 86.0),
    ] {
        let mut update = BatchWriter::new();
        update
            .record(Opcode::SetState, 0, input, state.bits(), mask)
            .unwrap();
        apply(&mut engine, &mut decoder, update);
        assert_eq!(
            engine
                .query(
                    &input_frame,
                    Query::Selector {
                        scope: NodeId::from_raw(input),
                        selector,
                        mode: SelectMode::Match,
                    }
                )
                .unwrap(),
            QueryValue::Bool(state.bits() != 0),
            "{selector}"
        );
        engine.update_layout(&input_frame).unwrap();
        let (after, _) = engine.snapshot();
        assert_eq!(
            box_fragment(after, input).border_box.size.width,
            width,
            "{selector}"
        );
        let expected_color = if state == State::CHECKED {
            PaintColor::srgb(1.0, 0.0, 0.0, 1.0)
        } else {
            PaintColor::BLACK
        };
        assert_eq!(
            box_fragment(after, sibling).style.art.color,
            expected_color,
            "{selector}"
        );
    }
}

#[test]
fn reapplies_disabled_state_to_fieldset_controls_outside_the_first_legend() {
    let mut fixture = Fixture::new(
        "
        input { box-sizing: border-box; width: 50px; }
        input:disabled { width: 90px; }
    ",
    );
    let fieldset = fixture.element(BODY, "fieldset", &[]);
    let first_legend = fixture.element(fieldset, "legend", &[]);
    let exempt = fixture.element(first_legend, "input", &[]);
    let second_legend = fixture.element(fieldset, "legend", &[]);
    let second = fixture.element(second_legend, "input", &[]);
    let control = fixture.element(fieldset, "input", &[]);
    let pack = fixture.pack();
    let (send, _receiver) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://forms.test/".parse().unwrap(), send).unwrap();
    let mut decoder = decoder(&pack);
    let frame = frame();
    engine.update_layout(&frame).unwrap();
    let width = |engine: &StaticDocument<'_>, id| {
        box_fragment(engine.snapshot().0, id).border_box.size.width
    };
    assert_eq!(width(&engine, control), 50.0);
    let mut update = BatchWriter::new();
    update
        .record(
            Opcode::SetState,
            0,
            fieldset,
            State::DISABLED.bits(),
            State::DISABLED.bits(),
        )
        .unwrap();
    apply(&mut engine, &mut decoder, update);
    engine.update_layout(&frame).unwrap();
    assert_eq!(
        [
            width(&engine, exempt),
            width(&engine, second),
            width(&engine, control)
        ],
        [50.0, 90.0, 90.0]
    );

    let mut update = BatchWriter::new();
    update
        .record(Opcode::Remove, 0, fieldset, second_legend, 0)
        .unwrap();
    update
        .record(Opcode::Insert, 0, fieldset, second_legend, first_legend)
        .unwrap();
    apply(&mut engine, &mut decoder, update);
    engine.update_layout(&frame).unwrap();
    assert_eq!(
        [
            width(&engine, exempt),
            width(&engine, second),
            width(&engine, control)
        ],
        [90.0, 50.0, 90.0]
    );
}

#[test]
fn native_select_uses_normal_line_height_with_layered_author_styles() {
    let mut fixture = Fixture::new(
        "
        @layer theme, utilities;
        @property --field-padding { syntax: '<length>'; inherits: false; initial-value: 6px }
        @layer theme {
            select { font: 14px/40px Arial; border: 1px solid oklch(.8 .01 255);
                     padding: var(--field-padding) 12px;
                     background: color-mix(in oklch, white 80%, black); }
        }
        @layer utilities { .plain { appearance: none } }
        ",
    );
    let menu = fixture.element(BODY, "select", &[]);
    let rtl = fixture.element(BODY, "select", &[("dir", "rtl")]);
    let plain = fixture.element(BODY, "select", &[("class", "plain")]);
    let list = fixture.element(BODY, "select", &[("size", "2")]);
    for select in [menu, rtl, plain, list] {
        let option = fixture.element(select, "option", &[]);
        fixture.text(option, "Engineer");
    }
    let pack = fixture.pack();
    let frame = frame();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    for (select, expected) in [(menu, "normal"), (plain, "40px"), (list, "40px")] {
        assert_eq!(
            engine
                .query(
                    &frame,
                    Query::ComputedStyle {
                        node: NodeId::from_raw(select),
                        pseudo: None,
                        property: "line-height",
                    },
                )
                .unwrap(),
            QueryValue::String(expected.to_owned())
        );
    }
    engine.update_layout(&frame).unwrap();
    let (tree, _) = engine.snapshot();
    assert_eq!(box_fragment(tree, menu).border_box.size.height, 32.0);
    assert_eq!(box_fragment(tree, plain).border_box.size.height, 54.0);
    assert_ne!(
        box_fragment(tree, menu).style.art.background_color,
        PaintColor::srgb(1.0, 1.0, 1.0, 1.0)
    );
    for (select, right) in [(menu, true), (rtl, false)] {
        let fragment = box_fragment(tree, select);
        let FragmentContent::Svg(geometry) = &fragment.content else {
            panic!("expected native select arrow");
        };
        let PathCommand::Line(tip) = geometry.paths[0].commands[1] else {
            panic!("expected arrow tip");
        };
        let x = fragment.border.left + fragment.padding.left + tip.x;
        let expected = if right {
            fragment.border_box.size.width - 9.0
        } else {
            9.0
        };
        assert_eq!(x, expected);
    }
}

#[test]
fn grid_normal_alignment_stretches_controls_and_preserves_explicit_alignment() {
    let mut fixture = Fixture::new(
        "
        form { display: grid; grid-template-columns: 220px; align-items: start }
        #start { justify-self: start }
        #wide { width: 70px }
        ",
    );
    let form = fixture.element(BODY, "form", &[]);
    let input = fixture.element(form, "input", &[]);
    let area = fixture.element(form, "textarea", &[]);
    let menu = fixture.element(form, "select", &[]);
    let option = fixture.element(menu, "option", &[]);
    fixture.text(option, "One");
    let check = fixture.element(form, "input", &[("type", "checkbox")]);
    let start = fixture.element(form, "input", &[("id", "start")]);
    let wide = fixture.element(form, "input", &[("id", "wide")]);
    let image = fixture.element(
        form,
        "img",
        &[("src", "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='40' height='20'/%3E")],
    );

    let tree = layout(&fixture.pack());
    let width = |owner| box_fragment(&tree, owner).border_box.size.width;
    for owner in [input, area, menu] {
        assert_eq!(width(owner), 220.0);
    }
    assert_eq!(width(check), 213.0);
    assert!(width(start) < 220.0);
    assert_eq!(width(wide), 78.0);
    assert_eq!(width(image), 40.0);
}

#[test]
fn editor_scroll_range_includes_end_padding_and_clamps_caret_reveal() {
    use vellium_types::engine::ScrollbarTheme;

    let mut fixture = Fixture::new(
        "
        @font-face { font-family: EditorFixture; src: url(/Ahem.ttf) }
        #preview { box-sizing: border-box; width: 220px; height: 100px;
                   padding: 16px; overflow: auto }
        #child { height: 150px; margin-bottom: 16px }
        textarea { box-sizing: border-box; width: 216.5px; height: 100px;
                   padding: 16px; border: 1px solid; font: 9px/20px EditorFixture }
        ",
    );
    let preview = fixture.element(BODY, "div", &[("id", "preview")]);
    fixture.element(preview, "div", &[("id", "child")]);
    let editor = fixture.element(BODY, "textarea", &[]);
    let pack = fixture.pack_with_assets(&[(
        "/Ahem.ttf",
        6,
        include_bytes!("../../../../tests/wpt/vendor/fonts/Ahem.ttf"),
    )]);
    // Each 19-glyph row is 171px in the packed font. The content area is
    // 182.5px with overlay scrollbars and 167.5px with the classic gutter.
    for (theme, gutter, client_width, extent) in [
        (ScrollbarTheme::Fluent, 15., 200, 832),
        (ScrollbarTheme::MacOverlay, 0., 215, 432),
    ] {
        let mut input = frame();
        input.media.scrollbars.theme = theme;
        let (send, _updates) = resource_channel();
        let mut engine =
            StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
                .unwrap();
        let mut journal = decoder(&pack);
        let value = ["1234567890123456789"; 20].join("\n");
        let end = value.len() as u32;
        let mut writer = BatchWriter::new();
        writer
            .record(Opcode::SetValue, 0, editor, value.as_str(), 0)
            .unwrap();
        writer
            .record(Opcode::SetSelection, 0, editor, end, end)
            .unwrap();
        writer
            .record(Opcode::Focus, 0, editor, FOCUS_PREVENT_SCROLL, 0)
            .unwrap();
        apply(&mut engine, &mut journal, writer);

        let mut metrics = |owner| match engine
            .query(&input, Query::BoxMetrics(NodeId::from_raw(owner)))
            .unwrap()
        {
            QueryValue::BoxMetrics(metrics) => metrics,
            value => panic!("unexpected metrics result: {value:?}"),
        };
        let preview_metrics = metrics(preview);
        assert_eq!(
            (preview_metrics.client_height, preview_metrics.scroll_height),
            (100, 198)
        );
        let editor_metrics = metrics(editor);
        assert_eq!(editor_metrics.client_width, client_width);
        assert_eq!(
            (editor_metrics.client_height, editor_metrics.scroll_height),
            (98, extent)
        );
        assert_eq!(editor_metrics.scroll_width, editor_metrics.client_width);
        let scroll = box_fragment(engine.snapshot().0, editor)
            .scroll
            .as_deref()
            .unwrap();
        assert_eq!(scroll.gutter.right, gutter);
        assert_eq!(scroll.scrollport.size.width, 214.5 - gutter);
        assert_eq!(scroll.offset.x, 0.0);
        assert!(scroll.offset.y > 0.0 && scroll.offset.y <= (extent - 98) as f32);
        assert_eq!(
            scroll.content.max_y() - scroll.scrollport.max_y(),
            (extent - 98) as f32
        );
    }
}

#[test]
fn hanging_textarea_spaces_do_not_expand_horizontal_overflow() {
    let mut fixture = Fixture::new(
        "textarea { width: 40px; height: 44px; padding: 0; border: 0; overflow: hidden;
                    font: 20px/20px 'Liberation Mono', monospace }",
    );
    let ltr = fixture.element(BODY, "textarea", &[("dir", "ltr")]);
    let rtl = fixture.element(BODY, "textarea", &[("dir", "rtl")]);
    let trailing = fixture.element(BODY, "textarea", &[]);
    let nowrap = fixture.element(BODY, "textarea", &[("wrap", "off")]);
    for (owner, text) in [
        (ltr, "A B C"),
        (rtl, "A B C"),
        (trailing, "AB    "),
        (nowrap, "AB    "),
    ] {
        fixture.text(owner, text);
    }
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let mut scroll_width = |owner| {
        let QueryValue::BoxMetrics(metrics) = engine
            .query(&frame(), Query::BoxMetrics(NodeId::from_raw(owner)))
            .unwrap()
        else {
            panic!("expected textarea box metrics");
        };
        assert_eq!(metrics.client_width, 40);
        metrics.scroll_width
    };
    for owner in [ltr, rtl, trailing] {
        assert_eq!(scroll_width(owner), 40);
    }
    assert!(scroll_width(nowrap) > 40);
}

#[test]
fn shows_the_resize_grip_that_the_computed_value_asks_for() {
    use vellium_types::fragment::ResizeGrip::{Left, Right};
    // The grip and the computed value in the pinned Chromium for each case.
    let cases = [
        ("textarea", "", Some(Right), "both"),
        ("textarea", "resize: none", None, "none"),
        ("textarea", "resize: vertical", Some(Right), "vertical"),
        ("textarea", "resize: inline", Some(Right), "inline"),
        ("textarea", "resize: block", Some(Right), "block"),
        ("textarea", "resize: sideways", Some(Right), "both"),
        ("textarea", "direction: rtl", Some(Left), "both"),
        ("textarea", "appearance: none", Some(Right), "both"),
        ("textarea", "overflow: hidden", Some(Right), "both"),
        ("textarea", "overflow: visible", Some(Right), "both"),
        ("textarea", "overflow: clip", None, "both"),
        ("div", "overflow: auto", None, "none"),
        ("div", "resize: both", None, "both"),
        ("div", "resize: both; overflow: clip", None, "both"),
        (
            "div",
            "resize: horizontal; overflow: hidden",
            Some(Right),
            "horizontal",
        ),
        (
            "div",
            "resize: both; overflow: auto; direction: rtl",
            Some(Left),
            "both",
        ),
    ];
    let mut fixture = Fixture::new("textarea, div { width: 90px; height: 40px }");
    let ids = cases.map(|(name, style, ..)| fixture.element(BODY, name, &[("style", style)]));
    let disabled = fixture.element(BODY, "textarea", &[("disabled", "")]);
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();
    engine.update_layout(&frame()).unwrap();
    let grip = |engine: &StaticDocument<'_>, owner| {
        box_fragment(engine.snapshot().0, owner)
            .style
            .box_paint
            .resize_grip
    };
    for ((name, style, expected, computed), owner) in cases.into_iter().zip(ids) {
        assert_eq!(grip(&engine, owner), expected, "{name} {style}");
        let value = engine
            .query(
                &frame(),
                Query::ComputedStyle {
                    node: NodeId::from_raw(owner),
                    pseudo: None,
                    property: "resize",
                },
            )
            .unwrap();
        assert_eq!(value, QueryValue::String(computed.into()), "{name} {style}");
    }
    assert_eq!(grip(&engine, disabled), Some(Right));

    let mut journal = decoder(&pack);
    let mut writer = BatchWriter::new();
    writer
        .record(Opcode::DefineAtom, 0, 1000, "resize", 3)
        .unwrap();
    writer
        .record(Opcode::SetStyle, 0, ids[0], 1000, "none")
        .unwrap();
    apply(&mut engine, &mut journal, writer);
    engine.update_layout(&frame()).unwrap();
    assert_eq!(grip(&engine, ids[0]), None);
}

#[test]
fn publishes_viewport_ime_caret_and_preedit_bounds_with_scroll_and_focus() {
    use vellium_types::journal::FOCUS_BLUR;

    let mut fixture = Fixture::new(
        "body { margin: 0 } div { height: 30px; overflow: auto; transform: translateX(10px) }
         textarea { display: block; margin-top: 20px; width: 160px; height: 60px;
                    font: 16px/20px monospace }",
    );
    let scroller = fixture.element(BODY, "div", &[]);
    let editor = fixture.element(scroller, "textarea", &[]);
    let button = fixture.element(BODY, "button", &[]);
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();
    let mut journal = decoder(&pack);

    engine.update_layout(&frame()).unwrap();
    assert_eq!(engine.snapshot().0.ime_area, None);

    let mut writer = BatchWriter::new();
    writer
        .record(Opcode::SetValue, 0, editor, "abc", 0)
        .unwrap();
    writer
        .record(Opcode::Focus, 0, editor, FOCUS_PREVENT_SCROLL, 0)
        .unwrap();
    apply(&mut engine, &mut journal, writer);
    let initial = caret(&mut engine, editor, 3);
    assert_eq!(engine.snapshot().0.ime_area, Some(initial));
    assert!(initial.origin.x > 10.0);

    let mut writer = BatchWriter::new();
    writer
        .record(Opcode::ScrollTo, 0, scroller, 0, 18f32.to_bits())
        .unwrap();
    apply(&mut engine, &mut journal, writer);
    engine.update_layout(&frame()).unwrap();
    let scrolled = engine.snapshot().0.ime_area.unwrap();
    assert_eq!(scrolled.origin.y, initial.origin.y - 18.0);

    let mut writer = BatchWriter::new();
    writer
        .record(Opcode::SetPreedit, 0, editor, "漢字", 1)
        .unwrap();
    apply(&mut engine, &mut journal, writer);
    engine.update_layout(&frame()).unwrap();
    let composing = engine.snapshot().0.ime_area.unwrap();
    assert!((composing.origin.x - scrolled.origin.x).abs() < 1.0);
    assert_eq!(composing.origin.y, scrolled.origin.y);
    assert!(composing.size.width > 1.0);

    let mut writer = BatchWriter::new();
    writer
        .record(Opcode::Focus, 0, editor, FOCUS_BLUR, 0)
        .unwrap();
    writer
        .record(Opcode::Focus, 0, button, FOCUS_PREVENT_SCROLL, 0)
        .unwrap();
    apply(&mut engine, &mut journal, writer);
    engine.update_layout(&frame()).unwrap();
    assert_eq!(engine.snapshot().0.ime_area, None);
}

#[test]
fn retains_unrelated_fragments_across_textarea_value_and_selection_edits() {
    let mut fixture = Fixture::new(
        "body { display: grid; grid-template-columns: 200px 200px }
         textarea { width: 90%; padding: 5%; height: 60px; font: 16px/20px monospace }",
    );
    let field = fixture.element(BODY, "textarea", &[]);
    let aside = fixture.element(BODY, "aside", &[]);
    fixture.text(aside, "Retained preview.");
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();
    let mut journal = decoder(&pack);
    engine.update_layout(&frame()).unwrap();
    let preview = box_fragment(engine.snapshot().0, aside);
    let preview_geometry = preview.border_box;
    let preview_style = preview.style.clone();
    let before = box_fragment(engine.snapshot().0, field).border_box;

    let value = "first\nsecond\nthird\nfourth";
    let mut writer = BatchWriter::new();
    writer.record(Opcode::SetValue, 0, field, value, 0).unwrap();
    apply(&mut engine, &mut journal, writer);
    engine.update_layout(&frame()).unwrap();
    let preview = box_fragment(engine.snapshot().0, aside);
    let editor = box_fragment(engine.snapshot().0, field);
    assert!(std::sync::Arc::ptr_eq(&preview.style, &preview_style));
    assert_eq!(preview.border_box, preview_geometry);
    assert_eq!(editor.border_box, before);
    assert!(editor.scroll.as_deref().unwrap().content.size.height > before.size.height);

    // A forced full rebuild must produce the same caret and field geometry.
    let after = caret(&mut engine, field, value.len() as u32);
    let mut changed = frame();
    changed.tick.viewport.epoch += 1;
    engine.update_layout(&changed).unwrap();
    assert_eq!(caret(&mut engine, field, value.len() as u32), after);
    assert_eq!(box_fragment(engine.snapshot().0, field).border_box, before);
}

#[test]
fn textarea_edits_and_listboxes_use_their_resolved_gutters() {
    let mut f = Fixture::new(
        "textarea,select{font:10px/10px monospace;padding:0;border:0}
        textarea{scrollbar-width:thin} select::-webkit-scrollbar{width:23px}",
    );
    let editor = f.element(BODY, "textarea", &[("cols", "4"), ("rows", "2")]);
    let list = f.element(BODY, "select", &[("size", "2")]);
    let option = f.element(list, "option", &[]);
    f.text(option, "abc");
    let pack = f.pack();
    let (send, _rx) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), send).unwrap();
    let mut journal = decoder(&pack);
    let mut input = frame();
    input.media.scrollbars.theme = vellium_types::engine::ScrollbarTheme::Fluent;
    engine.update_layout(&input).unwrap();
    let box_before = box_fragment(engine.snapshot().0, editor).border_box;
    let list_frame = box_fragment(engine.snapshot().0, list)
        .scroll
        .as_deref()
        .unwrap();
    assert_eq!(list_frame.gutter.right, 23.);
    for (value, width) in [("a\nb\nc\nd\ne", 10.), ("a", 0.)] {
        let mut writer = BatchWriter::new();
        writer
            .record(Opcode::SetValue, 0, editor, value, 0)
            .unwrap();
        apply(&mut engine, &mut journal, writer);
        engine.update_layout(&input).unwrap();
        let field = box_fragment(engine.snapshot().0, editor);
        let scroll = field.scroll.as_deref().unwrap();
        assert_eq!(field.border_box, box_before);
        assert_eq!(scroll.gutter.right, width);
        assert_eq!(scroll.scrollport.size.width, box_before.size.width - width);
    }
}

#[test]
fn summary_exposes_its_contents_as_the_disclosure_name() {
    use vellium_types::{
        DocumentId,
        a11y::{
            A11yNodeIds,
            accesskit::{Action, Role},
        },
    };
    let mut fixture = Fixture::new("");
    let details = fixture.element(BODY, "details", &[]);
    let summary = fixture.element(details, "summary", &[]);
    let span = fixture.element(summary, "span", &[]);
    fixture.text(span, "Delivery details");
    let text = fixture.next;
    fixture.text(details, "Weekdays only");
    let pack = fixture.pack();
    let (tx, _rx) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx).unwrap();
    let mut ids = A11yNodeIds::default();
    let mut check = |engine: &mut StaticDocument<'_>, expected: &str| {
        engine.update_layout(&frame()).unwrap();
        let tree = engine
            .project_accessibility(DocumentId::ROOT, &mut ids, Default::default())
            .unwrap();
        let (_, disclosure) = tree
            .nodes
            .iter()
            .find(|(_, node)| node.role() == Role::DisclosureTriangle)
            .unwrap();
        assert_eq!(disclosure.label(), Some(expected));
        assert_eq!(disclosure.is_expanded(), Some(false));
        assert!(disclosure.supports_action(Action::Expand));
    };
    check(&mut engine, "Delivery details");
    let mut w = BatchWriter::new();
    w.record(Opcode::SetText, 0, text, "Updated details", 0)
        .unwrap();
    apply(&mut engine, &mut decoder(&pack), w);
    check(&mut engine, "Updated details");
}

#[test]
fn accessibility_cache_matches_fresh_projection_after_mutations() {
    use vellium_types::{DocumentId, a11y::A11yNodeIds};
    let mut fixture = Fixture::new("button::before { content: 'Press ' }");
    let source = fixture.element(BODY, "span", &[("id", "source"), ("hidden", "")]);
    fixture.text(source, "Begin");
    let text = fixture.next;
    let button = fixture.element(BODY, "button", &[("aria-labelledby", "source")]);
    let duplicate = fixture.element(BODY, "span", &[("id", "source")]);
    fixture.text(duplicate, "Alternate");
    let other = fixture.element(BODY, "textarea", &[("aria-label", "Notes")]);
    let pack = fixture.pack();
    let (tx, _rx) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx).unwrap();
    let mut journal = decoder(&pack);
    let mut ids = A11yNodeIds::default();
    for mutation in 0..8 {
        let mut w = BatchWriter::new();
        match mutation {
            1 => w.record(Opcode::SetText, 0, text, "Proceed", 0).unwrap(),
            2 => w
                .record(Opcode::SetValue, 0, other, "New value", 0)
                .unwrap(),
            3 => w.record(Opcode::Focus, 0, button, 0, 0).unwrap(),
            4 => w.record(Opcode::Remove, 0, BODY, source, 0).unwrap(),
            5 => w.record(Opcode::Insert, 0, BODY, source, 0).unwrap(),
            6 => {
                w.record(Opcode::Remove, 0, BODY, source, 0).unwrap();
                w.record(Opcode::Insert, 0, BODY, source, duplicate)
                    .unwrap()
            }
            7 => w.record(Opcode::Remove, 0, BODY, duplicate, 0).unwrap(),
            _ => (),
        }
        if mutation > 0 {
            apply(&mut engine, &mut journal, w);
        }
        engine.update_layout(&frame()).unwrap();
        assert!(engine.accessibility_dirty());
        let actual = engine
            .project_accessibility(DocumentId::ROOT, &mut ids, Default::default())
            .unwrap();
        let oracle = engine
            .accessibility_document(DocumentId::ROOT, &mut ids)
            .unwrap();
        assert_eq!(actual.nodes, oracle.nodes);
        assert_eq!(actual.focus, oracle.focus);
        assert_eq!(actual.live_relevant, oracle.live_relevant);
        if mutation == 4 || mutation == 5 {
            assert!(actual.nodes.iter().any(|(_, n)| n.role()
                == vellium_types::a11y::accesskit::Role::Button
                && n.label() == Some("Alternate")));
        }
        if mutation == 1 || mutation == 6 {
            assert!(
                actual
                    .nodes
                    .iter()
                    .any(|(_, n)| n.label() == Some("Proceed"))
            );
        }
        engine.update_layout(&frame()).unwrap();
        assert!(!engine.accessibility_dirty());
    }
    engine.clear_accessibility_cache();
    assert!(engine.accessibility_dirty());
}

#[test]
fn accessible_ranges_preserve_shaping_direction_utf16_and_stale_endpoints() {
    use vellium_types::{
        DocumentId,
        a11y::{A11yNodeIds, accesskit as ax},
    };
    let mut fixture = Fixture::new("textarea { font: 18px monospace; width: 85px }");
    let field = fixture.element(BODY, "textarea", &[]);
    let empty = fixture.element(BODY, "input", &[("placeholder", "Example")]);
    fixture.element(
        BODY,
        "input",
        &[("type", "password"), ("value", "private123")],
    );
    let pack = fixture.pack();
    let (tx, _rx) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx).unwrap();
    let mut journal = decoder(&pack);
    let mut ids = A11yNodeIds::default();
    let document = DocumentId::ROOT;
    let owner = document.node(NodeId::from_raw(field));
    let other = document.node(NodeId::from_raw(empty));
    let value = "A😀 אבג hard
soft wraps
";
    let mut w = BatchWriter::new();
    w.record(Opcode::SetValue, 0, field, value, 0).unwrap();
    w.record(Opcode::SetSelection, SELECTION_BACKWARD, field, 1, 3)
        .unwrap();
    w.record(Opcode::Focus, 0, field, 0, 0).unwrap();
    apply(&mut engine, &mut journal, w);
    engine.update_layout(&frame()).unwrap();
    let tree = engine
        .project_accessibility(document, &mut ids, Default::default())
        .unwrap();
    let focus = tree.focus.unwrap();
    let selection = *tree
        .nodes
        .iter()
        .find(|(id, _)| *id == focus)
        .unwrap()
        .1
        .text_selection()
        .unwrap();
    assert_eq!(ids.text_offset(owner, selection.anchor), Some(3));
    assert_eq!(ids.text_offset(owner, selection.focus), Some(1));
    assert_eq!(ids.text_offset(other, selection.focus), None);
    for (_, node) in &tree.nodes {
        assert!(!node.value().unwrap_or_default().contains("private123"));
        if node.role() == ax::Role::TextRun {
            assert_eq!(
                node.character_lengths()
                    .iter()
                    .map(|&n| n as usize)
                    .sum::<usize>(),
                node.value().unwrap().len()
            );
        }
    }
    let consumer = accesskit_consumer::Tree::new(
        ax::TreeUpdate {
            nodes: tree.nodes,
            tree: Some(ax::TreeInfo::new(tree.root)),
            tree_id: ax::TreeId::ROOT,
            focus,
        },
        true,
    );
    let node = consumer.state().focus().unwrap();
    assert_eq!(node.document_range().text(), value);
    assert_eq!(node.text_selection().unwrap().text(), "😀");
    assert!(!node.text_selection().unwrap().bounding_boxes().is_empty());

    let long = format!("x{}", "\u{301}".repeat(150));
    let mut w = BatchWriter::new();
    w.record(Opcode::SetValue, 0, field, long.as_str(), 0)
        .unwrap();
    apply(&mut engine, &mut journal, w);
    engine.update_layout(&frame()).unwrap();
    let tree = engine
        .project_accessibility(document, &mut ids, Default::default())
        .unwrap();
    assert_eq!(ids.text_offset(owner, selection.anchor), None);
    let field = tree.nodes.iter().find(|(id, _)| *id == focus).unwrap();
    let runs: Vec<_> = field
        .1
        .children()
        .iter()
        .map(|id| tree.nodes.iter().find(|(i, _)| i == id).unwrap())
        .collect();
    let display: String = runs.iter().filter_map(|(_, n)| n.value()).collect();
    assert_eq!(display, long);
    for (id, n) in runs {
        for index in 0..=n.character_lengths().len() {
            let endpoint = ax::TextPosition {
                node: *id,
                character_index: index,
            };
            assert!(matches!(ids.text_offset(owner, endpoint), Some(0 | 151)));
        }
    }
}

#[test]
fn accessible_preedit_uses_visual_caret_and_committed_source_offsets() {
    use vellium_types::{
        DocumentId,
        a11y::{A11yNodeIds, accesskit as ax},
    };
    let mut fixture = Fixture::new("textarea { width: 90px }");
    let field = fixture.element(BODY, "textarea", &[]);
    let pack = fixture.pack();
    let (tx, _rx) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx).unwrap();
    let mut journal = decoder(&pack);
    let mut ids = A11yNodeIds::default();
    let document = DocumentId::ROOT;
    let owner = document.node(NodeId::from_raw(field));
    let mut w = BatchWriter::new();
    w.record(Opcode::SetValue, 0, field, "A😀BC", 0).unwrap();
    w.record(Opcode::Focus, 0, field, 0, 0).unwrap();
    w.record(Opcode::SetSelection, 0, field, 1, 3).unwrap();
    apply(&mut engine, &mut journal, w);
    for (preedit, cursor, value) in [("xy", 1, "AxyBC"), ("z", 1, "AzBC"), ("", 0, "A😀BC")] {
        let mut w = BatchWriter::new();
        w.record(Opcode::SetPreedit, 0, field, preedit, cursor)
            .unwrap();
        apply(&mut engine, &mut journal, w);
        engine.update_layout(&frame()).unwrap();
        let tree = engine
            .project_accessibility(document, &mut ids, Default::default())
            .unwrap();
        let oracle = engine.accessibility_document(document, &mut ids).unwrap();
        assert_eq!(tree.nodes, oracle.nodes);
        let focus = tree.focus.unwrap();
        let raw = &tree.nodes.iter().find(|(id, _)| *id == focus).unwrap().1;
        assert_eq!(raw.value(), Some(value));
        let selection = *raw.text_selection().unwrap();
        let consumer = accesskit_consumer::Tree::new(
            ax::TreeUpdate {
                nodes: tree.nodes,
                tree: Some(ax::TreeInfo::new(tree.root)),
                tree_id: ax::TreeId::ROOT,
                focus,
            },
            true,
        );
        let field = consumer.state().focus().unwrap();
        let selected = field.text_selection().unwrap();
        if preedit.is_empty() {
            assert_eq!(selected.text(), "😀");
        } else {
            assert_eq!(selection.anchor, selection.focus);
            assert_eq!(selected.start().to_global_utf16_index(), 2);
            assert_eq!(
                ids.text_offset(owner, selection.focus),
                Some(if preedit == "xy" { 1 } else { 3 })
            );
        }
    }
}

#[test]
fn accessible_text_moves_with_the_box_it_scrolls_in() {
    use vellium_types::{
        DocumentId,
        a11y::{A11yNodeIds, accesskit as ax},
    };
    let mut fixture = Fixture::new("body{margin:0} pre{margin:0;height:40px;overflow:auto}");
    let scroller = fixture.element(BODY, "pre", &[]);
    fixture.text(scroller, &"line\n".repeat(20));
    let pack = fixture.pack();
    let (tx, _rx) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx).unwrap();
    let mut journal = decoder(&pack);
    let mut ids = A11yNodeIds::default();
    let mut tops = Vec::new();
    for y in [0.0_f32, 30.0] {
        let mut w = BatchWriter::new();
        w.record(Opcode::ScrollTo, 0, scroller, 0, y.to_bits())
            .unwrap();
        apply(&mut engine, &mut journal, w);
        engine.update_layout(&frame()).unwrap();
        let tree = engine
            .project_accessibility(DocumentId::ROOT, &mut ids, Default::default())
            .unwrap();
        let update = ax::TreeUpdate {
            tree: Some(ax::TreeInfo::new(tree.root)),
            tree_id: ax::TreeId::ROOT,
            focus: tree.root,
            nodes: tree.nodes,
        };
        let client = accesskit_consumer::Tree::new(update, false);
        let mut node = client.state().root();
        while let Some(child) = node.children().next() {
            tops.push(child.bounding_box().unwrap().y0);
            node = child;
        }
    }
    let [html, body, pre, label, run] = tops[..5] else {
        panic!("{tops:?}")
    };
    assert_eq!(tops[5..], [html, body, pre, label - 30.0, run - 30.0]);
}

#[test]
fn local_field_projection_in_a_ten_thousand_node_document() {
    use vellium_types::{DocumentId, a11y::A11yNodeIds};
    let mut f = Fixture::new("textarea{width:100px;height:40px}");
    let field = f.element(BODY, "textarea", &[]);
    let ns = f.ns;
    let tag = f
        .journal
        .intern(
            vellium_types::journal::AtomKind::Tag,
            &"span".encode_utf16().collect::<Vec<_>>(),
        )
        .unwrap();
    let pack = f.pack();
    let (tx, _rx) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx).unwrap();
    let mut journal = decoder(&pack);
    let mut children = BatchWriter::new();
    for id in 100..10_100 {
        children
            .record(Opcode::CreateElement, 0, id, tag, ns)
            .unwrap();
        children.record(Opcode::Insert, 0, BODY, id, 0).unwrap();
    }
    apply(&mut engine, &mut journal, children);
    let mut ids = A11yNodeIds::default();
    let doc = DocumentId::ROOT;
    engine.update_layout(&frame()).unwrap();
    let initial = engine
        .project_accessibility(doc, &mut ids, Default::default())
        .unwrap();
    assert!(initial.nodes.len() >= 10_000);
    let mut accumulated: std::collections::BTreeMap<_, _> = initial.nodes.into_iter().collect();
    for value in ["Edited", "two\nlines", ""] {
        let mut w = BatchWriter::new();
        w.record(Opcode::SetValue, 0, field, value, 0).unwrap();
        apply(&mut engine, &mut journal, w);
        engine.update_layout(&frame()).unwrap();
        let start = Instant::now();
        let changed = engine.accessibility_patch(&mut ids).unwrap().unwrap();
        eprintln!(
            "local textarea projection: {:?}, {} nodes",
            start.elapsed(),
            changed.nodes.len()
        );
        assert!((2..=4).contains(&changed.nodes.len()));
        for id in changed.retired {
            assert!(accumulated.remove(&id).is_some());
        }
        accumulated.extend(changed.nodes);
        let fresh = engine.accessibility_document(doc, &mut ids).unwrap();
        assert_eq!(accumulated, fresh.nodes.into_iter().collect());
        assert!(!engine.accessibility_dirty());
    }
    let mut w = BatchWriter::new();
    w.record(Opcode::Remove, 0, BODY, field, 0).unwrap();
    apply(&mut engine, &mut journal, w);
    engine.update_layout(&frame()).unwrap();
    let field = DocumentId::ROOT.node(NodeId::from_raw(field));
    let gone = ids
        .id_for(vellium_types::a11y::A11yNode::Dom(field))
        .unwrap();
    let removed = engine.accessibility_patch(&mut ids).unwrap().unwrap();
    assert!(removed.retired.contains(&gone));
    removed.apply(&mut accumulated);
    let fresh = engine.accessibility_document(doc, &mut ids).unwrap();
    assert_eq!(accumulated, fresh.nodes.into_iter().collect());
    assert!(!engine.accessibility_dirty());
}

#[test]
fn editable_ownership_keeps_full_and_updated_trees_connected() {
    use accesskit_consumer::{NodeRef, Tree, TreeChangeHandler};
    use vellium_types::{
        DocumentId,
        a11y::{A11yNodeIds, accesskit as ax},
    };

    struct Changes;
    impl TreeChangeHandler for Changes {
        fn node_added(&mut self, _: &NodeRef) {}
        fn node_updated(&mut self, _: &NodeRef, _: &NodeRef) {}
        fn focus_moved(&mut self, _: Option<&NodeRef>, _: Option<&NodeRef>) {}
        fn node_removed(&mut self, _: &NodeRef) {}
    }
    let mut fixture = Fixture::new("");
    let field = fixture.element(BODY, "textarea", &[("aria-owns", "target")]);
    fixture.element(BODY, "button", &[("id", "target")]);
    let pack = fixture.pack();
    let (tx, _rx) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx).unwrap();
    let mut journal = decoder(&pack);
    let mut ids = A11yNodeIds::default();
    let mut consumer: Option<Tree> = None;
    let mut previous = std::collections::BTreeMap::new();
    for value in ["first", "two\nlines"] {
        let mut w = BatchWriter::new();
        w.record(Opcode::SetValue, 0, field, value, 0).unwrap();
        w.record(Opcode::Focus, 0, field, 0, 0).unwrap();
        apply(&mut engine, &mut journal, w);
        engine.update_layout(&frame()).unwrap();
        let tree = engine
            .project_accessibility(DocumentId::ROOT, &mut ids, Default::default())
            .unwrap();
        let fresh = engine
            .accessibility_document(DocumentId::ROOT, &mut ids)
            .unwrap();
        assert_eq!(tree.nodes, fresh.nodes);
        let update = ax::TreeUpdate {
            tree: consumer.is_none().then(|| ax::TreeInfo::new(tree.root)),
            tree_id: ax::TreeId::ROOT,
            focus: tree.focus.unwrap(),
            nodes: tree
                .nodes
                .iter()
                .filter(|(id, node)| previous.get(id) != Some(node))
                .cloned()
                .collect(),
        };
        previous = tree.nodes.into_iter().collect();
        if let Some(tree) = &mut consumer {
            tree.update_and_process_changes(update, &mut Changes);
        } else {
            consumer = Some(Tree::new(update, true));
        }
        assert_eq!(
            consumer
                .as_ref()
                .unwrap()
                .state()
                .focus()
                .unwrap()
                .document_range()
                .text(),
            value
        );
    }
}

#[test]
fn owned_text_invalidates_cached_owner_and_its_name_readers() {
    use vellium_types::{DocumentId, a11y::A11yNodeIds};
    let mut fixture = Fixture::new("");
    let owner = fixture.element(BODY, "button", &[("id", "owner"), ("aria-owns", "target")]);
    fixture.text(owner, "One");
    let former = fixture.element(BODY, "button", &[("id", "former")]);
    fixture.text(former, "Old");
    let target = fixture.element(former, "span", &[("id", "target")]);
    fixture.text(target, "Two");
    let text = fixture.next;
    fixture.element(
        BODY,
        "button",
        &[("id", "reader"), ("aria-labelledby", "owner")],
    );
    let pack = fixture.pack();
    let (tx, _rx) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx).unwrap();
    let mut journal = decoder(&pack);
    let mut ids = A11yNodeIds::default();
    for value in ["Two", "Changed"] {
        if value == "Changed" {
            let mut w = BatchWriter::new();
            w.record(Opcode::SetText, 0, text, value, 0).unwrap();
            apply(&mut engine, &mut journal, w);
        }
        engine.update_layout(&frame()).unwrap();
        let tree = engine
            .project_accessibility(DocumentId::ROOT, &mut ids, Default::default())
            .unwrap();
        let fresh = engine
            .accessibility_document(DocumentId::ROOT, &mut ids)
            .unwrap();
        assert_eq!(tree.nodes, fresh.nodes);
        for (id, expected) in [
            ("owner", format!("One {value}")),
            ("reader", format!("One {value}")),
            ("former", "Old".into()),
        ] {
            let node = tree
                .nodes
                .iter()
                .find(|(_, n)| n.author_id() == Some(id))
                .unwrap();
            assert_eq!(node.1.label(), Some(expected.as_str()));
        }
    }
}

#[test]
fn cached_names_follow_what_a_class_does_to_their_sources() {
    use vellium_types::{DocumentId, a11y::A11yNodeIds};
    let mut fixture = Fixture::new(
        ".box { display: inline-flex } .block { display: block } .gone { display: none }
        .unseen { visibility: hidden } .prefixed::before { content: 'a ' }",
    );
    let owner = [("id", "owner"), ("role", "button"), ("aria-owns", "x")];
    let owner = fixture.element(BODY, "span", &owner);
    fixture.text(owner, "One");
    let owned = fixture.element(BODY, "span", &[("id", "x"), ("class", "")]);
    fixture.text(owned, "Two");
    let pack = fixture.pack();
    let (tx, _rx) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx).unwrap();
    let mut edits = super::editor::Edits::new();
    let mut ids = A11yNodeIds::default();
    for (class, name) in [
        ("", "OneTwo"),
        ("box", "One Two"),
        ("", "OneTwo"),
        ("block", "One Two"),
        ("gone", "One"),
        ("prefixed", "Onea Two"),
        ("unseen", "One"),
        ("box prefixed", "One a Two"),
        ("other", "OneTwo"),
    ] {
        edits.attribute(owned, "class", class);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&frame()).unwrap();
        let tree = engine
            .project_accessibility(DocumentId::ROOT, &mut ids, Default::default())
            .unwrap();
        let fresh = engine
            .accessibility_document(DocumentId::ROOT, &mut ids)
            .unwrap();
        let label = |nodes: &[(_, vellium_types::a11y::accesskit::Node)]| {
            let owner = nodes.iter().find(|(_, n)| n.author_id() == Some("owner"));
            owner.unwrap().1.label().map(str::to_owned)
        };
        assert_eq!(label(&fresh.nodes).as_deref(), Some(name), "{class}");
        assert_eq!(label(&tree.nodes).as_deref(), Some(name), "{class}");
        assert_eq!(tree.nodes, fresh.nodes, "{class}");
    }
}

#[test]
fn cached_invokers_follow_the_target_popover_across_open_and_close() {
    use vellium_types::{DocumentId, a11y::A11yNodeIds};
    let mut fixture = Fixture::new("");
    fixture.element(
        BODY,
        "input",
        &[("id", "show"), ("type", "button"), ("popovertarget", "p")],
    );
    fixture.element(BODY, "button", &[("id", "near"), ("popovertarget", "p")]);
    let panel = fixture.element(BODY, "div", &[("id", "p"), ("popover", "auto")]);
    fixture.element(panel, "button", &[("id", "inside"), ("popovertarget", "p")]);
    let pack = fixture.pack();
    let (tx, _rx) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/".parse().unwrap(), tx).unwrap();
    let mut journal = decoder(&pack);
    let mut ids = A11yNodeIds::default();
    for open in [false, true, false] {
        let mut w = BatchWriter::new();
        let bit = State::POPOVER_OPEN.bits();
        w.record(Opcode::SetState, 0, panel, if open { bit } else { 0 }, bit)
            .unwrap();
        apply(&mut engine, &mut journal, w);
        engine.update_layout(&frame()).unwrap();
        let tree = engine
            .project_accessibility(DocumentId::ROOT, &mut ids, Default::default())
            .unwrap();
        assert_eq!(
            tree.nodes,
            engine
                .accessibility_document(DocumentId::ROOT, &mut ids)
                .unwrap()
                .nodes
        );
        let by_id = |id| tree.nodes.iter().find(|(_, n)| n.author_id() == Some(id));
        let (_, invoker) = by_id("show").unwrap();
        let (_, near) = by_id("near").unwrap();
        assert_eq!(invoker.is_expanded(), Some(open));
        assert_eq!(near.is_expanded(), Some(open));
        assert!(near.details().is_empty());
        assert_eq!(by_id("p").is_some(), open);
        assert_eq!(invoker.details(), by_id("p").map(|(id, _)| *id).as_slice());
        if open {
            assert_eq!(by_id("inside").unwrap().1.is_expanded(), None);
        }
    }
}

fn caret_in(field: u32, offset: u32, affinity: Affinity) -> QueryValue {
    let caret = CaretPosition {
        node: NodeId::from_raw(field),
        offset,
        affinity,
    };
    QueryValue::HitSelection(Some(HitSelection {
        start: caret,
        end: caret,
    }))
}

#[test]
fn a_wrapped_textarea_moves_by_its_lines_on_screen() {
    use vellium_layout::EditingPlatform;
    use vellium_types::engine::{
        CaretAlter, CaretDirection as D, CaretGranularity as G, CaretMove,
    };
    let mut fixture = Fixture::new(
        "body { margin: 0 } textarea { font: 20px/24px monospace; width: 8ch; height: 200px; padding: 0; border: 0 }",
    );
    let field = fixture.element(BODY, "textarea", &[]);
    let pack = fixture.pack();
    for platform in [
        EditingPlatform::Unix,
        EditingPlatform::Mac,
        EditingPlatform::Windows,
    ] {
        let (send, _updates) = resource_channel();
        let mut engine =
            StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
                .unwrap()
                .with_editing_platform(platform);
        let mut journal = decoder(&pack);
        let mut writer = BatchWriter::new();
        // Shown as "one two ", "three" and "x".
        writer
            .record(Opcode::SetValue, 0, field, "one two three\nx", 0)
            .unwrap();
        writer
            .record(Opcode::SetSelection, SELECTION_UPSTREAM, field, 8, 8)
            .unwrap();
        writer
            .record(Opcode::Focus, 0, field, FOCUS_PREVENT_SCROLL, 0)
            .unwrap();
        apply(&mut engine, &mut journal, writer);
        let mut step = |offset, affinity, direction, granularity, x_hint| {
            let from = CaretPosition {
                node: NodeId::from_raw(field),
                offset,
                affinity,
            };
            let request = CaretMove {
                anchor: from,
                from,
                scope: None,
                alter: CaretAlter::Move,
                direction,
                granularity,
                x_hint,
            };
            let QueryValue::CaretMove(Some(moved)) =
                engine.query(&frame(), Query::CaretMove(request)).unwrap()
            else {
                panic!("no move from {offset}");
            };
            (moved.focus.offset, moved.focus.affinity, moved.x_hint)
        };
        let (down, up) = (Affinity::Downstream, Affinity::Upstream);
        // The end of the first line is not the start of the second.
        let end = (8, up, None);
        assert_eq!(step(2, down, D::Forward, G::LineBoundary, None), end);
        assert_eq!(step(8, up, D::Forward, G::LineBoundary, None), end);
        assert_eq!(step(8, up, D::Backward, G::LineBoundary, None).0, 0);
        assert_eq!(step(8, down, D::Backward, G::LineBoundary, None).0, 8);
        assert_eq!(step(8, down, D::Forward, G::LineBoundary, None).0, 13);
        // Up and down keep their horizontal place past a short line.
        let (offset, affinity, x) = step(12, down, D::Down, G::Line, None);
        assert_eq!((offset, affinity), (15, down));
        assert_eq!(step(offset, affinity, D::Up, G::Line, x).0, 12);
        assert_eq!(step(3, down, D::Up, G::Line, None).0, 0);
        assert_eq!(step(14, down, D::Down, G::Line, None).0, 15);

        // The upstream caret shows on the first line.
        let shown = engine
            .snapshot()
            .0
            .nodes
            .values()
            .find(|fragment| matches!(fragment.content, FragmentContent::EditingRect(_)))
            .unwrap();
        assert!(shown.border_box.origin.y < 24.0);

        // Below the text, Windows keeps the horizontal place.
        let below = Query::CaretInField(NodeId::from_raw(field), Point { x: 1.0, y: 150.0 });
        let offset = if platform == EditingPlatform::Windows {
            14
        } else {
            15
        };
        assert_eq!(
            engine.query(&frame(), below).unwrap(),
            caret_in(field, offset, down)
        );
    }
}

#[test]
fn a_selection_can_keep_the_scroll_offset_of_its_field() {
    let mut fixture =
        Fixture::new("input { font: 16px/18px monospace; width: 95px; height: 34px }");
    let field = fixture.element(BODY, "input", &[]);
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let mut journal = decoder(&pack);
    let mut writer = BatchWriter::new();
    writer
        .record(Opcode::SetValue, 0, field, "one two three four", 0)
        .unwrap();
    writer.record(Opcode::SetSelection, 0, field, 0, 0).unwrap();
    writer
        .record(Opcode::Focus, 0, field, FOCUS_PREVENT_SCROLL, 0)
        .unwrap();
    apply(&mut engine, &mut journal, writer);
    // A query lays the page out, which reveals the caret of the edit.
    caret(&mut engine, field, 0);
    for (flags, scrolls) in [(SELECTION_KEEP_SCROLL, false), (0, true)] {
        let mut writer = BatchWriter::new();
        writer
            .record(Opcode::SetSelection, flags, field, 0, 18)
            .unwrap();
        apply(&mut engine, &mut journal, writer);
        caret(&mut engine, field, 0);
        let scroll = box_fragment(engine.snapshot().0, field)
            .scroll
            .as_deref()
            .unwrap();
        assert_eq!(scroll.offset.x > 0.0, scrolls);
    }
}

/// Text in a textarea breaks at each character when there is no room, and an
/// update to such a width leaves no text of a wider field. The sizes are
/// Chromium's.
#[test]
fn a_field_without_room_lays_its_text_out_again() {
    let pack = Fixture::new(
        "body { margin: 0 } textarea, input { margin: 0; border: 0; padding: 0 2px }
         textarea { height: 34px; font: 15px/20px sans-serif }",
    )
    .pack();
    let engine = |full| {
        let (send, updates) = resource_channel();
        std::mem::forget(updates);
        let url = "https://app.test/index.html".parse().unwrap();
        let engine = StaticDocument::from_pack(&pack, url, send).unwrap();
        engine.with_visible_scrollbars(true).with_full_layout(full)
    };
    let (mut updated, mut reference) = (engine(false), engine(true));
    let mut edits = super::editor::Edits::new();
    let fields = ["textarea", "input"].map(|tag| {
        let field = edits.element(BODY, tag, &[]);
        let value = edits.string("a note keeps typing");
        edits.record(Opcode::SetValue, field, value, 0);
        field
    });
    for width in ["90px", "0", "40px", "0"] {
        for field in fields {
            edits.attribute(field, "style", &format!("width: {width}"));
        }
        edits.flush(&mut [&mut updated, &mut reference]);
        let [new, expected] = [&mut updated, &mut reference].map(|engine| {
            engine.update_layout(&super::query_tests::input()).unwrap();
            super::incremental::dump(engine.snapshot().0)
        });
        assert_eq!(new, expected, "{width}");
    }
    let [scroll_height, height] = {
        let query = Query::BoxMetrics(NodeId::from_raw(fields[0]));
        let QueryValue::BoxMetrics(found) =
            updated.query(&super::query_tests::input(), query).unwrap()
        else {
            panic!("box metrics")
        };
        [found.scroll_height, found.client_height]
    };
    assert_eq!([scroll_height, height], [320, 19]);
}

#[test]
fn a_caret_is_as_tall_as_the_font_also_in_an_empty_field() {
    let mut fixture = Fixture::new(
        "input, textarea { font: 15px/40px sans-serif; border: 0; padding: 0; width: 200px }",
    );
    let fields = ["input", "textarea"].map(|tag| {
        let place = fixture.element(BODY, "div", &[]);
        let empty = fixture.element(place, tag, &[]);
        let place = fixture.element(BODY, "div", &[]);
        (empty, fixture.element(place, tag, &[]))
    });
    let pack = fixture.pack();
    let (send, _updates) = resource_channel();
    let mut engine =
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap();
    let mut journal = decoder(&pack);
    let mut writer = BatchWriter::new();
    for (_, filled) in fields {
        writer
            .record(Opcode::SetValue, 0, filled, "word", 0)
            .unwrap();
    }
    apply(&mut engine, &mut journal, writer);
    engine.update_layout(&frame()).unwrap();
    let mut inside = |field: u32| {
        let caret = caret(&mut engine, field, 0);
        let field = box_fragment(engine.snapshot().0, field).border_box;
        (caret.origin.y - field.origin.y, caret.size.height)
    };
    for (empty, filled) in fields {
        let (top, height) = inside(filled);
        assert!((14.0..20.0).contains(&height), "{height}");
        assert!((top + height / 2.0 - 20.0).abs() < 2.0, "{top}");
        assert_eq!(inside(empty), (top, height));
    }
}

#[test]
fn an_input_has_its_text_again_when_there_is_room() {
    let pack = Fixture::new("input { padding: 0; border: 0; width: 100% }").pack();
    let (send, _updates) = resource_channel();
    let url = "https://app.test/index.html".parse().unwrap();
    let mut engine = StaticDocument::from_pack(&pack, url, send).unwrap();
    let mut edits = super::editor::Edits::new();
    let around = edits.element(BODY, "div", &[]);
    let field = edits.element(around, "input", &[]);
    let value = edits.string("text");
    edits.record(Opcode::SetValue, field, value, 0);
    for (width, shown) in [("90px", 4), ("0", 0), ("90px", 4)] {
        edits.inline_style(around, "width", width);
        edits.flush(&mut [&mut engine]);
        engine.update_layout(&frame()).unwrap();
        assert_eq!(glyphs(engine.snapshot().0, field).len(), shown, "{width}");
    }
}
