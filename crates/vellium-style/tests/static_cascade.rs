// SPDX-License-Identifier: MIT
use std::fs::File;
use std::io::{Seek, SeekFrom, Write};

use style::servo_arc::Arc;
use url::Url;
use vellium_assets::Pack;
use vellium_journal::BatchDecoder;
use vellium_mirror::{Document, container_size};
use vellium_style::{Cascade, screen};
use vellium_types::NodeId;
use vellium_types::journal::{Opcode, Record, STYLE_IMPORTANT};

const HTML: u32 = 2;
const STYLE: u32 = 3;
const CSS: u32 = 4;
const LINK: u32 = 5;
const BODY: u32 = 6;
const CARD: u32 = 7;
const CHILD: u32 = 8;
const SIBLING: u32 = 9;
const UNRELATED: u32 = 10;
const CLASS: u32 = 9;

#[test]
fn cascades_packed_styles_in_tree_order_and_reacts_to_viewport_media() {
    let pack = fixture();
    let desktop = screen(800.0, 600.0, 1.0);
    let (mut doc, _, mut cascade) = load(&pack);
    cascade.update(&mut doc, desktop.clone()).unwrap();
    assert_eq!(
        width(&doc, CARD),
        280.0,
        "later link wins and media matches"
    );
    assert!(
        doc.computed_style(id(STYLE))
            .unwrap()
            .slow_clone_display()
            .is_none()
    );
    assert!(
        doc.computed_style(id(LINK))
            .unwrap()
            .slow_clone_display()
            .is_none()
    );
    let body = doc.computed_style(id(BODY)).unwrap();
    let style::values::generics::length::GenericMargin::LengthPercentage(margin) =
        &body.get_margin().margin_top
    else {
        panic!("expected UA body margin");
    };
    assert_eq!(margin.to_length().unwrap().px(), 8.0);
    cascade.update(&mut doc, screen(600.0, 800.0, 1.0)).unwrap();
    assert_eq!(width(&doc, CARD), 160.0, "link media no longer matches");

    // Removing a media rule alone is insufficient when a viewport unit changes.
    cascade
        .update(&mut doc, screen(1000.0, 600.0, 1.0))
        .unwrap();
    assert_eq!(width(&doc, CARD), 350.0);
}

#[test]
fn a_packed_sheet_follows_its_link_when_that_changes_before_the_first_update() {
    let pack = fixture();
    let update = |attribute: u32, value: &str| {
        let (mut doc, mut decoder, mut cascade) = load(&pack);
        let edit = batch_bytes(&[record(Opcode::SetAttr, LINK, attribute, 0)], &[value]);
        doc.apply_journal(&mut decoder, &edit).unwrap();
        cascade.update(&mut doc, screen(800.0, 600.0, 1.0)).unwrap();
        let first = width(&doc, CARD);
        // Every sheet is parsed again.
        cascade.set_preferences(&vellium_types::engine::MediaState {
            color_scheme: vellium_types::engine::ColorScheme::Dark,
            ..Default::default()
        });
        cascade.update(&mut doc, screen(800.0, 600.0, 1.0)).unwrap();
        assert_eq!(width(&doc, CARD), first);
        first
    };
    let (rel, media) = (10, 11);
    assert_eq!(update(media, "(min-width: 700px)"), 280.0);
    assert_eq!(update(media, "(min-width: 900px)"), 160.0);
    assert_eq!(update(rel, "icon"), 160.0);
}

#[test]
fn cascades_scrollbar_gutter_and_supports_valid_values() {
    use style::values::computed::ScrollbarGutter as Gutter;
    let pack = fixture();
    let (mut doc, mut decoder, mut cascade) = load(&pack);
    let sheet = "body { scrollbar-gutter: stable both-edges }
        .card { scrollbar-gutter: inherit; scrollbar-gutter: both-edges }
        .card > span { scrollbar-gutter: stable; scrollbar-gutter: auto stable }
        .card > b { scrollbar-gutter: inherit; scrollbar-gutter: unset }";
    doc.apply_journal(
        &mut decoder,
        &batch_bytes(&[record(Opcode::SetText, CSS, 0, 0)], &[sheet]),
    )
    .unwrap();
    cascade.update(&mut doc, screen(800.0, 600.0, 1.0)).unwrap();
    let gutter = |slot| *doc.computed_style(id(slot)).unwrap().get_scrollbar_gutter();
    assert_eq!(gutter(CARD), Gutter::STABLE | Gutter::BOTH_EDGES);
    assert_eq!(gutter(CHILD), Gutter::STABLE);
    assert_eq!(gutter(SIBLING), Gutter::AUTO);
    assert_eq!(gutter(UNRELATED), Gutter::AUTO);
    let supports = |value| {
        cascade.css_supports(
            &format!("scrollbar-gutter: {value}")
                .encode_utf16()
                .collect::<Vec<_>>(),
        )
    };
    assert!(supports("auto"));
    assert!(supports("stable"));
    assert!(supports("stable both-edges"));
    assert!(!supports("both-edges"));
}

#[test]
fn cascades_resize_and_supports_its_keywords() {
    use style::values::computed::Resize;
    let pack = fixture();
    let (mut doc, mut decoder, mut cascade) = load(&pack);
    let sheet = "body { resize: both }
        .card { resize: vertical; resize: diagonal }
        .card > span { resize: inherit }
        .card > b { resize: inline }";
    doc.apply_journal(
        &mut decoder,
        &batch_bytes(&[record(Opcode::SetText, CSS, 0, 0)], &[sheet]),
    )
    .unwrap();
    cascade.update(&mut doc, screen(800.0, 600.0, 1.0)).unwrap();
    let resize = |slot| doc.computed_style(id(slot)).unwrap().get_box().resize;
    assert_eq!(resize(BODY), Resize::Both);
    assert_eq!(resize(CARD), Resize::Vertical);
    assert_eq!(resize(CHILD), Resize::Vertical);
    assert_eq!(resize(SIBLING), Resize::Inline);
    assert_eq!(resize(UNRELATED), Resize::None, "it does not inherit");
    let supports = |value| {
        cascade.css_supports(
            &format!("resize: {value}")
                .encode_utf16()
                .collect::<Vec<_>>(),
        )
    };
    assert!(
        ["none", "both", "horizontal", "vertical", "inline", "block"].map(supports) == [true; 6]
    );
    assert!(!supports("diagonal"));
}

#[test]
fn incremental_class_attribute_style_and_state_match_full_cascade() {
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let (mut incremental, mut decoder, mut cascade) = load(&pack);
    cascade.update(&mut incremental, media.clone()).unwrap();

    let (mut full, mut full_decoder, mut full_cascade) = load(&pack);
    let unrelated = incremental.computed_style(id(UNRELATED)).unwrap();
    let writes = batch_bytes(
        &[
            record(Opcode::SetAttr, CARD, CLASS, 0),
            record(Opcode::SetAttr, CHILD, 12, 1),
            record(Opcode::SetState, SIBLING, 1, 1),
            record(Opcode::SetStyle, CHILD, 13, 2),
        ],
        &["card open", "yes", "27px"],
    );
    incremental.apply_journal(&mut decoder, &writes).unwrap();
    full.apply_journal(&mut full_decoder, &writes).unwrap();
    cascade.update(&mut incremental, media.clone()).unwrap();
    full_cascade.update(&mut full, media).unwrap();
    for node in [CARD, CHILD, SIBLING, UNRELATED] {
        let inc = incremental.computed_style(id(node)).unwrap();
        let full = full.computed_style(id(node)).unwrap();
        assert_eq!(
            inc.get_position().width,
            full.get_position().width,
            "node {node}"
        );
        assert_eq!(
            inc.get_font().font_size,
            full.get_font().font_size,
            "node {node}"
        );
    }
    assert_eq!(width(&incremental, CARD), 370.0);
    assert_eq!(width(&incremental, CHILD), 93.0);
    assert_eq!(width(&incremental, SIBLING), 112.0);
    assert_eq!(
        incremental
            .computed_style(id(CHILD))
            .unwrap()
            .get_font()
            .font_size
            .used_size
            .0
            .px(),
        27.0
    );
    assert!(Arc::ptr_eq(
        &unrelated,
        &incremental.computed_style(id(UNRELATED)).unwrap()
    ));
}

#[test]
fn structural_mutations_match_a_fresh_cascade_without_visiting_unrelated_branches() {
    use std::time::Instant;

    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let (mut incremental, mut decoder, mut cascade) = load(&pack);
    let (mut full, mut full_decoder, mut full_cascade) = load(&pack);
    let mut branches = Vec::new();
    for branch in 0..960 {
        let div = 100 + branch * 2;
        let span = div + 1;
        branches.extend([
            record(Opcode::CreateElement, div, 6, 1),
            record(Opcode::CreateElement, span, 7, 1),
            record(Opcode::Insert, BODY, div, CARD),
            record(Opcode::Insert, div, span, 0),
        ]);
    }
    let setup = batch_bytes(&branches, &[]);
    incremental.apply_journal(&mut decoder, &setup).unwrap();
    full.apply_journal(&mut full_decoder, &setup).unwrap();
    cascade.update(&mut incremental, media.clone()).unwrap();
    full_cascade.update(&mut full, media.clone()).unwrap();
    let unrelated = incremental.computed_style(id(101)).unwrap();
    let mut timing = Vec::new();

    for (edits, expected) in [
        (
            vec![
                record(Opcode::Remove, CARD, SIBLING, 0),
                record(Opcode::Insert, CARD, SIBLING, CHILD),
            ],
            [Some(72.0), Some(41.0), Some(33.0)],
        ),
        (
            vec![
                record(Opcode::Remove, CARD, CHILD, 0),
                record(Opcode::Insert, BODY, CHILD, UNRELATED),
                record(Opcode::Remove, CARD, SIBLING, 0),
            ],
            [None, None, Some(33.0)],
        ),
        (
            vec![record(Opcode::Remove, BODY, CHILD, 0)],
            [None, None, Some(57.0)],
        ),
        (
            vec![
                record(Opcode::Insert, CARD, CHILD, 0),
                record(Opcode::Insert, CARD, SIBLING, 0),
            ],
            [Some(11.0), Some(33.0), Some(33.0)],
        ),
    ] {
        let edits = batch_bytes(&edits, &[]);
        incremental.apply_journal(&mut decoder, &edits).unwrap();
        full.apply_journal(&mut full_decoder, &edits).unwrap();
        let start = Instant::now();
        cascade.update(&mut incremental, media.clone()).unwrap();
        let targeted_time = start.elapsed();
        let start = Instant::now();
        // The baseline is a full cascade.
        full_cascade.invalidate_font_metrics();
        full_cascade.update(&mut full, media.clone()).unwrap();
        let full_time = start.elapsed();
        let nodes = [CHILD, SIBLING, UNRELATED];
        for (node, expected) in nodes.into_iter().zip(expected) {
            if let Some(expected) = expected {
                assert_eq!(width(&full, node), expected, "full style for {node}");
                assert_eq!(
                    width(&incremental, node),
                    expected,
                    "incremental style for {node}"
                );
            } else if node == CHILD && incremental.parent(id(CHILD)).is_some() {
                assert_eq!(
                    incremental
                        .computed_style(id(CHILD))
                        .unwrap()
                        .get_position()
                        .width,
                    full.computed_style(id(CHILD)).unwrap().get_position().width
                );
            }
        }
        assert!(incremental.restyled_elements() < 30);
        assert!(full.restyled_elements() > 1900);
        assert!(Arc::ptr_eq(
            &unrelated,
            &incremental.computed_style(id(101)).unwrap()
        ));
        timing.push((
            incremental.restyled_elements(),
            targeted_time,
            full.restyled_elements(),
            full_time,
        ));
    }
    // None of the declarations use the width of the viewport.
    let wider = screen(801.0, 600.0, 1.0);
    full_cascade.update(&mut full, wider).unwrap();
    assert!(full.restyled_elements() < 30);
    for (targeted, elapsed, full, baseline) in timing {
        println!(
            "targeted {targeted} elements in {elapsed:?}; full {full} elements in {baseline:?}"
        );
    }
}

fn width(document: &Document, node: u32) -> f32 {
    use style::values::computed::Size;
    let style = document.computed_style(id(node)).unwrap();
    match &style.get_position().width {
        Size::LengthPercentage(width) => width.0.to_length().unwrap().px(),
        other => panic!("unexpected width {other:?} for node {node}"),
    }
}

fn load(pack: &Pack) -> (Document, BatchDecoder, Cascade<'_>) {
    Cascade::from_pack(
        pack,
        Url::parse("https://pack.test/index.html").unwrap(),
        screen(800.0, 600.0, 1.0),
    )
    .unwrap()
}

fn id(slot: u32) -> NodeId {
    NodeId::from_raw(slot)
}

fn record(op: Opcode, a: u32, b: u32, c: u32) -> Record {
    Record {
        op,
        flags: 0,
        a,
        b,
        c,
    }
}

fn string_table(strings: &[&str]) -> Vec<u8> {
    let mut table = vec![0u32];
    let mut units = Vec::new();
    for string in strings {
        units.extend(string.encode_utf16());
        table.push(units.len() as u32);
    }
    [strings.len() as u32, units.len() as u32]
        .into_iter()
        .chain(table)
        .flat_map(u32::to_le_bytes)
        .chain(units.into_iter().flat_map(u16::to_le_bytes))
        .collect()
}

fn batch_bytes(records: &[Record], strings: &[&str]) -> Vec<u8> {
    let strings = string_table(strings);
    let mut bytes = ((records.len() * 16) as u32).to_le_bytes().to_vec();
    bytes.extend_from_slice(&strings[..8]);
    bytes.extend_from_slice(&1u32.to_le_bytes());
    bytes.extend(records.iter().flat_map(Record::encode));
    bytes.extend_from_slice(&strings[8..]);
    bytes
}

fn fixture() -> Pack {
    use Opcode::{CreateElement, CreateText, DefineAtom, Insert, SetAttr};
    let names = [
        "http://www.w3.org/1999/xhtml",
        "html",
        "style",
        "link",
        "body",
        "div",
        "span",
        "b",
        "class",
        "rel",
        "media",
        "data-active",
        "font-size",
        "card",
        "stylesheet",
        "(min-width: 700px)",
        ".card { width: 160px; font-size: 21px }
         .card > span { width: 11px }
         .open > span[data-active=yes] { width: 93px }
         .card > span.important { width: 11px !important }
         .open > span + b:hover { width: 112px }
         body > b, .card > b { width: 33px }
         .card > b:nth-child(1) { width: 41px }
         .card:has(> b:first-child) > span { width: 72px }
         .card:empty + b { width: 57px }",
    ];
    let kinds = [4, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 3];
    let atoms = kinds
        .into_iter()
        .enumerate()
        .map(|(index, kind)| record(DefineAtom, index as u32 + 1, index as u32, kind));
    let records: Vec<_> = atoms
        .chain([
            record(CreateElement, HTML, 2, 1),
            record(CreateElement, STYLE, 3, 1),
            record(CreateText, CSS, 16, 0),
            record(CreateElement, LINK, 4, 1),
            record(CreateElement, BODY, 5, 1),
            record(CreateElement, CARD, 6, 1),
            record(CreateElement, CHILD, 7, 1),
            record(CreateElement, SIBLING, 8, 1),
            record(CreateElement, UNRELATED, 8, 1),
            record(SetAttr, CARD, CLASS, 13),
            record(SetAttr, LINK, 10, 14),
            record(SetAttr, LINK, 11, 15),
            record(Insert, 1, HTML, 0),
            record(Insert, HTML, STYLE, 0),
            record(Insert, STYLE, CSS, 0),
            record(Insert, HTML, LINK, 0),
            record(Insert, HTML, BODY, 0),
            record(Insert, BODY, CARD, 0),
            record(Insert, CARD, CHILD, 0),
            record(Insert, CARD, SIBLING, 0),
            record(Insert, BODY, UNRELATED, 0),
        ])
        .collect();
    let batch = batch_bytes(&records, &names);
    let table = string_table(&["/assets/site.css", "/index.html"]);
    let scripts_pos = 80 + table.len();
    let batch_pos = scripts_pos + 16;
    let mut doc = b"OXDOC\0\0\0".to_vec();
    doc.extend(1u16.to_le_bytes());
    doc.extend(64u16.to_le_bytes());
    doc.extend([0u32, 1, 1].into_iter().flat_map(u32::to_le_bytes));
    doc.extend(
        [64u64, 80, table.len() as u64]
            .into_iter()
            .flat_map(u64::to_le_bytes),
    );
    doc.extend([1u32, 0].into_iter().flat_map(u32::to_le_bytes));
    doc.extend(
        [scripts_pos as u64, batch_pos as u64, batch.len() as u64]
            .into_iter()
            .flat_map(u64::to_le_bytes),
    );
    doc.extend(table);
    doc.extend([4u32, LINK, 0, 1].into_iter().flat_map(u32::to_le_bytes));
    doc.extend(batch);

    let css = b".card { width: 35vw } .card:has([data-active=yes]) { width: 370px }";
    let paths = ["/__vellium/document.bin", "/assets/site.css"];
    let data = [doc.as_slice(), css.as_slice()];
    let data_start = 192;
    let mut pack = b"OXPK\x00\x01\x00\x00".to_vec();
    pack.extend(
        [2u32, 32, 96, paths.concat().len() as u32, data_start, 0]
            .into_iter()
            .flat_map(u32::to_le_bytes),
    );
    let mut path_offset = 0;
    let mut data_offset = 0u32;
    for ((path, bytes), mime) in paths.into_iter().zip(data).zip([0u16, 3]) {
        let hash = path.bytes().fold(0xcbf29ce484222325u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
        pack.extend(hash.to_le_bytes());
        pack.extend((path_offset as u32).to_le_bytes());
        pack.extend((path.len() as u16).to_le_bytes());
        pack.extend(mime.to_le_bytes());
        pack.extend(
            [data_offset, bytes.len() as u32, 0, 0]
                .into_iter()
                .flat_map(u32::to_le_bytes),
        );
        path_offset += path.len();
        data_offset = (data_offset + bytes.len() as u32).next_multiple_of(8);
    }
    pack.extend(paths.concat().as_bytes());
    pack.resize(data_start as usize, 0);
    for bytes in data {
        pack.resize(pack.len().next_multiple_of(8), 0);
        pack.extend_from_slice(bytes);
    }

    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&pack).unwrap();
    file.seek(SeekFrom::Start(5)).unwrap();
    let pack = Pack::open(&file).unwrap();
    assert_eq!(file.stream_position().unwrap(), 5);
    pack
}

#[test]
fn replays_the_tools_golden_pack_through_the_cascade() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/pack/basic.appended.bin"
    );
    let pack = Pack::open(&File::open(path).unwrap()).unwrap();
    let (mut doc, _, mut cascade) = load(&pack);
    cascade.update(&mut doc, screen(800.0, 600.0, 1.0)).unwrap();

    let mut nodes = vec![doc.root()];
    let mut card = None;
    while let Some(node) = nodes.pop() {
        if doc
            .attribute(node, "id")
            .is_some_and(|attr| String::from_utf16_lossy(attr) == "app")
        {
            card = Some(node);
            break;
        }
        nodes.extend(doc.children(node).unwrap());
    }
    let card = card.unwrap();
    assert_eq!(width(&doc, card.raw()), 200.0);
    assert_eq!(
        doc.computed_style(card).unwrap().get_color().components.0,
        34.0 / 255.0
    );
}

#[test]
fn inline_set_style_priority_can_override_and_be_lowered() {
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let (mut doc, mut decoder, mut cascade) = load(&pack);
    cascade.update(&mut doc, media.clone()).unwrap();

    let setup = batch_bytes(
        &[
            record(Opcode::DefineAtom, 31, 0, 3),
            record(Opcode::SetAttr, CHILD, CLASS, 1),
        ],
        &["width", "important"],
    );
    doc.apply_journal(&mut decoder, &setup).unwrap();
    for (flags, expected) in [(STYLE_IMPORTANT, 45.0), (0, 11.0)] {
        let write = Record {
            flags,
            ..record(Opcode::SetStyle, CHILD, 31, 0)
        };
        doc.apply_journal(&mut decoder, &batch_bytes(&[write], &["45px"]))
            .unwrap();
        cascade.update(&mut doc, media.clone()).unwrap();
        assert_eq!(width(&doc, CHILD), expected);
    }
}

#[test]
fn restyling_inline_styles_lets_the_rule_tree_release_dead_declarations() {
    // Stylo parks a rule node whose last style is gone on a free list, where it
    // still holds its declaration block, until `maybe_gc` runs. Nothing in the
    // engine used to call it, so every distinct inline style stayed alive.
    let pack = fixture();
    let (mut doc, mut decoder, mut cascade) = load(&pack);
    cascade.update(&mut doc, screen(800.0, 600.0, 1.0)).unwrap();
    doc.apply_journal(
        &mut decoder,
        &batch_bytes(&[record(Opcode::DefineAtom, 31, 0, 3)], &["width"]),
    )
    .unwrap();
    fn set_width(
        doc: &mut Document,
        decoder: &mut BatchDecoder,
        cascade: &mut Cascade<'_>,
        px: usize,
    ) {
        let write = record(Opcode::SetStyle, CHILD, 31, 0);
        let value = format!("{px}px");
        doc.apply_journal(decoder, &batch_bytes(&[write], &[value.as_str()]))
            .unwrap();
        cascade.update(doc, screen(800.0, 600.0, 1.0)).unwrap();
    }
    set_width(&mut doc, &mut decoder, &mut cascade, 1);
    // The leaf of the child's rule path is its inline declaration block.
    let first = doc
        .computed_style(id(CHILD))
        .unwrap()
        .rules()
        .style_source()
        .expect("the inline style is a rule node")
        .get()
        .clone();
    assert!(!first.is_unique(), "the element and the rule tree hold it");
    for px in 2..=400 {
        set_width(&mut doc, &mut decoder, &mut cascade, px);
    }
    assert_eq!(width(&doc, CHILD), 400.0);
    assert!(
        first.is_unique(),
        "400 restyles later the rule tree must have released the first inline block"
    );
}

#[test]
fn a_detached_tree_drops_its_styles_and_gets_them_back() {
    let pack = fixture();
    let (mut doc, mut decoder, mut cascade) = load(&pack);
    let media = screen(800.0, 600.0, 1.0);
    cascade.update(&mut doc, media.clone()).unwrap();
    let tree = [CARD, CHILD, SIBLING];
    let widths = tree.map(|node| width(&doc, node));
    let mut step = |doc: &mut Document, op, before| {
        doc.apply_journal(
            &mut decoder,
            &batch_bytes(&[record(op, BODY, CARD, before)], &[]),
        )
        .unwrap();
        cascade.update(doc, media.clone()).unwrap();
    };
    step(&mut doc, Opcode::Remove, 0);
    for node in tree {
        assert!(doc.computed_style(id(node)).is_none());
    }
    assert!(doc.computed_style(id(UNRELATED)).is_some());
    step(&mut doc, Opcode::Insert, UNRELATED);
    assert_eq!(tree.map(|node| width(&doc, node)), widths);
}

#[test]
fn scrollbar_parts_cascade_against_the_owner_and_the_part_state() {
    use style::properties::{LonghandId, PropertyDeclarationId};
    use style::selector_parser::{PseudoElement as P, ScrollbarState as S};

    let pack = fixture();
    let (mut doc, mut decoder, mut cascade) = load(&pack);
    let sheet = r#"
        body { --scrollbar-thumb: red; --scrollbar-thumb-hover: lime }
        .card { scrollbar-width: thin; scrollbar-color: red blue }
        body ::-webkit-scrollbar { width: 4px; height: 3px }
        body select::-webkit-scrollbar { width: 10px }
        body ::-webkit-scrollbar-thumb { background: var(--scrollbar-thumb); border-radius: 10px }
        body ::-webkit-scrollbar-thumb:hover { background: var(--scrollbar-thumb-hover) }
        body ::-webkit-scrollbar-thumb:active { background: var(--scrollbar-thumb) }
        .card:hover::-webkit-scrollbar-thumb { height: 9px }
        @layer controls { .card::-webkit-scrollbar-track { width: 2px !important } }
        @media (min-width: 700px) { ::-webkit-scrollbar-track { width: 7px !important; height: 6px } }
        .card > span, .card::-webkit-scrollbar-corner { height: 17px }
        .card::-webkit-scrollbar-button:vertical:start:decrement:active { width: 12px }
        .card::-webkit-scrollbar-button:horizontal:end:increment:not(:hover) { width: 8px }
    "#;
    doc.apply_journal(
        &mut decoder,
        &batch_bytes(&[record(Opcode::SetText, CSS, 0, 0)], &[sheet]),
    )
    .unwrap();
    cascade.update(&mut doc, screen(800.0, 600.0, 1.0)).unwrap();
    let property = |style: Arc<style::properties::ComputedValues>, id| {
        style.computed_value_to_string(PropertyDeclarationId::Longhand(id))
    };
    let part = |pseudo, states: &[S], prop| {
        property(
            cascade
                .scrollbar_style(&doc, id(CARD), &pseudo, states)
                .unwrap(),
            prop,
        )
    };
    assert_eq!(part(P::WebkitScrollbar, &[], LonghandId::Width), "4px");
    assert_eq!(part(P::WebkitScrollbar, &[], LonghandId::Height), "3px");
    assert_eq!(
        part(
            P::WebkitScrollbarThumb,
            &[],
            LonghandId::BorderTopLeftRadius
        ),
        "10px"
    );
    assert_eq!(
        part(P::WebkitScrollbarThumb, &[], LonghandId::BackgroundColor),
        "rgb(255, 0, 0)"
    );
    assert_eq!(
        part(
            P::WebkitScrollbarThumb,
            &[S::Hover],
            LonghandId::BackgroundColor
        ),
        "rgb(0, 255, 0)"
    );
    assert_eq!(
        part(
            P::WebkitScrollbarThumb,
            &[S::Hover, S::Active],
            LonghandId::BackgroundColor
        ),
        "rgb(255, 0, 0)"
    );
    assert_eq!(
        part(P::WebkitScrollbarThumb, &[S::Hover], LonghandId::Height),
        "auto"
    );
    assert_eq!(part(P::WebkitScrollbarTrack, &[], LonghandId::Width), "2px");
    assert_eq!(
        part(P::WebkitScrollbarTrack, &[], LonghandId::Height),
        "6px"
    );
    assert_eq!(
        part(P::WebkitScrollbarCorner, &[], LonghandId::Height),
        "17px"
    );
    assert_eq!(
        part(
            P::WebkitScrollbarButton,
            &[S::Vertical, S::Start, S::Decrement, S::Active],
            LonghandId::Width
        ),
        "12px"
    );
    assert_eq!(
        part(
            P::WebkitScrollbarButton,
            &[S::Horizontal, S::End, S::Increment],
            LonghandId::Width
        ),
        "8px"
    );
    assert!(
        cascade
            .scrollbar_style(
                &doc,
                id(CARD),
                &P::WebkitScrollbarButton,
                &[S::Vertical, S::Active]
            )
            .is_none()
    );
    assert_eq!(
        property(doc.computed_style(id(CHILD)).unwrap(), LonghandId::Height),
        "17px"
    );
    assert_eq!(
        property(
            doc.computed_style(id(CARD)).unwrap(),
            LonghandId::ScrollbarWidth
        ),
        "thin"
    );
    assert_eq!(
        property(
            doc.computed_style(id(CHILD)).unwrap(),
            LonghandId::ScrollbarColor
        ),
        "rgb(255, 0, 0) rgb(0, 0, 255)"
    );
    assert!(cascade.sheet_rules(&doc, id(STYLE)).iter().any(|rule| rule.contains("::-webkit-scrollbar-button:vertical:start:decrement:active")));
    for (selector, expected) in [
        ("::-webkit-scrollbar-thumb:hover", true),
        ("::-webkit-scrollbar-thumb:focus", false),
        ("::-webkit-scrollbar-bogus", false),
    ] {
        assert_eq!(
            cascade.css_supports(
                &format!("selector({selector})")
                    .encode_utf16()
                    .collect::<Vec<_>>()
            ),
            expected
        );
    }

    let edits = [
        record(Opcode::SetState, CARD, 1, 1),
        record(Opcode::DefineAtom, 31, 0, 3),
        record(Opcode::SetStyle, CARD, 31, 1),
    ];
    doc.apply_journal(
        &mut decoder,
        &batch_bytes(&edits, &["--scrollbar-thumb", "blue"]),
    )
    .unwrap();
    cascade.update(&mut doc, screen(600.0, 600.0, 1.0)).unwrap();
    let track = cascade
        .scrollbar_style(&doc, id(CARD), &P::WebkitScrollbarTrack, &[])
        .unwrap();
    assert_eq!(property(track, LonghandId::Height), "auto");
    let thumb = cascade
        .scrollbar_style(&doc, id(CARD), &P::WebkitScrollbarThumb, &[])
        .unwrap();
    assert_eq!(property(thumb.clone(), LonghandId::Height), "9px");
    assert_eq!(
        property(thumb, LonghandId::BackgroundColor),
        "rgb(0, 0, 255)"
    );
}

#[test]
fn scrollbar_parts_follow_shadow_scopes_and_adopted_sheet_edits() {
    use style::properties::{LonghandId, PropertyDeclarationId};
    use style::selector_parser::PseudoElement::WebkitScrollbarThumb;

    let pack = fixture();
    let (mut doc, mut decoder, mut cascade) = load(&pack);
    let (shadow, inner, adopted) = (21, 22, 23);
    let edits = [
        record(Opcode::SetText, CSS, 0, 0),
        record(Opcode::AttachShadow, shadow, CARD, 0),
        record(Opcode::CreateElement, inner, 6, 1),
        record(Opcode::Insert, shadow, inner, 0),
        record(Opcode::CreateSheet, adopted, u32::MAX, 0),
        record(Opcode::SheetInsert, adopted, 0, 1),
        record(Opcode::AdoptSheet, shadow, adopted, 0),
    ];
    let sheets = [
        "div::-webkit-scrollbar-thumb { width: 34px }",
        "div::-webkit-scrollbar-thumb { width: 7px }",
    ];
    doc.apply_journal(&mut decoder, &batch_bytes(&edits, &sheets))
        .unwrap();
    let width = |cascade: &Cascade, doc: &Document, owner| {
        cascade
            .scrollbar_style(doc, id(owner), &WebkitScrollbarThumb, &[])
            .map(|css| {
                css.computed_value_to_string(PropertyDeclarationId::Longhand(LonghandId::Width))
            })
    };
    cascade.update(&mut doc, screen(800.0, 600.0, 1.0)).unwrap();
    assert_eq!(width(&cascade, &doc, CARD).as_deref(), Some("34px"));
    assert_eq!(width(&cascade, &doc, inner).as_deref(), Some("7px"));
    let replace = [
        record(Opcode::SheetDelete, adopted, 0, 0),
        record(Opcode::SheetInsert, adopted, 0, 0),
    ];
    doc.apply_journal(
        &mut decoder,
        &batch_bytes(&replace, &["div::-webkit-scrollbar-thumb { width: 11px }"]),
    )
    .unwrap();
    cascade.update(&mut doc, screen(800.0, 600.0, 1.0)).unwrap();
    assert_eq!(width(&cascade, &doc, inner).as_deref(), Some("11px"));
    assert_eq!(width(&cascade, &doc, CARD).as_deref(), Some("34px"));
}

#[test]
fn changing_editability_restyles_read_write_and_read_only_selectors() {
    let pack = fixture();
    let (mut doc, mut decoder, mut cascade) = load(&pack);
    let media = screen(800.0, 600.0, 1.0);
    let bit = vellium_types::journal::ElementState::EDITABLE.bits();
    let sheet = ".card span:read-only { width: 37px !important } .card span:read-write { width: 51px !important }";
    doc.apply_journal(
        &mut decoder,
        &batch_bytes(&[record(Opcode::SetText, CSS, 0, 0)], &[sheet]),
    )
    .unwrap();
    for (value, width_px) in [(0, 37.), (bit, 51.), (0, 37.)] {
        doc.apply_journal(
            &mut decoder,
            &batch_bytes(&[record(Opcode::SetState, CHILD, value, bit)], &[]),
        )
        .unwrap();
        cascade.update(&mut doc, media.clone()).unwrap();
        assert_eq!(width(&doc, CHILD), width_px);
    }
}

#[test]
fn changing_the_popover_state_restyles_popover_open_selectors() {
    let pack = fixture();
    let (mut doc, mut decoder, mut cascade) = load(&pack);
    let media = screen(800.0, 600.0, 1.0);
    let bit = vellium_types::journal::ElementState::POPOVER_OPEN.bits();
    let sheet = ".card span { width: 37px !important } .card span:popover-open { width: 51px !important } .card span:not(:popover-open) { height: 9px !important }";
    doc.apply_journal(
        &mut decoder,
        &batch_bytes(&[record(Opcode::SetText, CSS, 0, 0)], &[sheet]),
    )
    .unwrap();
    for (value, width_px) in [(0, 37.), (bit, 51.), (0, 37.)] {
        doc.apply_journal(
            &mut decoder,
            &batch_bytes(&[record(Opcode::SetState, CHILD, value, bit)], &[]),
        )
        .unwrap();
        cascade.update(&mut doc, media.clone()).unwrap();
        assert_eq!(width(&doc, CHILD), width_px);
    }
}
/// Rules that script adds and removes restyle only what they reach, so the
/// result has to be the one of a cascade that sees every rule at once.
#[test]
fn editing_rules_matches_a_fresh_cascade() {
    use style::properties::{LonghandId, PropertyDeclarationId};
    const SHEETS: [u32; 2] = [900, 901];
    const GROUPS: u32 = 8;
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let nodes: Vec<u32> = (0..GROUPS)
        .flat_map(|group| (0..4).map(move |child| 100 + group * 4 + child))
        .collect();
    let mut setup = vec![
        record(Opcode::CreateSheet, SHEETS[0], u32::MAX, 0),
        record(Opcode::CreateSheet, SHEETS[1], u32::MAX, 0),
        record(Opcode::AdoptSheet, 1, SHEETS[0], 0),
        record(Opcode::AdoptSheet, 1, SHEETS[1], 0),
    ];
    for &node in &nodes {
        let first = (node - 100) % 4 == 0;
        let parent = if first { BODY } else { node - (node - 100) % 4 };
        setup.push(record(
            Opcode::CreateElement,
            node,
            if first { 6 } else { 8 },
            1,
        ));
        setup.push(record(Opcode::Insert, parent, node, 0));
        setup.push(record(Opcode::SetAttr, node, CLASS, node % 5));
    }
    let classes = ["c0", "c1 c2", "c2", "c3", "c4 c0"];
    let selectors = [
        ".c0",
        ".c1",
        ".c2",
        "div.c3 > b",
        "[class] .c4",
        "b:nth-child(2n+1)",
        ".c1 ~ .c2",
        ".c3:has(.c4)",
        ":is(.c0, .c3)",
        "b",
        "*",
        ".card .c2",
        "div + div .c0",
    ];
    for seed in 1..60_u32 {
        let mut state = seed.wrapping_mul(0x9e37_79b9);
        let mut random = move |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % below
        };
        let mut batches = vec![batch_bytes(&setup, &classes)];
        let (mut document, mut decoder, mut cascade) = load(&pack);
        document.apply_journal(&mut decoder, &batches[0]).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        let mut lengths = [0_u32; 2];
        for step in 0..30 {
            let mut records = Vec::new();
            let mut strings = Vec::new();
            for _ in 0..=random(3) {
                let which = random(2) as usize;
                let length = &mut lengths[which];
                match random(8) {
                    0 | 1 if *length > 0 => {
                        *length -= 1;
                        records.push(record(
                            Opcode::SheetDelete,
                            SHEETS[which],
                            random(*length + 1),
                            0,
                        ));
                    }
                    2 => {
                        let node = nodes[random(nodes.len() as u32) as usize];
                        records.push(record(Opcode::SetAttr, node, CLASS, strings.len() as u32));
                        strings.push(classes[random(5) as usize].to_owned());
                    }
                    _ => {
                        let index = match random(4) {
                            0 => 0,
                            1 => random(*length + 1),
                            _ => *length,
                        };
                        let selector = selectors[random(selectors.len() as u32) as usize];
                        let rule = match random(4) {
                            0 => format!("width: {}px", random(90)),
                            1 => format!("height: {}px !important", random(90)),
                            2 => format!("font-size: {}px", 10 + random(20)),
                            _ => format!("opacity: 0.{}", random(10)),
                        };
                        let rule = format!("{selector} {{ {rule} }}");
                        records.push(record(
                            Opcode::SheetInsert,
                            SHEETS[which],
                            index,
                            strings.len() as u32,
                        ));
                        strings.push(match random(8) {
                            0 => format!("@media (min-width: 700px) {{ {rule} }}"),
                            1 => format!("@layer l{} {{ {rule} }}", random(3)),
                            2 => format!("@supports (width: 1px) {{ {rule} }}"),
                            _ => rule,
                        });
                        *length += 1;
                    }
                }
            }
            let strings: Vec<&str> = strings.iter().map(String::as_str).collect();
            batches.push(batch_bytes(&records, &strings));
            document
                .apply_journal(&mut decoder, batches.last().unwrap())
                .unwrap();
            cascade.update(&mut document, media.clone()).unwrap();

            let (mut fresh, mut fresh_decoder, mut fresh_cascade) = load(&pack);
            for batch in &batches {
                fresh.apply_journal(&mut fresh_decoder, batch).unwrap();
            }
            fresh_cascade.update(&mut fresh, media.clone()).unwrap();
            for &node in &nodes {
                let values = |document: &Document| {
                    let style = document.computed_style(id(node)).unwrap();
                    [
                        LonghandId::Width,
                        LonghandId::Height,
                        LonghandId::FontSize,
                        LonghandId::Opacity,
                    ]
                    .map(|name| {
                        style.computed_value_to_string(PropertyDeclarationId::Longhand(name))
                    })
                };
                assert_eq!(
                    values(&document),
                    values(&fresh),
                    "seed {seed}, step {step}, node {node}"
                );
            }
        }
    }
}

/// A page can have a `:last-child` rule for any element, which says nothing
/// about what is in a long list that is no longer the last child.
#[test]
fn a_sibling_after_a_list_leaves_what_is_in_the_list_alone() {
    const LIST: u32 = 500;
    const ITEM: u32 = 501;
    const NEXT: u32 = 502;
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    for (rule, reaches) in [
        (".none > :last-child b { height: 7px }", false),
        (":where(.none > :not(:last-child)) { height: 7px }", false),
        ("body > :last-child > b { height: 7px }", true),
        (":is(:last-child > b) { height: 7px }", true),
        ("body > :is(:last-child) > b { height: 7px }", true),
        (":is(.none, body > :last-child) b { height: 7px }", true),
        (":is(.none > :last-child) b { height: 7px }", false),
        ("body:not(:active) > :last-child b { height: 7px }", true),
    ] {
        let (mut document, mut decoder, mut cascade) = load(&pack);
        let setup = [
            record(Opcode::CreateSheet, 900, u32::MAX, 0),
            record(Opcode::AdoptSheet, 1, 900, 0),
            record(Opcode::SheetInsert, 900, 0, 0),
            record(Opcode::SheetInsert, 900, 1, 1),
            record(Opcode::CreateElement, LIST, 6, 1),
            record(Opcode::CreateElement, ITEM, 8, 1),
            record(Opcode::Insert, LIST, ITEM, 0),
            record(Opcode::Insert, BODY, LIST, 0),
        ];
        let strings = [rule, ":last-child { width: 5px }"];
        document
            .apply_journal(&mut decoder, &batch_bytes(&setup, &strings))
            .unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        let style = |document: &Document, node| document.computed_style(id(node)).unwrap();
        let (list, item) = (style(&document, LIST), style(&document, ITEM));
        let active = vellium_types::journal::ElementState::ACTIVE.bits();
        // As when a press on the page is what adds the element.
        let edit = [
            record(Opcode::SetState, BODY, active, active),
            record(Opcode::CreateElement, NEXT, 6, 1),
            record(Opcode::Insert, BODY, NEXT, 0),
        ];
        document
            .apply_journal(&mut decoder, &batch_bytes(&edit, &[]))
            .unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        assert!(!Arc::ptr_eq(&list, &style(&document, LIST)), "{rule}");
        let kept = Arc::ptr_eq(&item, &style(&document, ITEM));
        assert_eq!(kept, !reaches, "{rule}");
    }
}

#[test]
fn adding_many_rules_leaves_the_elements_of_earlier_ones_alone() {
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let (mut document, mut decoder, mut cascade) = load(&pack);
    let setup = [
        record(Opcode::CreateSheet, 900, u32::MAX, 0),
        record(Opcode::AdoptSheet, 1, 900, 0),
        record(Opcode::SetAttr, CHILD, CLASS, 0),
        record(Opcode::SheetInsert, 900, 0, 1),
    ];
    let strings = ["first", ".first { height: 7px }"];
    document
        .apply_journal(&mut decoder, &batch_bytes(&setup, &strings))
        .unwrap();
    cascade.update(&mut document, media.clone()).unwrap();
    let first = document.computed_style(id(CHILD)).unwrap();
    for index in 1..300 {
        let rule = format!(".n{index} {{ height: {index}px }}");
        let edit = [record(Opcode::SheetInsert, 900, index, 0)];
        document
            .apply_journal(&mut decoder, &batch_bytes(&edit, &[&rule]))
            .unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        let now = document.computed_style(id(CHILD)).unwrap();
        assert!(Arc::ptr_eq(&first, &now), "restyled by rule {index}");
    }
}

#[test]
fn adding_rules_restyles_only_the_elements_they_name() {
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let (mut document, mut decoder, mut cascade) = load(&pack);
    let setup = [
        record(Opcode::CreateSheet, 900, u32::MAX, 0),
        record(Opcode::AdoptSheet, 1, 900, 0),
        record(Opcode::SheetInsert, 900, 0, 0),
    ];
    document
        .apply_journal(
            &mut decoder,
            &batch_bytes(&setup, &[".important { height: 1px }"]),
        )
        .unwrap();
    cascade.update(&mut document, media.clone()).unwrap();
    let unrelated = document.computed_style(id(UNRELATED)).unwrap();
    for index in 1..80 {
        let edits = [
            record(Opcode::SetAttr, CHILD, CLASS, 0),
            record(Opcode::SheetInsert, 900, index, 1),
        ];
        let class = format!("important n{index}");
        let rule = format!(".n{index} {{ height: {index}px }}");
        document
            .apply_journal(&mut decoder, &batch_bytes(&edits, &[&class, &rule]))
            .unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        let height = document.computed_style(id(CHILD)).unwrap();
        let height = height.get_position().height.clone();
        assert_eq!(
            height,
            style::values::computed::Size::LengthPercentage(style::values::generics::NonNegative(
                style::values::computed::LengthPercentage::new_length(
                    style::values::computed::Length::new(index as f32)
                )
            ))
        );
    }
    assert!(Arc::ptr_eq(
        &unrelated,
        &document.computed_style(id(UNRELATED)).unwrap()
    ));
}

/// The rules of the tests below, which depend on siblings, positions and
/// what an element contains.
const SIBLING_RULES: [&str; 24] = [
    ".list > :first-child { width: 11px }",
    ".list > :last-child { height: 12px }",
    ".list > :only-child { opacity: 0.1 }",
    ".list > :nth-child(3n + 1) { font-size: 13px }",
    ".list > :nth-last-child(4n) { width: 14px }",
    "b:nth-of-type(2n) { height: 15px }",
    "b:last-of-type { opacity: 0.2 }",
    ".list > :empty { width: 16px !important }",
    ".list:empty { height: 17px }",
    ".c1 + b { width: 18px }",
    ".c1 ~ .c2 { height: 19px !important }",
    ".c2:has(+ .c1) { opacity: 0.3 }",
    ".c3:has(~ .c4) { font-size: 21px }",
    ".list:has(> .c4) { opacity: 0.4 }",
    ".c3:has(.c2) > b { width: 22px }",
    "div:has(.c1) ~ div .c0 { height: 23px !important }",
    ".list:not(:has(.c2)) > .c0 { font-size: 24px }",
    ".c3:not(:has(.c2)) + * { width: 25px }",
    ":is(.c3:has(.c4), .c0) ~ .c1 { font-size: 26px }",
    ".list > :not(:has(+ .c2)) { height: 27px }",
    ".list > :is(:has(~ .c3), .c4) + .c0 { opacity: 0.5 }",
    "::slotted(.c2) { width: 28px !important }",
    "::slotted(:nth-child(2n)) { opacity: 0.6 }",
    ".hidden { display: none }",
];

/// Text, class and place changes in nested child lists restyle every element
/// that a fresh cascade gives another style, under selectors that look at
/// siblings and descendants. Some seeds have a list that is a shadow host,
/// with a slot in a list of its shadow tree, and some get a sheet on the way.
#[test]
fn editing_child_lists_matches_a_fresh_cascade() {
    use style::properties::{LonghandId, PropertyDeclarationId};
    const SHEET: u32 = 900;
    const LATE_SHEET: u32 = 901;
    const LISTS: u32 = 5;
    const NODES: u32 = 90;
    const HOST: u32 = 104;
    const SHADOW: u32 = 400;
    const INNER_LIST: u32 = 401;
    const SLOT: u32 = 402;
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let classes = [
        "c0", "c1 c2", "c2", "c3", "c4 c0", "list", "list c3", "hidden",
    ];
    let nodes: Vec<u32> = (100..100 + NODES).collect();
    let texts: Vec<u32> = (300..310).collect();
    for seed in 1..40_u32 {
        let mut state = seed.wrapping_mul(0x9e37_79b9);
        let mut random = move |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % below
        };
        let mut strings: Vec<&str> = classes.to_vec();
        let mut setup = vec![
            record(Opcode::CreateSheet, SHEET, u32::MAX, 0),
            record(Opcode::AdoptSheet, 1, SHEET, 0),
        ];
        // Most seeds have few rules, since one that restyles whole lists hides
        // what the others miss.
        let mut rules = 0;
        for rule in SIBLING_RULES {
            if seed % 4 == 0 || random(8) < seed % 4 {
                setup.push(record(
                    Opcode::SheetInsert,
                    SHEET,
                    rules,
                    strings.len() as u32,
                ));
                strings.push(rule);
                rules += 1;
            }
        }
        // The fixture has an `:nth-child` rule for `b`, which restyles whole
        // lists, so half of the seeds have spans.
        let tag = 7 + seed % 2;
        // The test's own copy of where each node is.
        let mut children = std::collections::BTreeMap::<u32, Vec<u32>>::new();
        let mut parents = std::collections::BTreeMap::<u32, u32>::new();
        for &node in &nodes {
            let list = node < 100 + LISTS;
            setup.push(record(
                Opcode::CreateElement,
                node,
                if list { 6 } else { tag },
                1,
            ));
            let class = if list { 5 } else { node % 5 };
            setup.push(record(Opcode::SetAttr, node, CLASS, class));
            let parent = if list { BODY } else { 100 + random(LISTS) };
            // The fixture's card anchors a selector that restyles all after it.
            let before = if list { CARD } else { 0 };
            setup.push(record(Opcode::Insert, parent, node, before));
            children.entry(parent).or_default().push(node);
            parents.insert(node, parent);
        }
        for &text in &texts {
            setup.push(record(Opcode::CreateText, text, 0, 0));
        }
        let shadow = seed % 3 == 0;
        if shadow {
            setup.extend([
                record(Opcode::DefineAtom, 14, strings.len() as u32, 1),
                record(Opcode::AttachShadow, SHADOW, HOST, 0),
                record(Opcode::AdoptSheet, SHADOW, SHEET, 0),
                record(Opcode::CreateElement, INNER_LIST, 6, 1),
                record(Opcode::SetAttr, INNER_LIST, CLASS, 5),
                record(Opcode::Insert, SHADOW, INNER_LIST, 0),
                record(Opcode::CreateElement, SLOT, 14, 1),
                record(Opcode::Insert, INNER_LIST, SLOT, 0),
            ]);
            strings.push("slot");
            children.insert(INNER_LIST, vec![SLOT]);
            parents.insert(INNER_LIST, HOST);
        }
        let mut assigned = Vec::new();
        let mut assign = |children: &std::collections::BTreeMap<u32, Vec<u32>>,
                          records: &mut Vec<Record>| {
            let light = children.get(&HOST).cloned().unwrap_or_default();
            if shadow && light != assigned {
                records.push(record(Opcode::AssignSlot, SLOT, 0, 0));
                records.extend(
                    light
                        .iter()
                        .map(|&node| record(Opcode::AssignSlot, SLOT, node, 0)),
                );
                assigned = light;
            }
        };
        assign(&children, &mut setup);
        let mut batches = vec![batch_bytes(&setup, &strings)];
        let (mut document, mut decoder, mut cascade) = load(&pack);
        document.apply_journal(&mut decoder, &batches[0]).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        for step in 0..25 {
            let mut records = Vec::new();
            for _ in 0..=random(4) {
                let all = [nodes.as_slice(), &texts].concat();
                let node = all[random(all.len() as u32) as usize];
                if random(4) == 0 && node < 300 {
                    let class = random(classes.len() as u32);
                    records.push(record(Opcode::SetAttr, node, CLASS, class));
                    continue;
                }
                if let Some(parent) = parents.remove(&node) {
                    records.push(record(Opcode::Remove, parent, node, 0));
                    children.get_mut(&parent).unwrap().retain(|&id| id != node);
                    if random(3) == 0 {
                        continue;
                    }
                }
                let parent = match random(6) {
                    0 => BODY,
                    1 => nodes[random(NODES) as usize],
                    2 if shadow => INNER_LIST,
                    _ => 100 + random(LISTS),
                };
                if std::iter::successors(Some(parent), |id| parents.get(id).copied())
                    .any(|id| id == node)
                {
                    continue;
                }
                let list = children.entry(parent).or_default();
                let index = random(list.len() as u32 + 1) as usize;
                let end = if parent == BODY { CARD } else { 0 };
                let before = list.get(index).copied().unwrap_or(end);
                records.push(record(Opcode::Insert, parent, node, before));
                list.insert(index, node);
                parents.insert(node, parent);
            }
            assign(&children, &mut records);
            let mut strings = classes.to_vec();
            if step == 12 && seed % 2 == 0 {
                records.extend([
                    record(Opcode::CreateSheet, LATE_SHEET, u32::MAX, 0),
                    record(Opcode::AdoptSheet, 1, LATE_SHEET, 0),
                    record(Opcode::SheetInsert, LATE_SHEET, 0, strings.len() as u32),
                ]);
                strings.push(SIBLING_RULES[random(SIBLING_RULES.len() as u32) as usize]);
            }
            batches.push(batch_bytes(&records, &strings));
            let batch = batches.last().unwrap();
            document.apply_journal(&mut decoder, batch).unwrap();
            // Some restyles take in more than one batch.
            if random(4) == 0 {
                continue;
            }
            cascade.update(&mut document, media.clone()).unwrap();
            let (mut fresh, mut fresh_decoder, mut fresh_cascade) = load(&pack);
            for batch in &batches {
                fresh.apply_journal(&mut fresh_decoder, batch).unwrap();
            }
            fresh_cascade.update(&mut fresh, media.clone()).unwrap();
            for &node in &nodes {
                // Reads here see what earlier steps kept for hidden elements.
                let read = |document: &Document, cascade: &Cascade<'_>| {
                    let style = cascade.computed_style(document, id(node), None)?;
                    let width = PropertyDeclarationId::Longhand(LonghandId::Width);
                    Some(style.computed_value_to_string(width))
                };
                let shows = fresh.computed_style(id(node)).is_some();
                if shows || document.computed_style(id(node)).is_none() {
                    assert_eq!(
                        read(&document, &cascade),
                        read(&fresh, &fresh_cascade),
                        "seed {seed}, step {step}, node {node}"
                    );
                }
                let values = |document: &Document| {
                    let style = document.computed_style(id(node))?;
                    Some(
                        [
                            LonghandId::Width,
                            LonghandId::Height,
                            LonghandId::FontSize,
                            LonghandId::Opacity,
                            LonghandId::Display,
                        ]
                        .map(|name| {
                            style.computed_value_to_string(PropertyDeclarationId::Longhand(name))
                        }),
                    )
                };
                let expected = values(&fresh);
                // What moves into a hidden element keeps styles that nothing
                // reads until the element shows.
                if expected.is_none() {
                    continue;
                }
                assert_eq!(
                    values(&document),
                    expected,
                    "seed {seed}, step {step}, node {node}"
                );
            }
        }
    }
}

/// One insert into a long child list looks at the elements around it, and
/// not at every sibling, unless a sibling anchors a `:has()` selector.
#[test]
fn an_insert_into_a_long_list_does_not_look_at_every_sibling() {
    // Spans, since the fixture has an `:nth-child` rule for `b`.
    const COUNT: u32 = 3000;
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let middle = 1000 + COUNT / 2;
    for (rule, before, anchored) in [
        (
            ".list > :last-child, .list > .c1 { width: 12px }",
            middle,
            false,
        ),
        (".list > span + span { height: 12px }", middle, false),
        (
            ".list > .c1:not(:has(> .c2)) { width: 12px }",
            middle,
            false,
        ),
        (
            ":root, :host, .c9::-webkit-slider-thumb, .list > .c1:has(> b > i:only-child) { width: 12px }",
            middle,
            false,
        ),
        (
            "@scope (.list) to (.c2) { .c1 { width: 12px } }",
            middle,
            false,
        ),
        (".list > .c1:has(~ .c2) { width: 12px }", middle, true),
    ] {
        let (mut document, mut decoder, mut cascade) = load(&pack);
        let mut setup = vec![
            record(Opcode::CreateSheet, 900, u32::MAX, 0),
            record(Opcode::AdoptSheet, 1, 900, 0),
            record(Opcode::SheetInsert, 900, 0, 0),
            record(Opcode::CreateElement, 100, 6, 1),
            record(Opcode::SetAttr, 100, CLASS, 1),
            // Before the card, which anchors a selector of the fixture.
            record(Opcode::Insert, BODY, 100, CARD),
        ];
        setup.push(record(Opcode::CreateElement, 200, 7, 1));
        setup.push(record(Opcode::CreateElement, 1000, 7, 1));
        setup.push(record(Opcode::SetAttr, 1000, CLASS, 2));
        setup.push(record(Opcode::Insert, 100, 1000, 0));
        let setup = batch_bytes(&setup, &[rule, "list", "c1"]);
        document.apply_journal(&mut decoder, &setup).unwrap();
        let siblings: Vec<_> = (1001..1000 + COUNT)
            .flat_map(|node| {
                [
                    record(Opcode::CreateElement, node, 7, 1),
                    record(Opcode::Insert, 100, node, 0),
                ]
            })
            .collect();
        for siblings in siblings.chunks(1000) {
            let siblings = batch_bytes(siblings, &[]);
            document.apply_journal(&mut decoder, &siblings).unwrap();
        }
        cascade.update(&mut document, media.clone()).unwrap();
        assert!(document.examined_elements() >= COUNT as usize);
        let edits = [
            record(Opcode::SetAttr, 200, CLASS, 0),
            record(Opcode::Insert, 100, 200, before),
        ];
        let insert = batch_bytes(&edits, &["c2"]);
        document.apply_journal(&mut decoder, &insert).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        let examined = document.examined_elements();
        assert!(document.computed_style(id(200)).is_some());
        if anchored {
            assert_eq!(width(&document, 1000), 12.0);
            assert!(examined >= COUNT as usize / 2, "{examined}");
        } else {
            assert!(examined < 30, "{examined} elements for {rule}");
            // Neither does a new class, as an editor gives the focused block.
            let focus = batch_bytes(&[record(Opcode::SetAttr, middle, CLASS, 0)], &["c1"]);
            document.apply_journal(&mut decoder, &focus).unwrap();
            cascade.update(&mut document, media.clone()).unwrap();
            let examined = document.examined_elements();
            assert!(examined < 30, "{examined} elements for a class and {rule}");
        }
    }
}

/// Stylo notes on an element that its style changed, and visits elements with
/// such a note again until it is cleared.
#[test]
fn elements_that_changed_before_are_not_visited_again() {
    const COUNT: u32 = 500;
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let (mut document, mut decoder, mut cascade) = load(&pack);
    let mut setup = vec![
        record(Opcode::CreateSheet, 900, u32::MAX, 0),
        record(Opcode::AdoptSheet, 1, 900, 0),
        record(Opcode::SheetInsert, 900, 0, 0),
        record(Opcode::SheetInsert, 900, 1, 1),
        record(Opcode::CreateElement, 100, 6, 1),
        record(Opcode::SetAttr, 100, CLASS, 2),
        record(Opcode::Insert, BODY, 100, CARD),
    ];
    for node in 1000..1000 + COUNT {
        setup.push(record(Opcode::CreateElement, node, 7, 1));
        setup.push(record(Opcode::Insert, 100, node, 0));
    }
    let setup = batch_bytes(
        &setup,
        &[
            ".wide { width: 12px }",
            ".list > .mark ~ .end { width: 7px }",
            "list",
        ],
    );
    document.apply_journal(&mut decoder, &setup).unwrap();
    cascade.update(&mut document, media.clone()).unwrap();

    let widen: Vec<_> = (1000..1000 + COUNT)
        .map(|node| record(Opcode::SetAttr, node, CLASS, 0))
        .collect();
    let widen = batch_bytes(&widen, &["wide"]);
    document.apply_journal(&mut decoder, &widen).unwrap();
    cascade.update(&mut document, media.clone()).unwrap();
    assert!(document.restyled_elements() >= COUNT as usize);
    assert_eq!(width(&document, 1000), 12.0);

    // No child is an `.end` that would look for a mark before it.
    let class = batch_bytes(&[record(Opcode::SetAttr, 1000, CLASS, 0)], &["wide mark"]);
    document.apply_journal(&mut decoder, &class).unwrap();
    cascade.update(&mut document, media.clone()).unwrap();
    let examined = document.examined_elements();
    assert!(examined < 30, "{examined} elements");

    // With one, the traversal looks at every child.
    let end = [
        record(Opcode::SetAttr, 1000, CLASS, 0),
        record(Opcode::CreateElement, 2000, 7, 1),
        record(Opcode::SetAttr, 2000, CLASS, 1),
        record(Opcode::Insert, 100, 2000, 0),
    ];
    let end = batch_bytes(&end, &["wide", "end"]);
    document.apply_journal(&mut decoder, &end).unwrap();
    cascade.update(&mut document, media.clone()).unwrap();
    let last = 999 + COUNT;
    let class = batch_bytes(&[record(Opcode::SetAttr, last, CLASS, 0)], &["wide mark"]);
    document.apply_journal(&mut decoder, &class).unwrap();
    cascade.update(&mut document, media).unwrap();
    assert_eq!(width(&document, 2000), 7.0);
    assert_eq!(width(&document, last), 12.0);
    assert!(document.examined_elements() >= COUNT as usize);
    let visited = document.restyled_elements();
    assert!(visited < 30, "{visited} elements");
}

/// A `:has()` that looks only at what an element contains stays the same when
/// siblings come and go. The first rule with `+` or `~` changes that.
#[test]
fn an_insert_restyles_the_has_anchors_that_look_at_siblings() {
    const ROWS: u32 = 400;
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let (mut document, mut decoder, mut cascade) = load(&pack);
    let mut setup = vec![
        record(Opcode::CreateSheet, 900, u32::MAX, 0),
        record(Opcode::AdoptSheet, 1, 900, 0),
        record(Opcode::SheetInsert, 900, 0, 0),
        record(Opcode::SheetInsert, 900, 1, 1),
        // Before the card, which anchors a selector of the fixture.
        record(Opcode::CreateElement, 100, 6, 1),
        record(Opcode::Insert, BODY, 100, CARD),
    ];
    for row in (1000..1000 + 2 * ROWS).step_by(2) {
        setup.extend([
            record(Opcode::CreateElement, row, 6, 1),
            record(Opcode::SetAttr, row, CLASS, 2),
            record(Opcode::CreateElement, row + 1, 7, 1),
            record(Opcode::SetAttr, row + 1, CLASS, 3),
            record(Opcode::Insert, row, row + 1, 0),
            record(Opcode::Insert, 100, row, 0),
        ]);
    }
    let rules = [
        ".row:has(> .icon) { width: 12px }",
        ".row:has(.icon) > .icon { width: 13px }",
        "row",
        "icon",
    ];
    let setup = batch_bytes(&setup, &rules);
    document.apply_journal(&mut decoder, &setup).unwrap();
    cascade.update(&mut document, media.clone()).unwrap();
    let mut insert = |node: u32, class: &str, sheet: &[Record], rule: &str| {
        let mut edits = sheet.to_vec();
        edits.extend([
            record(Opcode::CreateElement, node, 6, 1),
            record(Opcode::SetAttr, node, CLASS, 0),
            record(Opcode::Insert, 100, node, 1000 + ROWS),
        ]);
        let edits = batch_bytes(&edits, &[class, rule]);
        document.apply_journal(&mut decoder, &edits).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        (document.restyled_elements(), width(&document, 1000))
    };
    let (restyled, first) = insert(200, "row", &[], "");
    assert!(restyled < 10, "{restyled} elements");
    assert_eq!(first, 12.0);
    let rule = record(Opcode::SheetInsert, 900, 2, 1);
    insert(201, "row", &[rule], ".row:has(~ .last) { width: 14px }");
    let (_, first) = insert(202, "last", &[], "");
    assert_eq!(first, 14.0);
}

/// An editor's `* + *` reaches one element past a new block, also beside rules
/// that count the children of something else.
#[test]
fn an_insert_restyles_as_far_as_sibling_selectors_reach() {
    const ROWS: u32 = 400;
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let middle = 1000 + ROWS;
    for (rules, limit, second) in [
        (
            [
                ".list > * + * { width: 12px }",
                ".other > * ~ * { width: 9px }",
            ],
            12,
            12.0,
        ),
        (
            [
                ".list > .new + * + * { width: 13px }",
                ".other div:nth-child(2n) { width: 9px }",
            ],
            16,
            13.0,
        ),
        (
            [".list > .new ~ * { width: 14px }", "p { width: 9px }"],
            2000,
            14.0,
        ),
        (
            [".list :is(.new ~ *) { width: 15px }", "p { width: 9px }"],
            2000,
            15.0,
        ),
    ] {
        let (mut document, mut decoder, mut cascade) = load(&pack);
        let mut setup = vec![
            record(Opcode::CreateSheet, 900, u32::MAX, 0),
            record(Opcode::AdoptSheet, 1, 900, 0),
            record(Opcode::SheetInsert, 900, 0, 0),
            record(Opcode::SheetInsert, 900, 1, 1),
            record(Opcode::CreateElement, 100, 6, 1),
            record(Opcode::SetAttr, 100, CLASS, 2),
            record(Opcode::Insert, BODY, 100, CARD),
        ];
        for row in (1000..1000 + 2 * ROWS).step_by(2) {
            setup.extend([
                record(Opcode::CreateElement, row, 6, 1),
                record(Opcode::CreateElement, row + 1, 7, 1),
                record(Opcode::Insert, row, row + 1, 0),
                record(Opcode::Insert, 100, row, 0),
            ]);
        }
        let setup = batch_bytes(&setup, &[rules[0], rules[1], "list"]);
        document.apply_journal(&mut decoder, &setup).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        let insert = batch_bytes(
            &[
                record(Opcode::CreateElement, 200, 6, 1),
                record(Opcode::SetAttr, 200, CLASS, 0),
                record(Opcode::Insert, 100, 200, middle),
            ],
            &["new"],
        );
        document.apply_journal(&mut decoder, &insert).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        let restyled = document.restyled_elements();
        assert!(restyled < limit, "{}: {restyled} elements", rules[0]);
        assert_eq!(width(&document, middle + 2), second, "{}", rules[0]);
        let remove = batch_bytes(&[record(Opcode::Remove, 100, 200, 0)], &[]);
        document.apply_journal(&mut decoder, &remove).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        assert!(document.restyled_elements() < limit, "{}", rules[0]);
    }
}

/// More children than a restyle keeps a list of, put into a list that has
/// styles, and as many as it does keep.
#[test]
fn many_children_put_into_a_styled_list_all_get_styles() {
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    for count in [1000, 1100] {
        let mut setup = vec![
            record(Opcode::CreateSheet, 900, u32::MAX, 0),
            record(Opcode::AdoptSheet, 1, 900, 0),
            record(Opcode::SheetInsert, 900, 0, 0),
            record(Opcode::CreateElement, 100, 6, 1),
            record(Opcode::SetAttr, 100, CLASS, 1),
            record(Opcode::Insert, BODY, 100, CARD),
        ];
        for node in 101..111 {
            setup.push(record(Opcode::CreateElement, node, 7, 1));
            setup.push(record(Opcode::Insert, 100, node, 0));
        }
        let rule = ".list > span { width: 12px }";
        let setup = batch_bytes(&setup, &[rule, "list"]);
        let (mut document, mut decoder, mut cascade) = load(&pack);
        document.apply_journal(&mut decoder, &setup).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        let added = 1000..1000 + count;
        let edits: Vec<_> = added
            .clone()
            .flat_map(|node| {
                [
                    record(Opcode::CreateElement, node, 7, 1),
                    record(Opcode::Insert, 100, node, 105),
                ]
            })
            .collect();
        document
            .apply_journal(&mut decoder, &batch_bytes(&edits, &[]))
            .unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        for node in added.chain(101..111) {
            let style = document.computed_style(id(node));
            assert!(style.is_some(), "{node} of {count} has no style");
            assert_eq!(width(&document, node), 12.0, "{node} of {count}");
        }
    }
}

/// A class change restyles an anchor whose `:has()` search was skipped by the filter.
#[test]
fn class_changes_reach_has_selectors_that_were_rejected_without_a_search() {
    const SHADOW: u32 = 104;
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    // The changed element, the anchor, and the parent of the two siblings.
    for (rules, changed, anchor, parent) in [
        (
            [
                ".list:has(> .c4) { height: 1px }",
                ".c3:has(~ .c4) { width: 21px }",
            ],
            102,
            101,
            100,
        ),
        (
            [
                ".list:has(.c3) { height: 1px }",
                ".list:has(.c4) { width: 21px }",
            ],
            103,
            100,
            100,
        ),
        (
            [
                ".list:has(.c4) { height: 1px }",
                ".c3:has(~ span .c4) { width: 21px }",
            ],
            103,
            101,
            100,
        ),
        (
            [
                ".c3:has(~ .c4) { height: 1px }",
                ".c3:has(~ .c4) { width: 21px }",
            ],
            102,
            101,
            SHADOW,
        ),
    ] {
        let (mut document, mut decoder, mut cascade) = load(&pack);
        let setup = [
            record(Opcode::CreateSheet, 900, u32::MAX, 0),
            record(Opcode::AdoptSheet, 1, 900, 0),
            record(Opcode::SheetInsert, 900, 0, 0),
            record(Opcode::SheetInsert, 900, 1, 1),
            record(Opcode::CreateElement, 100, 6, 1),
            record(Opcode::SetAttr, 100, CLASS, 2),
            record(Opcode::Insert, BODY, 100, CARD),
            record(Opcode::CreateElement, 105, 6, 1),
            record(Opcode::Insert, BODY, 105, CARD),
            record(Opcode::AttachShadow, SHADOW, 105, 0),
            record(Opcode::AdoptSheet, SHADOW, 900, 0),
            record(Opcode::CreateElement, 101, 7, 1),
            record(Opcode::SetAttr, 101, CLASS, 3),
            record(Opcode::Insert, parent, 101, 0),
            record(Opcode::CreateElement, 102, 7, 1),
            record(Opcode::Insert, parent, 102, 0),
            record(Opcode::CreateElement, 103, 7, 1),
            record(Opcode::Insert, 102, 103, 0),
        ];
        let setup = batch_bytes(&setup, &[rules[0], rules[1], "list", "c3"]);
        document.apply_journal(&mut decoder, &setup).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        let edit = batch_bytes(&[record(Opcode::SetAttr, changed, CLASS, 0)], &["c4"]);
        document.apply_journal(&mut decoder, &edit).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        assert_eq!(width(&document, anchor), 21.0, "{rules:?}");
    }
}

/// An element that a class change brought in reach of a selector without a
/// match is restyled when a later edit of a child list completes the match.
#[test]
fn child_list_edits_reach_selectors_that_a_class_change_brought_in_reach() {
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    // 100 holds 101, and 101 holds 102. Each case gives a class to one of them,
    // then empties 102 or puts 104 before an element, and looks at another.
    let empty = record(Opcode::Remove, 102, 103, 0);
    let before = |node| record(Opcode::Insert, node - 1, 104, node);
    for (rule, changed, edit, styled) in [
        (".d :empty { width: 20px }", 100, empty, 102),
        (".x:empty { width: 20px }", 102, empty, 102),
        (".d > div > :not(:empty) { width: 20px }", 100, empty, 102),
        ("i + .x { width: 20px }", 102, before(102), 102),
        ("i ~ .x { width: 20px }", 102, before(102), 102),
        (".d i + .d { width: 20px }", 100, before(102), 102),
        (".d i + div { width: 20px }", 100, before(102), 102),
        (".d i ~ div { width: 20px }", 100, before(102), 102),
        (".d i + div > div { width: 20px }", 100, before(101), 102),
        (".d :first-child { width: 20px }", 100, before(102), 104),
        (".d :last-child { width: 20px }", 100, before(102), 102),
        (
            "@scope (.d) { i + div { width: 20px } }",
            100,
            before(102),
            102,
        ),
        ("@scope (.d) { :empty { width: 20px } }", 100, empty, 102),
        (
            "div { .d & + div, .d i + & { width: 20px } }",
            100,
            before(102),
            102,
        ),
    ] {
        let setup = [
            record(Opcode::CreateSheet, 900, u32::MAX, 0),
            record(Opcode::AdoptSheet, 1, 900, 0),
            record(Opcode::SheetInsert, 900, 0, 0),
            record(Opcode::DefineAtom, 14, 1, 1),
            record(Opcode::CreateElement, 100, 6, 1),
            record(Opcode::CreateElement, 101, 6, 1),
            record(Opcode::CreateElement, 102, 6, 1),
            record(Opcode::CreateElement, 103, 7, 1),
            record(Opcode::CreateElement, 104, 14, 1),
            record(Opcode::Insert, BODY, 100, CARD),
            record(Opcode::Insert, 100, 101, 0),
            record(Opcode::Insert, 101, 102, 0),
            record(Opcode::Insert, 102, 103, 0),
        ];
        let batches = [
            batch_bytes(&setup, &[rule, "i"]),
            batch_bytes(&[record(Opcode::SetAttr, changed, CLASS, 0)], &["d x"]),
            batch_bytes(&[edit], &[]),
        ];
        let (mut document, mut decoder, mut cascade) = load(&pack);
        for batch in &batches {
            document.apply_journal(&mut decoder, batch).unwrap();
            cascade.update(&mut document, media.clone()).unwrap();
        }
        let (mut fresh, mut fresh_decoder, mut fresh_cascade) = load(&pack);
        for batch in &batches {
            fresh.apply_journal(&mut fresh_decoder, batch).unwrap();
        }
        fresh_cascade.update(&mut fresh, media.clone()).unwrap();
        let value = |document: &Document| {
            let style = document.computed_style(id(styled)).unwrap();
            style.computed_value_to_string(style::properties::PropertyDeclarationId::Longhand(
                style::properties::LonghandId::Width,
            ))
        };
        assert_eq!(value(&document), value(&fresh), "{rule}");
    }
}

/// Elements that take their variables from the same parent share what the values
/// in a rule come to, also where each has a style attribute of its own.
#[test]
fn values_with_variables_are_parsed_once_for_a_parent() {
    let rgb = |r, g, b| style::color::AbsoluteColor::srgb_legacy(r, g, b, 1.0);
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let (mut document, mut decoder, mut cascade) = load(&pack);
    let rules = [
        "span { background-color: var(--ink, lime); margin: var(--size, 2px) }",
        ".red { --ink: red; color: teal }",
        ".blue { --ink: blue; cursor: pointer }",
        ".own { --ink: olive }",
    ];
    let mut strings: Vec<String> = rules.map(str::to_owned).into();
    let mut setup = vec![
        record(Opcode::CreateSheet, 900, u32::MAX, 0),
        record(Opcode::AdoptSheet, 1, 900, 0),
        record(Opcode::CreateElement, 100, 6, 1),
        record(Opcode::Insert, BODY, 100, CARD),
    ];
    for index in 0..rules.len() as u32 {
        setup.push(record(Opcode::SheetInsert, 900, index, index));
    }
    for node in 101..201 {
        setup.push(record(Opcode::CreateElement, node, 7, 1));
        setup.push(record(Opcode::Insert, 100, node, 0));
        let style = strings.len() as u32;
        setup.push(record(Opcode::SetStyle, node, 13, style));
        strings.push(format!("{node}px"));
    }
    // One has a variable of its own.
    let own = strings.len() as u32;
    setup.push(record(Opcode::SetAttr, 150, CLASS, own));
    strings.push("own".into());
    let strings: Vec<&str> = strings.iter().map(String::as_str).collect();
    let setup = batch_bytes(&setup, &strings);
    document.apply_journal(&mut decoder, &setup).unwrap();
    cascade.update(&mut document, media.clone()).unwrap();
    let color = |document: &Document, node| {
        let css = document.computed_style(id(node)).unwrap();
        css.resolve_color(&css.get_background().background_color)
    };
    for (class, expected) in [
        ("red", rgb(255, 0, 0)),
        ("blue", rgb(0, 0, 255)),
        ("", rgb(0, 255, 0)),
    ] {
        let edit = batch_bytes(&[record(Opcode::SetAttr, 100, CLASS, 0)], &[class]);
        document.apply_journal(&mut decoder, &edit).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        assert!(document.restyled_elements() > 100);
        assert_eq!(color(&document, 101), expected);
        assert_eq!(color(&document, 200), expected);
        assert_eq!(color(&document, 150), rgb(128, 128, 0));
        // A color and a margin, once for the parent and once for the other.
        let parsed = document.parsed_values();
        assert!((1..20).contains(&parsed), "{class}: {parsed} values");
    }
}

/// Elements in reach of the same rules keep sharing one style when a variable
/// changes further up, however many other styles lie between them.
#[test]
fn a_changed_variable_makes_each_style_once() {
    const KINDS: u32 = 50;
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let (mut document, mut decoder, mut cascade) = load(&pack);
    let mut strings: Vec<String> = [":root { --ink: red }", ":root.blue { --ink: blue }"]
        .map(str::to_owned)
        .into();
    strings.extend((0..KINDS).map(|kind| {
        format!(
            ".k{kind} {{ color: var(--ink); width: {kind}px }} .k{kind}::before {{ content: 'x' }}"
        )
    }));
    strings.extend((0..KINDS).map(|kind| format!("k{kind}")));
    strings.push("a".into());
    strings.push("href".into());
    strings.push("#x".into());
    let name = strings.len() as u32 - 3;
    let mut setup = vec![
        record(Opcode::DefineAtom, 40, name, 1),
        record(Opcode::DefineAtom, 41, name + 1, 2),
        record(Opcode::CreateSheet, 900, u32::MAX, 0),
        record(Opcode::AdoptSheet, 1, 900, 0),
    ];
    for index in 0..2 + KINDS {
        setup.push(record(Opcode::SheetInsert, 900, index, index));
    }
    // Blocks with one of each kind, half of them links.
    let block = |index: u32| 1000 * (index + 1);
    let child = |index: u32, kind: u32| block(index) + 1 + kind;
    for index in 0..4 {
        setup.push(record(Opcode::CreateElement, block(index), 6, 1));
        setup.push(record(Opcode::Insert, BODY, block(index), CARD));
        for kind in 0..KINDS {
            let node = child(index, kind);
            let tag = if kind % 2 == 0 { 40 } else { 7 };
            setup.push(record(Opcode::CreateElement, node, tag, 1));
            setup.push(record(Opcode::SetAttr, node, CLASS, 2 + KINDS + kind));
            if kind % 2 == 0 {
                setup.push(record(Opcode::SetAttr, node, 41, name + 2));
            }
            setup.push(record(Opcode::Insert, block(index), node, 0));
        }
    }
    let strings: Vec<&str> = strings.iter().map(String::as_str).collect();
    let setup = batch_bytes(&setup, &strings);
    document.apply_journal(&mut decoder, &setup).unwrap();
    cascade.update(&mut document, media.clone()).unwrap();
    for class in ["blue", ""] {
        let edit = batch_bytes(&[record(Opcode::SetAttr, HTML, CLASS, 0)], &[class]);
        document.apply_journal(&mut decoder, &edit).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        assert!(document.restyled_elements() > 4 * KINDS as usize);
        let blue = f32::from(u8::from(!class.is_empty()));
        for kind in 0..KINDS {
            let first = document.computed_style(id(child(0, kind))).unwrap();
            assert_eq!(
                first.get_color().raw_components()[..3],
                [1.0 - blue, 0.0, blue]
            );
            for index in 1..4 {
                let other = document.computed_style(id(child(index, kind))).unwrap();
                assert!(
                    style::servo_arc::Arc::ptr_eq(&first, &other),
                    "'{class}': kind {kind} in block {index}"
                );
            }
        }
    }
}

/// Puts rows with a class and a `style` attribute of their own in the body, each
/// with a `<span>` in it, below a page with these rules.
fn page_of_rows<'a>(
    pack: &'a Pack,
    rules: &str,
    count: u32,
    style: impl Fn(u32) -> String,
) -> (Document, BatchDecoder, Cascade<'a>) {
    let (mut document, mut decoder, mut cascade) = load(pack);
    let mut strings = vec![rules.to_owned(), "row".into(), "style".into()];
    let mut setup = vec![
        record(Opcode::DefineAtom, 40, 2, 2),
        record(Opcode::SetText, CSS, 0, 0),
    ];
    for index in 0..count {
        let row = 1000 + 2 * index;
        setup.extend([
            record(Opcode::CreateElement, row, 6, 1),
            record(Opcode::SetAttr, row, CLASS, 1),
            record(Opcode::SetAttr, row, 40, strings.len() as u32),
            record(Opcode::CreateElement, row + 1, 7, 1),
            record(Opcode::Insert, row, row + 1, 0),
            record(Opcode::Insert, BODY, row, CARD),
        ]);
        strings.push(style(index));
    }
    let strings: Vec<&str> = strings.iter().map(String::as_str).collect();
    let setup = batch_bytes(&setup, &strings);
    document.apply_journal(&mut decoder, &setup).unwrap();
    let media = screen(800.0, 600.0, 1.0);
    cascade.update(&mut document, media).unwrap();
    (document, decoder, cascade)
}

/// A place, a size or a variable of its own does not keep an element from
/// sharing the styles of what is in it with others.
#[test]
fn what_is_in_elements_with_an_inline_style_shares_its_style() {
    const ROWS: u32 = 40;
    let pack = fixture();
    let rules = ":root { --ink: red } :root.blue { --ink: blue }
        .row { --gap: 2px; color: var(--ink); display: flex }
        .row > span { background: var(--ink); padding: var(--own, var(--gap)) }";
    let styles: [fn(u32) -> String; 4] = [
        |index| format!("top: {index}px"),
        |index| format!("position: absolute; display: grid; top: {index}px"),
        |index| format!("--own: {}px; top: {index}px", index % 3),
        |index| format!("width: var(--gap); background-color: rgb({index} 0 0)"),
    ];
    for style in styles {
        let text = style(4);
        let (mut document, mut decoder, mut cascade) = page_of_rows(&pack, rules, ROWS, style);
        for class in ["blue", ""] {
            let edit = batch_bytes(&[record(Opcode::SetAttr, HTML, CLASS, 0)], &[class]);
            document.apply_journal(&mut decoder, &edit).unwrap();
            cascade
                .update(&mut document, screen(800.0, 600.0, 1.0))
                .unwrap();
            let style = |node| document.computed_style(id(node)).unwrap();
            let blue = f32::from(u8::from(!class.is_empty()));
            for index in 0..ROWS {
                let row = style(1000 + 2 * index);
                let ink = [1.0 - blue, 0.0, blue];
                assert_eq!(row.get_color().raw_components()[..3], ink, "{text}");
            }
            // The first ones are what the others are compared with.
            for index in 6..ROWS {
                let [one, other] = [index % 3 + 3, index].map(|row| style(1001 + 2 * row));
                assert!(Arc::ptr_eq(&one, &other), "{text}: '{class}' in {index}");
            }
        }
    }
}

/// An inline style that changes what other values come to, in the element or in
/// what is in it, is not taken for one that only adds a value.
#[test]
fn an_inline_style_reaches_the_values_that_depend_on_it() {
    use style::properties::{LonghandId, PropertyDeclarationId};
    let styles = [
        ("display: flex", ["flex", "5px", "block"]),
        ("display: block", ["block", "5px", "inline"]),
        ("position: static", ["inline", "5px", "inline"]),
        ("width: var(--none)", ["block", "auto", "inline"]),
        ("float: left; position: static", ["block", "5px", "inline"]),
        ("width: 7px; width: 9px", ["block", "9px", "inline"]),
        (
            "position: static; display: contents",
            ["contents", "5px", "inline"],
        ),
    ];
    let count = styles.len() as u32;
    let pack = fixture();
    let rules = ".row { position: absolute; display: inline; width: 5px } .blue { --ink: blue }";
    let (mut document, mut decoder, mut cascade) = page_of_rows(&pack, rules, 4 * count, |index| {
        styles[(index % count) as usize].0.to_owned()
    });
    for class in ["blue", ""] {
        for index in 0..4 * count {
            let (inline, expected) = styles[(index % count) as usize];
            let value = |node, property| {
                let style = document.computed_style(id(node)).unwrap();
                style.computed_value_to_string(PropertyDeclarationId::Longhand(property))
            };
            let row = 1000 + 2 * index;
            let values = [
                value(row, LonghandId::Display),
                value(row, LonghandId::Width),
                value(row + 1, LonghandId::Display),
            ];
            assert_eq!(values, expected, "{inline} in row {index}");
        }
        let edit = batch_bytes(&[record(Opcode::SetAttr, HTML, CLASS, 0)], &[class]);
        document.apply_journal(&mut decoder, &edit).unwrap();
        cascade
            .update(&mut document, screen(800.0, 600.0, 1.0))
            .unwrap();
    }
}

/// Elements with different variables share what a value comes to, if it reads none
/// of those. The font size keeps them from taking the rest from another element.
#[test]
fn values_with_variables_are_parsed_once_where_these_are_the_same() {
    const ROWS: u32 = 40;
    let pack = fixture();
    let rules = ":root { --ink: red } :root.blue { --ink: blue }
        .row { background-color: var(--ink); z-index: var(--level, 3) }";
    let (mut document, mut decoder, mut cascade) = page_of_rows(&pack, rules, ROWS, |index| {
        let level = if index % 2 == 0 { "" } else { "; --level: 7" };
        format!("font-size: {}px; --own: {index}{level}", index + 1)
    });
    for class in ["blue", ""] {
        let edit = batch_bytes(&[record(Opcode::SetAttr, HTML, CLASS, 0)], &[class]);
        document.apply_journal(&mut decoder, &edit).unwrap();
        cascade
            .update(&mut document, screen(800.0, 600.0, 1.0))
            .unwrap();
        let parsed = document.parsed_values();
        assert!((1..10).contains(&parsed), "{class}: {parsed} values");
        let blue = f32::from(u8::from(!class.is_empty()));
        for index in 0..ROWS {
            let css = document.computed_style(id(1000 + 2 * index)).unwrap();
            let color = css.resolve_color(&css.get_background().background_color);
            assert_eq!(color.raw_components()[..3], [1.0 - blue, 0.0, blue]);
            let level =
                css.computed_value_to_string(style::properties::PropertyDeclarationId::Longhand(
                    style::properties::LonghandId::ZIndex,
                ));
            assert_eq!(level, if index % 2 == 0 { "3" } else { "7" });
        }
    }
}

/// Rules that each match one element and only declare variables leave it all
/// values that do not read these, and the others come to what they say.
#[test]
fn rules_with_only_variables_leave_the_other_values_shared() {
    use style::properties::{LonghandId, PropertyDeclarationId};
    const ROWS: u32 = 40;
    let pack = fixture();
    let mut rules = String::from(
        ":root { --ink: red } :root.blue { --ink: blue }
        .row { --label: 0; --twice: var(--other, 1px); display: block; color: var(--ink);
            background-image: linear-gradient(var(--ink), white); z-index: var(--label);
            margin-top: calc(var(--twice) * 2); padding-left: var(--size, 3px) }",
    );
    for index in 0..ROWS {
        let more = match index % 8 {
            // Another variable reads it, or another property depends on it.
            4 => "--other: 5px",
            5 => "--size: revert",
            6 => "--size: var(--twice)",
            3 => "--size: var(--mine); --mine: 4px",
            7 => "--size: none",
            _ => "--unread: 1",
        };
        rules += &format!(".row[style='top: {index}px'] {{ --label: {index}; {more} }}");
    }
    let (mut document, mut decoder, mut cascade) =
        page_of_rows(&pack, &rules, ROWS, |index| format!("top: {index}px"));
    for class in ["blue", ""] {
        let edit = batch_bytes(&[record(Opcode::SetAttr, HTML, CLASS, 0)], &[class]);
        document.apply_journal(&mut decoder, &edit).unwrap();
        cascade
            .update(&mut document, screen(800.0, 600.0, 1.0))
            .unwrap();
        let style = |index| document.computed_style(id(1000 + 2 * index)).unwrap();
        let blue = f32::from(u8::from(!class.is_empty()));
        for index in 0..ROWS {
            let row = style(index);
            let value =
                |property| row.computed_value_to_string(PropertyDeclarationId::Longhand(property));
            assert_eq!(
                row.get_color().raw_components()[..3],
                [1.0 - blue, 0.0, blue]
            );
            assert_eq!(value(LonghandId::ZIndex), index.to_string());
            assert_eq!(value(LonghandId::Top), format!("{index}px"));
            let [margin, padding] = match index % 8 {
                4 => ["10px", "3px"],
                7 => ["2px", "0px"],
                6 => ["2px", "1px"],
                3 => ["2px", "4px"],
                _ => ["2px", "3px"],
            };
            assert_eq!(value(LonghandId::MarginTop), margin, "row {index}");
            assert_eq!(value(LonghandId::PaddingLeft), padding, "row {index}");
        }
        let gradient = |index| std::ptr::from_ref(style(index).get_background()).addr();
        // The first one is what the others are compared with.
        for index in (8..ROWS).filter(|index| index % 8 < 3) {
            assert_eq!(gradient(1), gradient(index), "'{class}' in {index}");
        }
    }
}

/// What is in elements that only a rule with variables sets apart shares all but
/// what reads these, also where that is further inside.
#[test]
fn what_is_below_rules_with_only_variables_shares_other_values() {
    use style::{
        properties::{LonghandId, PropertyDeclarationId},
        selector_parser::PseudoElement,
    };
    const ROWS: u32 = 40;
    let pack = fixture();
    let mut rules = String::from(
        ":root { --ink: red } :root.blue { --ink: blue } .row { --label: 0; --size: 0px; --own: 1px }
        .row { z-index: var(--label); letter-spacing: var(--size) }
        .row::before { content: 'x'; z-index: var(--label); margin-top: calc(var(--size) + 1px);
            background-image: linear-gradient(var(--ink), white) }
        .row::after { content: 'z'; z-index: inherit }
        span { --twice: calc(var(--size) * 2); --own: 7px; text-indent: var(--own);
            background-image: linear-gradient(var(--ink), white) }
        span::before { content: 'y'; margin-top: var(--twice); z-index: var(--label) }",
    );
    for index in 0..ROWS {
        let size = match index % 4 {
            2 => "--own: 9px",
            3 => "--size: 5px",
            _ => "",
        };
        rules += &format!(".row[style='top: {index}px'] {{ --label: {index}; {size} }}");
    }
    let (mut document, mut decoder, mut cascade) =
        page_of_rows(&pack, &rules, ROWS, |index| format!("top: {index}px"));
    let before = PseudoElement::Before;
    for class in ["blue", ""] {
        let edit = batch_bytes(&[record(Opcode::SetAttr, HTML, CLASS, 0)], &[class]);
        document.apply_journal(&mut decoder, &edit).unwrap();
        cascade
            .update(&mut document, screen(800.0, 600.0, 1.0))
            .unwrap();
        let generated = |node| document.pseudo_style(id(node), before).unwrap();
        for index in 0..ROWS {
            let row = 1000 + 2 * index;
            let sizes = if index % 4 == 3 {
                ["6px", "10px"]
            } else {
                ["1px", "0px"]
            };
            for (node, size) in [(row, sizes[0]), (row + 1, sizes[1])] {
                let css = generated(node);
                let value = |property| {
                    css.computed_value_to_string(PropertyDeclarationId::Longhand(property))
                };
                assert_eq!(value(LonghandId::MarginTop), size, "{node}");
                assert_eq!(value(LonghandId::ZIndex), index.to_string());
            }
            // What it inherits, and a variable that it has a value of its own for.
            let css = document.computed_style(id(row + 1)).unwrap();
            let value =
                |property| css.computed_value_to_string(PropertyDeclarationId::Longhand(property));
            let spacing = if index % 4 == 3 { "5px" } else { "normal" };
            assert_eq!(value(LonghandId::LetterSpacing), spacing, "{row}");
            assert_eq!(value(LonghandId::TextIndent), "7px", "{row}");
            let after = document
                .pseudo_style(id(row), PseudoElement::After)
                .unwrap();
            let inherited =
                after.computed_value_to_string(PropertyDeclarationId::Longhand(LonghandId::ZIndex));
            assert_eq!(inherited, index.to_string());
        }
        let gradient =
            |index: u32| std::ptr::from_ref(generated(1000 + 2 * index).get_background()).addr();
        for index in (8..ROWS).filter(|index| index % 4 < 3) {
            assert_eq!(gradient(4), gradient(index), "'{class}' in {index}");
        }
    }
}

/// Where a rule with only variables leads to more than the value that reads them,
/// all rules are cascaded together.
#[test]
fn rules_with_only_variables_reach_what_depends_on_their_values() {
    use style::properties::{LonghandId, PropertyDeclarationId};
    const ROWS: u32 = 24;
    let pack = fixture();
    // The size of the font counts for lengths, a position for `display`, a layer for
    // what it reverts to, and a side for which margin a logical one is.
    let cases = [
        (
            ".row { font-size: var(--own, 10px); width: 2em }",
            "20px",
            LonghandId::Width,
            ["20px", "40px"],
        ),
        (
            ".row { position: absolute; display: var(--own, block) }",
            "inline-flex",
            LonghandId::Display,
            ["block", "flex"],
        ),
        (
            "@layer { .row { width: var(--own, 3px) } } .row { width: revert-layer }",
            "8px",
            LonghandId::Width,
            ["3px", "8px"],
        ),
        (
            ".row { direction: var(--own, ltr); margin: 0; margin-inline-start: 7px }",
            "rtl",
            LonghandId::MarginLeft,
            ["7px", "0px"],
        ),
        (
            ".row { --own: 4px } .row.row.row { --own: 6px } .row { width: var(--own) }",
            "9px",
            LonghandId::Width,
            ["6px", "6px"],
        ),
    ];
    for (rules, own, property, expected) in cases {
        let mut css = rules.to_owned();
        for index in 0..ROWS {
            let name = if index % 2 == 0 { "--other" } else { "--own" };
            css += &format!(".row[style='top: {index}px'] {{ {name}: {own}; --n: {index} }}");
        }
        let (document, ..) = page_of_rows(&pack, &css, ROWS, |index| format!("top: {index}px"));
        for index in 0..ROWS {
            let style = document.computed_style(id(1000 + 2 * index)).unwrap();
            let value = style.computed_value_to_string(PropertyDeclarationId::Longhand(property));
            assert_eq!(value, expected[index as usize % 2], "{rules} in {index}");
        }
    }
}

/// An element with `display: none` has no styles for its `::before`, but gets one
/// in whatever way it shows, and a script can read it before that.
#[test]
fn the_pseudo_elements_of_a_hidden_element_get_styles_when_it_shows() {
    use style::{properties::LonghandId, selector_parser::PseudoElement};
    let before = PseudoElement::Before;
    let pack = fixture();
    let rules = ".row { --size: 6px } .row::before { content: 'x'; width: var(--size) }
        :root { --shown: none } :root.shown { --shown: block }
        .shown .row[style*=top] { display: block !important }";
    let styles = [
        "display: none",
        "display: var(--shown)",
        "top: 0; display: none",
    ];
    let count = styles.len() as u32;
    let (mut document, mut decoder, mut cascade) = page_of_rows(&pack, rules, count, |index| {
        styles[index as usize].to_owned()
    });
    let width = |css: Arc<style::properties::ComputedValues>| {
        css.computed_value_to_string(style::properties::PropertyDeclarationId::Longhand(
            LonghandId::Width,
        ))
    };
    let edits = [
        record(Opcode::SetAttr, HTML, CLASS, 0),
        record(Opcode::SetAttr, 1000, 40, 1),
    ];
    let texts = [["", "display: none"], ["shown", "display: flex"]];
    for round in 0..4 {
        let shown = round % 2 == 1;
        let edit = batch_bytes(&edits, &texts[round % 2]);
        document.apply_journal(&mut decoder, &edit).unwrap();
        cascade
            .update(&mut document, screen(800.0, 600.0, 1.0))
            .unwrap();
        for index in 0..count {
            let row = id(1000 + 2 * index);
            let kept = document.pseudo_style(row, before);
            assert_eq!(kept.is_some(), shown, "{}", styles[index as usize]);
            let read = cascade.computed_style(&document, row, Some(&before));
            assert_eq!(width(read.unwrap()), "6px");
        }
    }
}

/// Another size of the window restyles what the rules in a flipped `@media`
/// match, and all of the page only where a rule in one can reach all.
#[test]
fn a_flipped_media_query_restyles_what_its_rules_match() {
    const ROWS: u32 = 200;
    // It has a sheet with a `media` attribute that flips as well.
    let pack = fixture();
    for (rule, limit) in [
        (
            "@media (width < 500px) { #none, .card.card { width: 7px } }",
            10,
        ),
        (
            ".card.card { @media (width < 500px) { width: 7px; &.none { width: 9px } } }",
            10,
        ),
        (
            "@media (width < 500px) { @supports (width: 1px) { .card.card { width: 7px } } }",
            10,
        ),
        (
            "@media (width < 500px) { @layer x { .card.card { width: 7px !important } } }",
            usize::MAX,
        ),
    ] {
        let rules = format!(".card.card {{ width: 1px }} {rule}");
        let (mut document, _, mut cascade) =
            page_of_rows(&pack, &rules, ROWS, |index| format!("top: {index}px"));
        for (size, card) in [(400.0, 7.0), (800.0, 1.0), (400.0, 7.0)] {
            cascade
                .update(&mut document, screen(size, 600.0, 1.0))
                .unwrap();
            assert_eq!(width(&document, CARD), card, "{rule}");
            let restyled = document.restyled_elements();
            assert!((1..limit).contains(&restyled), "{rule}: {restyled}");
        }
    }
}

/// Children get a new style from a changed parent only where a value they
/// inherit changed.
#[test]
fn only_inherited_changes_give_the_children_new_styles() {
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let (mut document, mut decoder, mut cascade) = load(&pack);
    let mut setup = vec![
        record(Opcode::CreateSheet, 900, u32::MAX, 0),
        record(Opcode::AdoptSheet, 1, 900, 0),
        record(Opcode::CreateElement, 100, 6, 1),
        record(Opcode::Insert, BODY, 100, CARD),
    ];
    let rules = [
        "span { height: 5px; background-color: lime }",
        ".back { background-color: red }",
        ".none { }",
        ".ink { color: red }",
        ".variable { --size: 3px }",
    ];
    for index in 0..rules.len() as u32 {
        setup.push(record(Opcode::SheetInsert, 900, index, index));
    }
    for node in 101..131 {
        setup.push(record(Opcode::CreateElement, node, 7, 1));
        setup.push(record(
            Opcode::Insert,
            if node < 121 { 100 } else { 101 },
            node,
            0,
        ));
    }
    let setup = batch_bytes(&setup, &rules);
    document.apply_journal(&mut decoder, &setup).unwrap();
    cascade.update(&mut document, media.clone()).unwrap();
    for (class, changed) in [
        ("back", 1),
        ("back none", 1),
        ("ink", 31),
        ("ink variable", 31),
    ] {
        document.take_layout_changes();
        let old = document.computed_style(id(105)).unwrap();
        let edit = batch_bytes(&[record(Opcode::SetAttr, 100, CLASS, 0)], &[class]);
        document.apply_journal(&mut decoder, &edit).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        let changes = document.take_layout_changes();
        // An empty rule or a custom property changes nothing about the boxes.
        let expected = match class {
            "back none" | "ink variable" => [0, changed],
            _ => [changed, 0],
        };
        let counts = [&changes.styles, &changes.unseen].map(|nodes| nodes.len());
        assert_eq!(counts, expected, "{class}");
        let new = document.computed_style(id(105)).unwrap();
        assert_eq!(Arc::ptr_eq(&old, &new), changed == 1, "{class}");
    }
}

/// What is not displayed has no style, but an anchor above it looks at it.
#[test]
fn changes_in_a_hidden_element_reach_has_selectors() {
    const SHEET: u32 = 900;
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let hover = vellium_types::journal::ElementState::HOVER.bits();
    for edit in [
        record(Opcode::SetAttr, 102, CLASS, 0),
        record(Opcode::SetState, 102, hover, hover),
    ] {
        let (mut document, mut decoder, mut cascade) = load(&pack);
        let setup = [
            record(Opcode::CreateSheet, SHEET, u32::MAX, 0),
            record(Opcode::AdoptSheet, 1, SHEET, 0),
            record(Opcode::SheetInsert, SHEET, 0, 0),
            record(Opcode::SheetInsert, SHEET, 1, 1),
            record(Opcode::CreateElement, 100, 6, 1),
            record(Opcode::SetAttr, 100, CLASS, 2),
            record(Opcode::CreateElement, 101, 6, 1),
            record(Opcode::SetAttr, 101, CLASS, 3),
            record(Opcode::CreateElement, 102, 6, 1),
            record(Opcode::Insert, 101, 102, 0),
            record(Opcode::Insert, 100, 101, 0),
            record(Opcode::Insert, BODY, 100, CARD),
        ];
        let rules = [
            ".list:has(.c4, :hover) { width: 21px }",
            ".hidden { display: none }",
            "list",
            "hidden",
        ];
        document
            .apply_journal(&mut decoder, &batch_bytes(&setup, &rules))
            .unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        document
            .apply_journal(&mut decoder, &batch_bytes(&[edit], &["c4"]))
            .unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        assert_eq!(width(&document, 100), 21.0, "{edit:?}");
    }
}

/// An element that stops being displayed by a move of its own or of a slot
/// loses its style, and a class it gets meanwhile counts when it is back.
#[test]
fn elements_that_leave_the_flat_tree_or_go_into_hidden_ones_lose_their_styles() {
    const SHEET: u32 = 900;
    const HOST: u32 = 100;
    const LIGHT: u32 = 101;
    const HIDDEN: u32 = 102;
    const ROOT: u32 = 103;
    const SLOT: u32 = 104;
    const FALLBACK: u32 = 105;
    const WRAPPER: u32 = 106;
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let (mut document, mut decoder, mut cascade) = load(&pack);
    let mut update = |records: &[Record], strings: &[&str], shown: &[u32], gone: &[u32]| {
        document
            .apply_journal(&mut decoder, &batch_bytes(records, strings))
            .unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        for &node in shown {
            assert!(document.computed_style(id(node)).is_some(), "{node} shows");
        }
        for &node in gone {
            assert!(document.computed_style(id(node)).is_none(), "{node} hides");
        }
        document
            .computed_style(id(LIGHT))
            .map(|_| width(&document, LIGHT))
    };
    let setup = [
        record(Opcode::DefineAtom, 14, 3, 1),
        record(Opcode::CreateSheet, SHEET, u32::MAX, 0),
        record(Opcode::AdoptSheet, 1, SHEET, 0),
        record(Opcode::SheetInsert, SHEET, 0, 0),
        record(Opcode::SheetInsert, SHEET, 1, 1),
        record(Opcode::SheetInsert, SHEET, 2, 2),
        record(Opcode::CreateElement, HOST, 6, 1),
        record(Opcode::CreateElement, LIGHT, 6, 1),
        record(Opcode::SetAttr, LIGHT, CLASS, 5),
        record(Opcode::CreateElement, HIDDEN, 6, 1),
        record(Opcode::SetAttr, HIDDEN, CLASS, 4),
        record(Opcode::Insert, HOST, LIGHT, 0),
        record(Opcode::Insert, BODY, HOST, CARD),
        record(Opcode::Insert, BODY, HIDDEN, CARD),
    ];
    let strings = [
        ".one { width: 1px }",
        ".two { width: 2px }",
        ".hidden { display: none }",
        "slot",
        "hidden",
        "two",
    ];
    assert_eq!(update(&setup, &strings, &[LIGHT], &[]), Some(2.0));

    let attach = [
        record(Opcode::AttachShadow, ROOT, HOST, 0),
        record(Opcode::CreateElement, SLOT, 14, 1),
        record(Opcode::CreateElement, FALLBACK, 6, 1),
        record(Opcode::Insert, SLOT, FALLBACK, 0),
        record(Opcode::CreateElement, WRAPPER, 6, 1),
        record(Opcode::Insert, WRAPPER, SLOT, 0),
        record(Opcode::Insert, ROOT, WRAPPER, 0),
    ];
    update(&attach, &[], &[FALLBACK], &[LIGHT]);
    let assign = [
        record(Opcode::SetAttr, LIGHT, CLASS, 0),
        record(Opcode::AssignSlot, SLOT, 0, 0),
        record(Opcode::AssignSlot, SLOT, LIGHT, 0),
    ];
    assert_eq!(update(&assign, &["one"], &[LIGHT], &[FALLBACK]), Some(1.0));
    let clear = [record(Opcode::AssignSlot, SLOT, 0, 0)];
    update(&clear, &[], &[FALLBACK], &[LIGHT]);
    let two = [record(Opcode::SetAttr, LIGHT, CLASS, 0)];
    update(&two, &["two"], &[], &[LIGHT]);
    let assign = [
        record(Opcode::AssignSlot, SLOT, 0, 0),
        record(Opcode::AssignSlot, SLOT, LIGHT, 0),
    ];
    assert_eq!(update(&assign, &[], &[LIGHT], &[FALLBACK]), Some(2.0));

    // A slot that is no longer in the flat tree takes what it shows along.
    let cover = [record(Opcode::AttachShadow, 107, WRAPPER, 0)];
    update(&cover, &[], &[WRAPPER], &[SLOT, LIGHT]);

    let hide = [
        record(Opcode::AssignSlot, SLOT, 0, 0),
        record(Opcode::Remove, HOST, LIGHT, 0),
        record(Opcode::Insert, HIDDEN, LIGHT, 0),
    ];
    update(&hide, &[], &[], &[LIGHT]);
    let one = [record(Opcode::SetAttr, LIGHT, CLASS, 0)];
    update(&one, &["one"], &[], &[LIGHT]);
    let show = [record(Opcode::SetAttr, HIDDEN, CLASS, 0)];
    assert_eq!(update(&show, &[""], &[LIGHT], &[]), Some(1.0));
}

/// A tree that one batch makes and puts in has the styles of its place, also in
/// the older elements that the batch moved into it.
#[test]
fn a_tree_made_around_older_elements_is_styled() {
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let (mut document, mut decoder, mut cascade) = load(&pack);
    let setup = [
        record(Opcode::CreateSheet, 900, u32::MAX, 0),
        record(Opcode::AdoptSheet, 1, 900, 0),
        record(Opcode::SheetInsert, 900, 0, 0),
        record(Opcode::SheetInsert, 900, 1, 1),
        record(Opcode::SheetInsert, 900, 2, 2),
        record(Opcode::CreateElement, 100, 6, 1),
        record(Opcode::CreateElement, 101, 6, 1),
        record(Opcode::Insert, 100, 101, 0),
        record(Opcode::Insert, BODY, 100, CARD),
    ];
    let rules = [
        "div { width: 5px }",
        ".in div { width: 12px }",
        ".in div + div { width: 20px }",
    ];
    document
        .apply_journal(&mut decoder, &batch_bytes(&setup, &rules))
        .unwrap();
    cascade.update(&mut document, media.clone()).unwrap();
    assert_eq!([100, 101].map(|node| width(&document, node)), [5.0; 2]);
    let wrap = [
        record(Opcode::CreateElement, 200, 6, 1),
        record(Opcode::SetAttr, 200, CLASS, 0),
        record(Opcode::CreateElement, 201, 6, 1),
        record(Opcode::CreateElement, 202, 6, 1),
        record(Opcode::Insert, 201, 202, 0),
        record(Opcode::Insert, 200, 201, 0),
        record(Opcode::Remove, BODY, 100, 0),
        record(Opcode::Insert, 200, 100, 0),
        record(Opcode::Insert, BODY, 200, CARD),
    ];
    document
        .apply_journal(&mut decoder, &batch_bytes(&wrap, &["in"]))
        .unwrap();
    cascade.update(&mut document, media).unwrap();
    assert_eq!(
        [200, 201, 202, 100, 101].map(|node| width(&document, node)),
        [5.0, 12.0, 12.0, 20.0, 12.0]
    );
}

/// Rules that look at the first child, or at what was beside the parent, from
/// the sibling after a change.
#[test]
fn a_changed_child_list_restyles_siblings_by_what_was_first_and_around() {
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let insert = [
        record(Opcode::CreateElement, 200, 6, 1),
        record(Opcode::Insert, 100, 200, 1000),
    ];
    let remove = [record(Opcode::Remove, 100, 1000, 0)];
    let both = [
        record(Opcode::SetAttr, 300, CLASS, 0),
        record(Opcode::Remove, 100, 1000, 0),
    ];
    for (rule, edits, node, expected) in [
        (":first-child + div", &insert[..], 1002, 5.0),
        (":first-child + div", &remove[..], 1004, 12.0),
        (":not(:first-child) + div", &insert[..], 1002, 12.0),
        (":nth-child(1) + div + div", &insert[..], 1004, 5.0),
        (".a ~ .b", &both[..], 1006, 5.0),
    ] {
        let (mut document, mut decoder, mut cascade) = load(&pack);
        let mut setup = vec![
            record(Opcode::CreateSheet, 900, u32::MAX, 0),
            record(Opcode::AdoptSheet, 1, 900, 0),
            record(Opcode::SheetInsert, 900, 0, 0),
            record(Opcode::SheetInsert, 900, 1, 1),
            record(Opcode::CreateElement, 300, 6, 1),
            record(Opcode::SetAttr, 300, CLASS, 3),
            record(Opcode::CreateElement, 100, 6, 1),
            record(Opcode::SetAttr, 100, CLASS, 2),
            record(Opcode::Insert, BODY, 300, CARD),
            record(Opcode::Insert, BODY, 100, CARD),
        ];
        for row in (1000..1020).step_by(2) {
            let class = if row == 1000 { 4 } else { 5 };
            setup.push(record(Opcode::CreateElement, row, 6, 1));
            setup.push(record(Opcode::SetAttr, row, CLASS, class));
            setup.push(record(Opcode::Insert, 100, row, 0));
        }
        let base = ".list > div { width: 5px }";
        let tested = format!(".x + .list > {rule} {{ width: 12px }}");
        let setup = batch_bytes(&setup, &[base, &tested, "list", "x", "a", "b"]);
        document.apply_journal(&mut decoder, &setup).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        assert_ne!(width(&document, node), expected, "{rule} before");
        let edit = batch_bytes(edits, &["y"]);
        document.apply_journal(&mut decoder, &edit).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        assert_eq!(width(&document, node), expected, "{rule}");
    }
}

/// An element that moved has a lower number than the ones before it. It still
/// matches again after them.
#[test]
fn a_class_reaches_a_sibling_that_was_made_earlier() {
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let (mut document, mut decoder, mut cascade) = load(&pack);
    let mut setup = vec![
        record(Opcode::CreateSheet, 900, u32::MAX, 0),
        record(Opcode::AdoptSheet, 1, 900, 0),
        record(Opcode::SheetInsert, 900, 0, 0),
        record(Opcode::SheetInsert, 900, 1, 1),
        record(Opcode::CreateElement, 100, 6, 1),
        record(Opcode::Insert, BODY, 100, CARD),
    ];
    for node in [103, 102, 101] {
        setup.push(record(Opcode::CreateElement, node, 6, 1));
        setup.push(record(Opcode::Insert, 100, node, 0));
    }
    let rules = [
        "div { width: 5px }",
        ".x + div, .x + div + div { width: 12px }",
    ];
    document
        .apply_journal(&mut decoder, &batch_bytes(&setup, &rules))
        .unwrap();
    cascade.update(&mut document, media.clone()).unwrap();
    assert_eq!(width(&document, 102), 5.0);
    let edit = batch_bytes(&[record(Opcode::SetAttr, 103, CLASS, 0)], &["x"]);
    document.apply_journal(&mut decoder, &edit).unwrap();
    cascade.update(&mut document, media).unwrap();
    assert_eq!([101, 102].map(|node| width(&document, node)), [12.0; 2]);
}

/// Two links that keep the style they shared are not the same to the rules for
/// what is in them, once one of them has a state that the other has not.
#[test]
fn children_of_links_with_an_equal_style_are_matched_apart() {
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let hover = vellium_types::journal::ElementState::HOVER.bits();
    let (mut document, mut decoder, mut cascade) = load(&pack);
    let mut setup = vec![
        record(Opcode::DefineAtom, 14, 3, 1),
        record(Opcode::DefineAtom, 15, 4, 2),
        record(Opcode::CreateSheet, 900, u32::MAX, 0),
        record(Opcode::AdoptSheet, 1, 900, 0),
        record(Opcode::SheetInsert, 900, 0, 0),
        record(Opcode::SheetInsert, 900, 1, 1),
        record(Opcode::SheetInsert, 900, 2, 2),
        record(Opcode::CreateElement, 100, 6, 1),
        record(Opcode::Insert, BODY, 100, CARD),
        record(Opcode::CreateElement, 200, 7, 1),
    ];
    for (parent, child) in [(101, 111), (102, 112), (103, 113)] {
        setup.push(record(Opcode::CreateElement, parent, 14, 1));
        setup.push(record(Opcode::SetAttr, parent, 15, 5));
        setup.push(record(Opcode::CreateElement, child, 6, 1));
        setup.push(record(Opcode::Insert, parent, child, 0));
        setup.push(record(Opcode::Insert, 100, parent, 0));
    }
    let strings = [
        "div { width: 5px }",
        "a:hover > div { width: 12px }",
        "a:nth-child(9) { height: 1px }",
        "a",
        "href",
        "/",
    ];
    document
        .apply_journal(&mut decoder, &batch_bytes(&setup, &strings))
        .unwrap();
    cascade.update(&mut document, media.clone()).unwrap();
    let edits = [
        record(Opcode::SetState, 101, hover, hover),
        // It restyles all the elements beside it.
        record(Opcode::Insert, 100, 200, 101),
    ];
    for edit in edits {
        document
            .apply_journal(&mut decoder, &batch_bytes(&[edit], &[]))
            .unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        assert_eq!(
            [111, 112, 113].map(|node| width(&document, node)),
            [12.0, 5.0, 5.0]
        );
    }
}

/// A `:has()` in the rules of a shadow tree can stand below a `:host`.
#[test]
fn a_class_reaches_a_has_selector_below_a_host() {
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    for selector in [
        ":host span:has(+ .x)",
        ":host(:first-child) > span:has(~ .x)",
        ":host(div) :has(.x)",
        ":host > span:has(+ .x) > b",
    ] {
        let (mut document, mut decoder, mut cascade) = load(&pack);
        let setup = [
            record(Opcode::CreateSheet, 900, u32::MAX, 0),
            record(Opcode::SheetInsert, 900, 0, 0),
            record(Opcode::CreateElement, 100, 6, 1),
            record(Opcode::AttachShadow, 200, 100, 0),
            record(Opcode::AdoptSheet, 200, 900, 0),
            record(Opcode::CreateElement, 201, 7, 1),
            record(Opcode::CreateElement, 202, 8, 1),
            record(Opcode::CreateElement, 203, 7, 1),
            record(Opcode::Insert, 201, 202, 0),
            record(Opcode::Insert, 200, 201, 0),
            record(Opcode::Insert, 200, 203, 0),
            record(Opcode::Insert, BODY, 100, CARD),
        ];
        let rule = format!("{selector} {{ width: 12px }}");
        document
            .apply_journal(&mut decoder, &batch_bytes(&setup, &[&rule]))
            .unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        let (styled, changed) = match selector {
            ":host(div) :has(.x)" => (201, 202),
            ":host > span:has(+ .x) > b" => (202, 203),
            _ => (201, 203),
        };
        let mut set = |class: &str| {
            let edit = [record(Opcode::SetAttr, changed, CLASS, 0)];
            document
                .apply_journal(&mut decoder, &batch_bytes(&edit, &[class]))
                .unwrap();
            cascade.update(&mut document, media.clone()).unwrap();
            let css = document.computed_style(id(styled)).unwrap();
            css.computed_value_to_string(style::properties::PropertyDeclarationId::Longhand(
                style::properties::LonghandId::Width,
            ))
        };
        assert_eq!(set("x"), "12px", "{selector}");
        assert_eq!(set(""), "auto", "{selector}");
    }
}

/// A part of a selector for one element. `inside` is how deep it is in others.
fn random_compound(random: &mut dyn FnMut(u32) -> u32, inside: u32) -> String {
    const PLAIN: [&str; 9] = ["*", "*", "div", "span", ".a", ".a", ".b", ".c", ".d"];
    const PLACES: [&str; 14] = [
        ":first-child",
        ":first-child",
        ":last-child",
        ":only-child",
        ":nth-child(1)",
        ":nth-child(3)",
        ":nth-child(2n+1)",
        ":nth-child(-n+2)",
        ":nth-last-child(2)",
        ":nth-child(2 of .a)",
        ":first-of-type",
        ":last-of-type",
        ":nth-of-type(2)",
        ":empty",
    ];
    let mut compound = PLAIN[random(PLAIN.len() as u32) as usize].to_owned();
    match random(10) {
        0..=2 => compound += PLACES[random(PLACES.len() as u32) as usize],
        3 => compound += ":hover",
        4 | 5 if inside == 0 => {
            compound += [":not(", ":not(", ":is(", ":where("][random(4) as usize];
            compound += &random_selector(random, 1, 2);
            if random(3) == 0 {
                compound += ", ";
                compound += &random_selector(random, 1, 1);
            }
            compound.push(')');
        }
        6 if inside == 0 => {
            compound += ":has(";
            compound += ["", "> ", "+ ", "~ "][random(4) as usize];
            compound += &random_selector(random, 2, 2);
            compound.push(')');
        }
        _ => {}
    }
    compound
}

fn random_selector(random: &mut dyn FnMut(u32) -> u32, inside: u32, most: u32) -> String {
    const COMBINATORS: [&str; 7] = [" + ", " + ", " + ", " ~ ", " ~ ", " > ", " "];
    let mut selector = random_compound(random, inside);
    for _ in 0..random(most + 1) {
        selector += COMBINATORS[random(COMBINATORS.len() as u32) as usize];
        selector += &random_compound(random, inside);
    }
    selector
}

/// Some seeds have their rules in `@scope`. Takes no random number, so that the
/// others stay as they are.
fn in_scope(seed: u32, index: usize, rule: String) -> String {
    let bounds = [
        "(.a)",
        "(.a) to (.b)",
        "(.c > *, :nth-child(2)) to (:scope > .d)",
        "",
        "(:not(.b)) to (> :hover)",
    ];
    match seed % 7 {
        2 => format!("@scope {} {{ {rule} }}", bounds[index % bounds.len()]),
        _ => rule,
    }
}

fn style_seeds(usual: &str) -> (u32, u32) {
    let seeds = std::env::var("VELLIUM_STYLE_SEEDS").unwrap_or_else(|_| usual.into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    (from.parse().unwrap(), to.parse().unwrap())
}

/// Rules as a utility stylesheet has them, which every element is checked for
/// before it shares a style. Some match in a test's lists and most do not.
fn filler_rules() -> Vec<String> {
    let class = |index: u32| match index {
        0 => "a".to_owned(),
        1 => "b".to_owned(),
        _ => format!("z{index}"),
    };
    (0..24)
        .map(|index| match index % 2 {
            0 => format!(
                ":where(.{} > :not(:last-child)) {{ --f: {index} }}",
                class(index / 2)
            ),
            _ => format!(".{} > * + * {{ --f: {index} }}", class(index / 2)),
        })
        .collect()
}

/// A rule styles the elements that a query finds with its selector. The query
/// looks at each element by itself, without the filter of what its ancestors
/// have and without sharing styles.
#[test]
fn random_rules_style_what_a_query_finds() {
    use vellium_types::engine::{QueryValue, SelectMode};
    const FIRST: u32 = 100;
    const CLASSES: [&str; 6] = ["", "a", "b", "c", "a b", "c d"];
    let pack = fixture();
    let url = Url::parse("https://pack.test/index.html").unwrap().into();
    let (from, to) = style_seeds("0..150");
    let mut found = 0;
    for seed in from..to {
        let mut state = (seed + 1).wrapping_mul(0x9e37_79b9) | 1;
        let mut random = move |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % below
        };
        let selectors: Vec<String> = (0..20)
            .map(|_| {
                let selector = random_selector(&mut random, 1, 2);
                match random(4) {
                    0 => selector,
                    1 => format!(":is({selector})"),
                    2 => format!(
                        "{}:where({selector})",
                        ["", "div", ".a"][random(3) as usize]
                    ),
                    _ => format!(
                        ":where({selector}) {}",
                        ["> *", "+ *", "div"][random(3) as usize]
                    ),
                }
            })
            .collect();
        let rules: Vec<String> = selectors
            .iter()
            .enumerate()
            .map(|(index, selector)| format!("{selector} {{ --r{index}: 1 }}"))
            .collect();
        let fillers = filler_rules();
        let sheet: Vec<&str> = rules.iter().chain(&fillers).map(String::as_str).collect();
        let strings = [&CLASSES[..], &sheet].concat();
        let mut setup = vec![
            record(Opcode::CreateSheet, 900, u32::MAX, 0),
            record(Opcode::AdoptSheet, 1, 900, 0),
        ];
        for index in 0..sheet.len() as u32 {
            let text = CLASSES.len() as u32 + index;
            setup.push(record(Opcode::SheetInsert, 900, index, text));
        }
        let nodes = FIRST..FIRST + 40;
        for node in nodes.clone() {
            let parent = match node {
                FIRST => BODY,
                _ => FIRST + random((node - FIRST).min(8)),
            };
            let before = if parent == BODY { CARD } else { 0 };
            let class = random(CLASSES.len() as u32);
            setup.push(record(Opcode::CreateElement, node, 6 + random(2), 1));
            setup.push(record(Opcode::SetAttr, node, CLASS, class));
            setup.push(record(Opcode::Insert, parent, node, before));
        }
        let (mut document, mut decoder, mut cascade) = load(&pack);
        document
            .apply_journal(&mut decoder, &batch_bytes(&setup, &strings))
            .unwrap();
        cascade
            .update(&mut document, screen(800.0, 600.0, 1.0))
            .unwrap();
        for (index, selector) in selectors.iter().enumerate() {
            let query = document.select(id(1), selector, SelectMode::All, &url);
            let Ok(QueryValue::Nodes(matches)) = query else {
                panic!("{query:?} for {selector}");
            };
            found += matches.len();
            let name = style::Atom::from(format!("r{index}"));
            for node in nodes.clone().map(id) {
                let css = document.computed_style(node).unwrap();
                // Children inherit the property, so look for the rule itself.
                let own = css.rules.as_ref().unwrap().self_and_ancestors().any(|rule| {
                    rule.style_source().is_some_and(|source| {
                        let guard = document.style_lock().read();
                        let block = source.get().read_with(&guard);
                        block.declarations().iter().any(|declaration| {
                            matches!(declaration, style::properties::PropertyDeclaration::Custom(custom) if custom.name == name)
                        })
                    })
                });
                assert_eq!(
                    own,
                    matches.contains(&node),
                    "seed {seed}: {selector} on {node:?}"
                );
            }
        }
    }
    assert!(found > 60 * (to - from) as usize, "{found} matches");
}

/// Rules made of random selectors, on lists in lists with a shadow tree, give
/// after each batch of edits what a new document gives.
/// `VELLIUM_STYLE_SEEDS=100..200` runs other seeds than the usual few.
#[test]
fn random_sibling_selectors_match_a_fresh_cascade() {
    use style::properties::{LonghandId, PropertyDeclarationId};
    const SHEET: u32 = 900;
    const INNER_SHEET: u32 = 901;
    const SHADOW: u32 = 400;
    const SLOT: u32 = 402;
    const FIRST: u32 = 100;
    const HOST: u32 = 101;
    /// Each rule has one of its own, so that no rule hides another.
    const PROPERTIES: [(&str, LonghandId); 8] = [
        ("width", LonghandId::Width),
        ("height", LonghandId::Height),
        ("min-width", LonghandId::MinWidth),
        ("min-height", LonghandId::MinHeight),
        ("max-width", LonghandId::MaxWidth),
        ("max-height", LonghandId::MaxHeight),
        ("top", LonghandId::Top),
        ("left", LonghandId::Left),
    ];
    const CLASSES: [&str; 8] = ["", "a", "b", "c", "d", "a b", "c d", "a c"];
    let edit_strings = [&CLASSES[..], &["5px"]].concat();
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let hover = vellium_types::journal::ElementState::HOVER.bits();
    let (from, to) = style_seeds("0..60");
    let mut failures = Vec::new();
    let fillers = filler_rules();
    for seed in from..to {
        let mut state = (seed + 1).wrapping_mul(0x9e37_79b9) | 1;
        let mut random = move |below: u32| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state % below
        };
        let nodes: Vec<u32> = (FIRST..FIRST + 14 + random(16)).collect();
        let shadow = seed % 3 == 0;
        // Few rules, since one that restyles whole lists hides what the others
        // miss.
        let mut rules = Vec::new();
        for (index, (property, _)) in PROPERTIES.iter().enumerate() {
            if index > 0 && random(3) == 0 {
                break;
            }
            let mut selector = random_selector(&mut random, 0, 3);
            // No random number is taken for this, so other seeds stay as they are.
            match (seed % 5, index % 3) {
                (4, 0) => selector = format!(":is({selector})"),
                (4, 1) => selector = format!(":where({selector}) > *"),
                _ => {}
            }
            let inner = shadow && random(3) == 0;
            if inner && random(2) == 0 {
                let start = [":host(.a) > ", ":host ", ":host(:first-child) "];
                selector = start[random(3) as usize].to_owned() + &selector;
            } else if inner {
                selector = "slot::slotted(".to_owned();
                selector += &random_compound(&mut random, 1);
                selector.push(')');
            }
            let rule = format!("{selector} {{ {property}: 7px }}");
            rules.push((inner, in_scope(seed, index, rule)));
        }
        if seed % 4 == 3 {
            rules.extend(fillers.iter().map(|rule| (false, rule.clone())));
        }
        let mut strings: Vec<&str> = CLASSES.to_vec();
        let mut setup = vec![
            record(Opcode::CreateSheet, SHEET, u32::MAX, 0),
            record(Opcode::AdoptSheet, 1, SHEET, 0),
            record(Opcode::CreateSheet, INNER_SHEET, u32::MAX, 0),
        ];
        let mut counts = [0, 0];
        for (inner, rule) in &rules {
            let sheet = if *inner { INNER_SHEET } else { SHEET };
            let count = &mut counts[usize::from(*inner)];
            let text = strings.len() as u32;
            setup.push(record(Opcode::SheetInsert, sheet, *count, text));
            strings.push(rule);
            *count += 1;
        }
        // The test's own copy of where each node is.
        let mut children = std::collections::BTreeMap::<u32, Vec<u32>>::new();
        let mut parents = std::collections::BTreeMap::<u32, u32>::new();
        for &node in &nodes {
            let tag = if node <= HOST { 6 } else { 6 + random(2) };
            let class = random(CLASSES.len() as u32);
            let parent = match node {
                FIRST => BODY,
                HOST => FIRST,
                _ => FIRST + random((node - FIRST).min(5)),
            };
            let before = if parent == BODY { CARD } else { 0 };
            setup.push(record(Opcode::CreateElement, node, tag, 1));
            setup.push(record(Opcode::SetAttr, node, CLASS, class));
            setup.push(record(Opcode::Insert, parent, node, before));
            children.entry(parent).or_default().push(node);
            parents.insert(node, parent);
        }
        let inner: Vec<u32> = if shadow { (410..415).collect() } else { vec![] };
        if shadow {
            setup.extend([
                record(Opcode::DefineAtom, 14, strings.len() as u32, 1),
                record(Opcode::AttachShadow, SHADOW, HOST, 0),
                record(Opcode::AdoptSheet, SHADOW, INNER_SHEET, 0),
            ]);
            strings.push("slot");
            if random(2) == 0 {
                setup.push(record(Opcode::AdoptSheet, SHADOW, SHEET, 0));
            }
            for &node in inner.iter().chain([&SLOT]) {
                let tag = if node == SLOT { 14 } else { 6 + random(2) };
                setup.push(record(Opcode::CreateElement, node, tag, 1));
                setup.push(record(Opcode::SetAttr, node, CLASS, random(8)));
                setup.push(record(Opcode::Insert, SHADOW, node, 0));
                children.entry(SHADOW).or_default().push(node);
                parents.insert(node, SHADOW);
            }
            parents.insert(SHADOW, HOST);
        }
        for (atom, property) in [(31, "width"), (32, "top")] {
            setup.push(record(Opcode::DefineAtom, atom, strings.len() as u32, 3));
            strings.push(property);
        }
        let mut assigned = Vec::new();
        let mut assign = |children: &std::collections::BTreeMap<u32, Vec<u32>>,
                          records: &mut Vec<Record>| {
            let light = children.get(&HOST).cloned().unwrap_or_default();
            if shadow && light != assigned {
                records.push(record(Opcode::AssignSlot, SLOT, 0, 0));
                let each = light.iter();
                records.extend(each.map(|&node| record(Opcode::AssignSlot, SLOT, node, 0)));
                assigned = light;
            }
        };
        assign(&children, &mut setup);
        let mut batches = vec![batch_bytes(&setup, &strings)];
        let (mut document, mut decoder, mut cascade) = load(&pack);
        document.apply_journal(&mut decoder, &batches[0]).unwrap();
        cascade.update(&mut document, media.clone()).unwrap();
        let mut last = Vec::new();
        'steps: for step in 0..12 {
            let mut records = Vec::new();
            for _ in 0..=random(3) {
                let movable = &nodes[2..];
                let all = [movable, movable, &inner].concat();
                let node = all[random(all.len() as u32) as usize];
                match random(8) {
                    0..3 => {
                        let class = random(CLASSES.len() as u32);
                        let node = if random(5) == 0 {
                            FIRST + random(2)
                        } else {
                            node
                        };
                        records.push(record(Opcode::SetAttr, node, CLASS, class));
                        continue;
                    }
                    4 if random(2) == 0 => {
                        let value = [0, CLASSES.len() as u32][random(2) as usize];
                        records.push(Record {
                            flags: random(2) as u8 * STYLE_IMPORTANT,
                            ..record(Opcode::SetStyle, node, 31 + random(2), value)
                        });
                        continue;
                    }
                    3 => {
                        let value = random(2) * hover;
                        records.push(record(Opcode::SetState, node, hover, value));
                        continue;
                    }
                    _ => {}
                }
                if let Some(parent) = parents.remove(&node) {
                    records.push(record(Opcode::Remove, parent, node, 0));
                    children.get_mut(&parent).unwrap().retain(|&id| id != node);
                    if random(3) == 0 {
                        continue;
                    }
                }
                let parent = if inner.contains(&node) {
                    SHADOW
                } else {
                    nodes[random(6) as usize]
                };
                if std::iter::successors(Some(parent), |id| parents.get(id).copied())
                    .any(|id| id == node)
                {
                    continue;
                }
                let list = children.entry(parent).or_default();
                let index = random(list.len() as u32 + 1) as usize;
                let before = list.get(index).copied().unwrap_or(0);
                records.push(record(Opcode::Insert, parent, node, before));
                list.insert(index, node);
                parents.insert(node, parent);
            }
            assign(&children, &mut records);
            batches.push(batch_bytes(&records, &edit_strings));
            last.push(records);
            let batch = batches.last().unwrap();
            document.apply_journal(&mut decoder, batch).unwrap();
            // Some restyles take in more than one batch.
            if random(4) == 0 {
                continue;
            }
            cascade.update(&mut document, media.clone()).unwrap();
            let (mut fresh, mut fresh_decoder, mut fresh_cascade) = load(&pack);
            for batch in &batches {
                fresh.apply_journal(&mut fresh_decoder, batch).unwrap();
            }
            fresh_cascade.update(&mut fresh, media.clone()).unwrap();
            for &node in nodes.iter().chain(&inner) {
                let values = |document: &Document| {
                    let style = document.computed_style(id(node))?;
                    let name = PropertyDeclarationId::Longhand;
                    Some(PROPERTIES.map(|(_, id)| style.computed_value_to_string(name(id))))
                };
                let (edited, expected) = (values(&document), values(&fresh));
                if edited != expected {
                    let rules: Vec<_> = rules.iter().map(|(_, rule)| rule.as_str()).collect();
                    failures.push(format!(
                        "seed {seed}, step {step}, node {node}\n{}\nedited {edited:?}\nfresh  {expected:?}\nchildren {children:?}\nedits {last:?}",
                        rules.join("\n"),
                    ));
                    break 'steps;
                }
            }
            last.clear();
        }
    }
    let count = failures.len();
    assert!(count == 0, "{count} failed\n{}", failures.join("\n\n"));
}

/// A script reads a style one property at a time, so what no restyle gives an
/// element is computed once until something changes.
#[test]
fn styles_without_a_restyle_are_kept_until_the_next_change() {
    use style::selector_parser::PseudoElement;
    const SHEET: u32 = 900;
    const HIDDEN: u32 = 100;
    const INSIDE: u32 = 101;
    const SHOWN: u32 = 102;
    let pack = fixture();
    let media = screen(800.0, 600.0, 1.0);
    let (mut document, mut decoder, mut cascade) = load(&pack);
    let setup = [
        record(Opcode::CreateSheet, SHEET, u32::MAX, 0),
        record(Opcode::AdoptSheet, 1, SHEET, 0),
        record(Opcode::SheetInsert, SHEET, 0, 0),
        record(Opcode::SheetInsert, SHEET, 1, 1),
        record(Opcode::SheetInsert, SHEET, 2, 2),
        record(Opcode::CreateElement, HIDDEN, 6, 1),
        record(Opcode::SetAttr, HIDDEN, CLASS, 3),
        record(Opcode::CreateElement, INSIDE, 6, 1),
        record(Opcode::CreateElement, SHOWN, 6, 1),
        record(Opcode::Insert, HIDDEN, INSIDE, 0),
        record(Opcode::Insert, BODY, HIDDEN, CARD),
        record(Opcode::Insert, BODY, SHOWN, CARD),
    ];
    let rules = [
        ".hidden { display: none }",
        ".wide { width: 7px }",
        "@media (width < 500px) { .wide { width: 9px } }",
        "hidden",
    ];
    document
        .apply_journal(&mut decoder, &batch_bytes(&setup, &rules))
        .unwrap();
    cascade.update(&mut document, media.clone()).unwrap();
    let read = |cascade: &Cascade<'_>, document: &Document, node: u32, pseudo: Option<_>| {
        let style = || {
            cascade
                .computed_style(document, id(node), pseudo.as_ref())
                .unwrap()
        };
        let first = style();
        assert!(
            style::servo_arc::Arc::ptr_eq(&first, &style()),
            "{node} {pseudo:?} is computed twice"
        );
        let property = style::properties::PropertyDeclarationId::Longhand(
            style::properties::LonghandId::Width,
        );
        first.computed_value_to_string(property)
    };
    for (node, pseudo) in [
        (HIDDEN, None),
        (INSIDE, None),
        (INSIDE, Some(PseudoElement::Before)),
        (INSIDE, Some(PseudoElement::Marker)),
        (SHOWN, Some(PseudoElement::Before)),
    ] {
        assert_eq!(read(&cascade, &document, node, pseudo), "auto");
    }
    let wide = [record(Opcode::SetAttr, INSIDE, CLASS, 0)];
    document
        .apply_journal(&mut decoder, &batch_bytes(&wide, &["wide"]))
        .unwrap();
    cascade.update(&mut document, media).unwrap();
    assert_eq!(read(&cascade, &document, INSIDE, None), "7px");
    let small = screen(400.0, 600.0, 1.0);
    cascade.set_media(&document, small.clone());
    cascade.update(&mut document, small).unwrap();
    assert_eq!(read(&cascade, &document, INSIDE, None), "9px");
}

/// Rules for `::selection` often match every element of a page, so a restyle
/// must not make their styles.
#[test]
fn the_style_of_a_selection_is_only_made_when_asked_for() {
    use style::{color::AbsoluteColor, selector_parser::PseudoElement};
    let pack = fixture();
    let (mut doc, mut decoder, mut cascade) = load(&pack);
    let mut look = |sheet: &str| {
        let sheet = batch_bytes(&[record(Opcode::SetText, CSS, 0, 0)], &[sheet]);
        doc.apply_journal(&mut decoder, &sheet).unwrap();
        cascade.update(&mut doc, screen(800.0, 600.0, 1.0)).unwrap();
        [CARD, CHILD, UNRELATED].map(|node| {
            assert!(
                doc.pseudo_style(id(node), PseudoElement::Selection)
                    .is_none()
            );
            let css = cascade.selection_style(&doc, id(node))?;
            // It is the same one until the next change.
            let again = cascade.selection_style(&doc, id(node)).unwrap();
            assert!(Arc::ptr_eq(&css, &again));
            Some(*css.get_color())
        })
    };
    let [red, blue] =
        [[255, 0, 0], [0, 0, 255]].map(|[r, g, b]| AbsoluteColor::srgb_legacy(r, g, b, 1.0));
    let sheet = "::selection { color: red } .card::selection { color: blue }";
    assert_eq!(look(sheet), [Some(blue), Some(red), Some(red)]);
    assert_eq!(
        look(".card::selection { color: red }"),
        [Some(red), None, None]
    );
}

/// Sizes that go back and forth keep a scrollbar, but not while containers in
/// them still get their first size.
#[test]
fn a_size_comes_back_only_once_all_containers_have_theirs() {
    let pack = fixture();
    let (mut doc, mut decoder, mut cascade) = load(&pack);
    let sheet = "body, .card, .card > span { container-type: inline-size }";
    let sheet = batch_bytes(&[record(Opcode::SetText, CSS, 0, 0)], &[sheet]);
    doc.apply_journal(&mut decoder, &sheet).unwrap();
    doc.measure_containers();
    cascade.update(&mut doc, screen(800.0, 600.0, 1.0)).unwrap();
    let mut comes_back = |sizes: &[(u32, f32)]| {
        let sizes = sizes
            .iter()
            .map(|&(node, width)| (id(node), container_size(width, None)));
        cascade.resize_containers(&mut doc, sizes);
        doc.follow_containers(true);
        let repeats = doc.containers_repeat();
        cascade.restyle(&mut doc).unwrap();
        repeats
    };
    assert!(!comes_back(&[(BODY, 640.0)]));
    assert!(!comes_back(&[(BODY, 625.0), (CARD, 100.0)]));
    assert!(!comes_back(&[(BODY, 640.0), (CHILD, 100.0)]));
    assert!(comes_back(&[(BODY, 625.0)]));
}
