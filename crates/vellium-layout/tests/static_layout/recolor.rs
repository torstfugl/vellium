// SPDX-License-Identifier: MIT
//! Random colors, cursors and custom properties on pages with drawings,
//! selected and highlighted text and a caret, which the random edits in
//! `rebuild.rs` leave out, give what a full layout gives.
//!
//! `VELLIUM_RECOLOR_SEEDS=100..200` runs other seeds than the usual few.
use std::fmt::Write;

use vellium_layout::StaticDocument;
use vellium_types::engine::{DocumentEngine, Query};

use super::{
    BODY, Fixture,
    accessibility::engine,
    editor::{Edits, sentence},
    incremental::{Random, dump},
    query_tests::input,
};

const SVG: &str = "http://www.w3.org/2000/svg";

const CSS: &str = "
    body { margin: 0; font: 15px/1.5 sans-serif }
    ::selection { color: var(--ink); background-color: var(--mark, yellow) }
    ::highlight(found) { color: var(--ink, red); background-color: currentcolor }
    .line { border-bottom: 2px solid; padding: 0 2px }
    .own { color: green } .ink { color: var(--ink, teal) }
    .under { text-decoration: underline } .move { position: relative; top: 2px }
    .flex { display: flex } .block { display: inline-block } .through { display: contents }
    .shade { box-shadow: 1px 1px; background: linear-gradient(currentcolor, red) }
    .veil { mask: linear-gradient(currentcolor, #0004) var(--at, 0 0) }
    .cut { width: 60px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap }
    .gen::before { content: 'x'; display: flex; color: var(--ink); outline: 1px solid }
    .gen::after { content: 'after'; border: 1px solid }
    .item { display: list-item; margin-left: 20px } .item::marker { color: var(--ink) }
    .paint { fill: currentcolor; stroke: var(--ink) }";

const CLASSES: [&str; 17] = [
    "", "", "line", "own", "ink", "under", "move", "flex", "block", "through", "shade", "cut",
    "gen", "item", "paint", "own line", "veil",
];

const VALUES: [(&str, &[&str]); 8] = [
    (
        "color",
        &["red", "blue", "rgb(1 2 3 / 40%)", "var(--ink)", "inherit"],
    ),
    ("cursor", &["wait", "pointer"]),
    ("pointer-events", &["none", "auto", "inherit"]),
    ("caret-color", &["red", "currentcolor", "auto"]),
    ("--ink", &["purple", "orange"]),
    ("--mark", &["pink", "currentcolor"]),
    ("--at", &["3px 4px", "center / 50% no-repeat"]),
    (
        "mask-image",
        &["none", "conic-gradient(currentcolor, red)", "unset"],
    ),
];

fn run(pack: &vellium_assets::Pack, seed: u64) -> Result<(), String> {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut updated = engine(pack);
    let mut reference = engine(pack).with_full_layout(true);
    let mut edits = Edits::new();
    let host = edits.element(
        BODY,
        "div",
        &[("contenteditable", "true"), ("tabindex", "0")],
    );
    let (mut parents, mut elements) = (vec![BODY, host, host], vec![BODY, host]);
    let mut drawn = Vec::new();
    let (mut texts, mut inside) = (Vec::new(), Vec::new());
    let mut log = String::new();
    for index in 0..6 + random.below(20) {
        let parent = random.pick(&parents);
        let class = random.pick(&CLASSES);
        let kind = random.below(8);
        if kind == 0 || kind == 1 && !drawn.is_empty() {
            let (parent, tag) = if kind == 0 {
                (parent, "svg")
            } else {
                (random.pick(&drawn), random.pick(&["g", "rect", "g"]))
            };
            let size = [("width", "20"), ("height", "20"), ("class", class)];
            let node = edits.element_in(SVG, parent, tag, &size);
            if tag != "rect" {
                drawn.push(node);
                let shape = [("width", "9"), ("height", "9"), ("fill", "currentColor")];
                elements.push(edits.element_in(SVG, node, "rect", &shape));
            }
            elements.push(node);
            writeln!(log, "{node} <{tag}> in {parent} class '{class}'").unwrap();
            continue;
        }
        if kind < 5 {
            let node = edits.text(parent, &sentence(index, 1 + random.below(9)));
            // The body is above the host, whose own text can have its caret.
            let held = std::iter::successors(Some(parent), |&up| {
                edits
                    .inserted
                    .iter()
                    .find(|pair| pair.1 == up)
                    .map(|pair| pair.0)
            });
            if held.into_iter().any(|up| up == host) {
                inside.push(node);
            }
            texts.push(node);
            writeln!(log, "{node} text in {parent}").unwrap();
            continue;
        }
        let tag = random.pick(&["div", "p", "span", "span", "b", "li", "button"]);
        let node = edits.element(parent, tag, &[("class", class)]);
        parents.push(node);
        elements.push(node);
        writeln!(log, "{node} <{tag}> in {parent} class '{class}'").unwrap();
    }
    let frame = input();
    for step in 0..12 {
        match random.below(6) {
            0 if texts.len() > 1 => {
                let (a, b) = (random.pick(&texts), random.pick(&texts));
                // An anchor after the focus is no order that the DOM sends.
                if a != b || random.below(2) == 0 {
                    edits.select((a, 0), (b, 1));
                    writeln!(log, "{step}: select {a} {b}").unwrap();
                }
            }
            1 if !inside.is_empty() => {
                let text = random.pick(&inside);
                edits.record(vellium_types::journal::Opcode::Focus, host, 0, 0);
                let ime = (random.below(3) == 0).then_some([0, 1]);
                edits.select_in(host, (text, 1), (text, 1), true, ime);
                writeln!(log, "{step}: caret {text} {ime:?}").unwrap();
            }
            2 if !texts.is_empty() => {
                let text = random.pick(&texts);
                edits.flush(&mut [&mut updated, &mut reference]);
                let ranges = format!("[[\"found\",{text},0,{text},1]]");
                for engine in [&mut updated, &mut reference] {
                    let query = Query::SetHighlights {
                        document: engine.snapshot().1.document(),
                        ranges: &ranges,
                    };
                    engine.query(&frame, query).unwrap();
                }
                writeln!(log, "{step}: highlight {text}").unwrap();
            }
            _ => {}
        }
        for _ in 0..=random.below(2) {
            let node = random.pick(&elements);
            if random.below(12) == 0 {
                let inert = random.below(2) == 0;
                if inert {
                    edits.attribute(node, "inert", "");
                } else {
                    edits.remove_attribute(node, "inert");
                }
                writeln!(log, "{step}: {node} inert {inert}").unwrap();
                continue;
            }
            if random.below(8) == 0 {
                let class = random.pick(&CLASSES);
                edits.attribute(node, "class", class);
                writeln!(log, "{step}: {node} class '{class}'").unwrap();
                continue;
            }
            let (name, values) = random.pick(&VALUES);
            let value = if random.below(4) == 0 {
                ""
            } else {
                random.pick(values)
            };
            edits.inline_style(node, name, value);
            writeln!(log, "{step}: {node} {name}: {value}").unwrap();
        }
        edits.flush(&mut [&mut updated, &mut reference]);
        let shown = |engine: &mut StaticDocument<'_>| {
            engine.update_layout(&frame).unwrap();
            dump(engine.snapshot().0)
        };
        let (a, b) = (shown(&mut updated), shown(&mut reference));
        if a != b {
            let line = a.lines().zip(b.lines()).find(|(a, b)| a != b);
            let apart = line.map(|(a, b)| {
                let at = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count();
                let part = |of: &str| {
                    of.chars()
                        .take(60)
                        .chain("...".chars())
                        .chain(of.chars().skip(at.saturating_sub(60)).take(160))
                        .collect::<String>()
                };
                format!("updated {}\nfull    {}", part(a), part(b))
            });
            return Err(format!("seed {seed}\n{log}{}", apart.unwrap_or_default()));
        }
    }
    Ok(())
}

#[test]
fn colors_reach_drawings_and_what_is_painted_over_text() {
    let pack = Fixture::new(CSS).pack();
    let seeds = std::env::var("VELLIUM_RECOLOR_SEEDS").unwrap_or_else(|_| "0..30".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    let failures: Vec<_> = (from.parse::<u64>().unwrap()..to.parse().unwrap())
        .filter_map(|seed| run(&pack, seed).err())
        .collect();
    let count = failures.len();
    assert!(
        count == 0,
        "{count}\n{}",
        failures[..count.min(3)].join("\n\n")
    );
}
