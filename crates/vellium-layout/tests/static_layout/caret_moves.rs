// SPDX-License-Identifier: MIT
//! A caret move reads the text around the caret, and gives what it gives with
//! all text of the document in reach.
use std::sync::mpsc::Receiver;

use vellium_assets::Pack;
use vellium_layout::{EditingPlatform, StaticDocument};
use vellium_types::{
    NodeId, Point,
    engine::{
        Affinity, CaretAlter, CaretDirection, CaretGranularity, CaretMove, CaretPosition,
        DocumentEngine, PointerUnit, Query,
    },
    render::{ResourceMessage, resource_channel},
};

use super::{
    BODY, Fixture,
    editor::{Edits, sentence},
    incremental::Random,
    query_tests::input,
};

const CSS: &str =
    "body{margin:0;font:16px/20px monospace;width:300px} p{margin:0 0 4px;min-height:20px}
    .pre{white-space:pre-wrap} .all{user-select:all} .none{user-select:none}
    .box{display:inline-block;padding:2px} .gone{display:none}";

fn id(raw: u32) -> NodeId {
    NodeId::from_raw(raw)
}

fn engine(
    pack: &Pack,
    platform: EditingPlatform,
) -> (StaticDocument<'_>, Receiver<ResourceMessage>) {
    let (send, updates) = resource_channel();
    let engine = StaticDocument::from_pack(pack, "https://app.test/".parse().unwrap(), send)
        .unwrap()
        .with_editing_platform(platform);
    (engine, updates)
}

/// An editor between other text. Returns the host, and every text and element
/// in the page with its number of positions.
fn page(random: &mut Random, blocks: usize) -> (Fixture, u32, Vec<(u32, u32)>) {
    let mut f = Fixture::new(CSS);
    let mut nodes = Vec::new();
    let text = |f: &mut Fixture, nodes: &mut Vec<_>, parent, value: &str| {
        f.text(parent, value);
        nodes.push((f.next, value.encode_utf16().count() as u32));
    };
    let mut parents = vec![BODY];
    let outside = f.element(BODY, "p", &[]);
    text(&mut f, &mut nodes, outside, &sentence(3, random.below(120)));
    let host = f.element(BODY, "div", &[("contenteditable", "true")]);
    let mut block_parent = host;
    for index in 0..blocks {
        if random.below(12) == 0 {
            block_parent = match random.below(3) {
                0 => f.element(host, "blockquote", &[]),
                1 => f.element(block_parent, "div", &[("contenteditable", "false")]),
                _ => host,
            };
        }
        let attrs: &[(&str, &str)] = match random.below(14) {
            0 => &[("dir", "rtl")],
            1 => &[("class", "pre")],
            2 => &[("class", "none")],
            3 => &[("class", "gone")],
            4 => &[("contenteditable", "false")],
            _ => &[],
        };
        let block = f.element(block_parent, "p", attrs);
        parents.push(block);
        for part in 0..random.below(5) {
            let words = sentence(index + part, 1 + random.below(14));
            match random.below(9) {
                0 => {
                    let mark = f.element(block, "b", &[]);
                    text(&mut f, &mut nodes, mark, &words);
                    parents.push(mark);
                }
                1 => {
                    f.element(block, "br", &[]);
                }
                2 => {
                    let class = random.pick(&["box", "all", "none", "gone"]);
                    let inside = f.element(block, "span", &[("class", class)]);
                    text(&mut f, &mut nodes, inside, &words);
                    parents.push(inside);
                }
                3 => {
                    let island = f.element(block, "span", &[("contenteditable", "false")]);
                    text(&mut f, &mut nodes, island, "island");
                }
                4 => text(
                    &mut f,
                    &mut nodes,
                    block,
                    "One. Two!  \u{5d0}\u{5d1}\u{5d2} e\u{301}\n\nlast ",
                ),
                _ => text(&mut f, &mut nodes, block, &format!("{words}. ")),
            }
        }
        if random.below(4) == 0 {
            text(&mut f, &mut nodes, block_parent, "\n  ");
        }
    }
    let outside = f.element(BODY, "p", &[]);
    text(&mut f, &mut nodes, outside, &sentence(5, random.below(120)));
    nodes.extend(parents.into_iter().map(|node| (node, 0)));
    (f, host, nodes)
}

#[test]
fn a_move_gives_what_it_gives_with_all_text_indexed() {
    use {CaretDirection as D, CaretGranularity as G};
    for seed in 0..24 {
        let mut random = Random(seed);
        let blocks = 4 + random.below(90);
        let (f, host, nodes) = page(&mut random, blocks);
        let pack = f.pack();
        let platform = random.pick(&[
            EditingPlatform::Unix,
            EditingPlatform::Mac,
            EditingPlatform::Windows,
        ]);
        let (mut near, _near) = engine(&pack, platform);
        let (all, _all) = engine(&pack, platform);
        let mut all = all.with_full_layout(true);
        let mut edits = Edits::new();
        let point = |random: &mut Random| {
            let (node, length) = random.pick(&nodes);
            CaretPosition {
                node: id(node),
                offset: random.below(length as usize + 2) as u32,
                affinity: random.pick(&[Affinity::Upstream, Affinity::Downstream]),
            }
        };
        let mut from = point(&mut random);
        for step in 0..160 {
            if step % 5 == 0 {
                // An edit elsewhere drops what was indexed.
                let (node, _) = *nodes.iter().rfind(|node| node.1 != 0).unwrap();
                edits.set_text(node, &sentence(step, 6));
                edits.flush(&mut [&mut near, &mut all]);
            }
            if random.below(4) == 0 {
                from = point(&mut random);
            }
            let anchor = match random.below(3) {
                0 => point(&mut random),
                _ => from,
            };
            let request = CaretMove {
                anchor,
                from,
                scope: random.pick(&[Some(id(host)), Some(id(host)), None]),
                alter: random.pick(&[CaretAlter::Move, CaretAlter::Extend]),
                direction: random.pick(&[
                    D::Forward,
                    D::Backward,
                    D::Left,
                    D::Right,
                    D::Up,
                    D::Down,
                ]),
                granularity: random.pick(&[
                    G::Character,
                    G::Character,
                    G::Word,
                    G::Sentence,
                    G::Line,
                    G::Line,
                    G::Paragraph,
                    G::LineBoundary,
                    G::SentenceBoundary,
                    G::ParagraphBoundary,
                    G::DocumentBoundary,
                ]),
                x_hint: random.pick(&[None, Some(70.0)]),
            };
            let query = Query::CaretMove(request);
            let [a, b] = [&mut near, &mut all].map(|e| e.query(&input(), query).unwrap());
            assert_eq!(
                format!("{a:?}"),
                format!("{b:?}"),
                "seed {seed}: {request:?}"
            );
            if let vellium_types::engine::QueryValue::CaretMove(Some(moved)) = a {
                from = moved.focus;
            }
            let query = Query::SelectionAtHit {
                hit: from.node,
                point: Point {
                    x: random.below(300) as f32,
                    y: random.below(1500) as f32,
                },
                unit: random.pick(&[PointerUnit::Word, PointerUnit::Paragraph]),
                anchor: None,
            };
            let [a, b] = [&mut near, &mut all].map(|e| e.query(&input(), query).unwrap());
            assert_eq!(format!("{a:?}"), format!("{b:?}"), "seed {seed}: {query:?}");
        }
    }
}

#[test]
fn a_move_from_either_end_of_a_long_paragraph_indexes_that_one() {
    let mut f = Fixture::new(CSS);
    let host = f.element(BODY, "div", &[("contenteditable", "true")]);
    let pack = f.pack();
    let (mut engine, _updates) = engine(&pack, EditingPlatform::Unix);
    let mut edits = Edits::new();
    let texts: Vec<u32> = (0..600)
        .map(|index| {
            let block = edits.create("p");
            let words = if index == 300 { 1500 } else { 12 };
            let text = edits.create_text(&sentence(index, words));
            edits.insert(block, text, 0);
            edits.insert(host, block, 0);
            text
        })
        .collect();
    let end = sentence(300, 1500).encode_utf16().count() as u32;
    for (offset, direction) in [
        (0, CaretDirection::Left),
        (3, CaretDirection::Right),
        (end, CaretDirection::Right),
        (end, CaretDirection::Left),
    ] {
        edits.set_text(texts[10], &sentence(2, 12));
        edits.flush(&mut [&mut engine]);
        let from = CaretPosition {
            node: id(texts[300]),
            offset,
            affinity: Affinity::Downstream,
        };
        let request = CaretMove {
            anchor: from,
            from,
            scope: Some(id(host)),
            alter: CaretAlter::Move,
            direction,
            granularity: CaretGranularity::Character,
            x_hint: None,
        };
        engine.query(&input(), Query::CaretMove(request)).unwrap();
        let size = engine.caret_index_size();
        assert!(size < end as usize + 900, "{offset} {direction:?}: {size}");
    }
}

#[test]
fn a_move_indexes_the_text_around_the_caret() {
    use {CaretDirection as D, CaretGranularity as G};
    let mut f = Fixture::new(CSS);
    let host = f.element(BODY, "div", &[("contenteditable", "true")]);
    let pack = f.pack();
    let (mut engine, _updates) = engine(&pack, EditingPlatform::Unix);
    let mut edits = Edits::new();
    let texts: Vec<u32> = (0..1500)
        .map(|index| {
            let block = edits.create("p");
            let text = edits.create_text(&sentence(index, 12));
            edits.insert(block, text, 0);
            edits.insert(host, block, 0);
            text
        })
        .collect();
    let mut size = |from: NodeId, direction, granularity| {
        edits.set_text(texts[700], &sentence(2, 12));
        edits.flush(&mut [&mut engine]);
        let from = CaretPosition {
            node: from,
            offset: 3,
            affinity: Affinity::Downstream,
        };
        engine
            .query(
                &input(),
                Query::CaretMove(CaretMove {
                    anchor: from,
                    from,
                    scope: Some(id(host)),
                    alter: CaretAlter::Move,
                    direction,
                    granularity,
                    x_hint: None,
                }),
            )
            .unwrap();
        engine.caret_index_size()
    };
    for (direction, granularity) in [
        (D::Right, G::Character),
        (D::Left, G::Word),
        (D::Down, G::Line),
        (D::Up, G::Line),
        (D::Forward, G::LineBoundary),
        (D::Forward, G::DocumentBoundary),
        (D::Backward, G::DocumentBoundary),
    ] {
        for text in [texts[0], texts[750], texts[1499]] {
            let size = size(id(text), direction, granularity);
            let limit = if granularity == G::Character {
                900
            } else {
                3000
            };
            assert!(
                (1..limit).contains(&size),
                "{granularity:?} {direction:?}: {size}"
            );
        }
    }
}
