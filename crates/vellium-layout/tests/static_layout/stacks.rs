// SPDX-License-Identifier: MIT
//! Random edits to long stacks of blocks give an engine that updates its
//! layout the same fragments as one that lays out from scratch.
//!
//! `VELLIUM_LAYOUT_SEEDS=100..200` runs other seeds than the usual few.
use vellium_layout::StaticDocument;
use vellium_types::{
    NodeId,
    engine::{DocumentEngine, Query},
    render::resource_channel,
};

use super::{
    Fixture,
    editor::{Edits, sentence},
    incremental::{Random, dump},
    query_tests::input,
};

const CSS: &str = "
    body { margin: 0; font: 15px/20px sans-serif }
    #scroll { height: 400px; overflow: auto }
    #stack > div { margin: 0 }
    .pad { padding: 3px 2px; border: 1px solid #888 }
    .rtl { direction: rtl } .scroller { height: 300px; overflow: auto }
    .nested > div > div { margin: 4px 0 }
";

const HEIGHTS: [&str; 6] = ["19.2px", "13.333px", "0", "40px", "25.5px", "7.75px"];
const MARGINS: [&str; 6] = ["0", "-6px", "3.5px", "8px", "12.5px", "0"];

/// How the stack's parent and children differ from plain blocks.
#[derive(Clone, Copy, Debug)]
struct Variant {
    margins: bool,
    nested: bool,
    scroller: bool,
    rtl: bool,
}

const VARIANTS: [Variant; 5] = [
    Variant {
        margins: false,
        nested: false,
        scroller: false,
        rtl: false,
    },
    Variant {
        margins: true,
        nested: false,
        scroller: false,
        rtl: false,
    },
    Variant {
        margins: true,
        nested: true,
        scroller: false,
        rtl: false,
    },
    Variant {
        margins: true,
        nested: false,
        scroller: true,
        rtl: false,
    },
    Variant {
        margins: true,
        nested: true,
        scroller: true,
        rtl: true,
    },
];

fn style(random: &mut Random, variant: Variant) -> String {
    let mut style = format!("height: {}", random.pick(&HEIGHTS));
    if variant.margins {
        let (top, bottom) = (random.pick(&MARGINS), random.pick(&MARGINS));
        style += &format!("; margin: {top} 8px {bottom}");
    }
    if variant.rtl {
        style += &format!("; width: {}px", 100 + random.below(200));
    }
    style
}

/// Creates one block and returns it with the Text node inside it, if any.
fn block(edits: &mut Edits, random: &mut Random, variant: Variant) -> (u32, Option<u32>) {
    let node = edits.create("div");
    let mut text = None;
    if random.below(3) == 0 {
        let inner = edits.create_text(&sentence(random.below(100), 1 + random.below(30)));
        edits.insert(node, inner, 0);
        text = Some(inner);
        if variant.margins {
            edits.attribute(node, "style", "margin: 5px 0");
        }
    } else {
        edits.attribute(node, "style", &style(random, variant));
        if variant.nested {
            for _ in 0..random.below(3) {
                let inner = edits.create("div");
                edits.attribute(inner, "style", &style(random, variant));
                edits.insert(node, inner, 0);
            }
        }
    }
    (node, text)
}

fn run(seed: u64, variant: Variant) {
    let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let pack = Fixture::new(CSS).pack();
    let engine = |full| {
        let (send, updates) = resource_channel();
        std::mem::forget(updates);
        StaticDocument::from_pack(&pack, "https://app.test/index.html".parse().unwrap(), send)
            .unwrap()
            .with_visible_scrollbars(true)
            .with_full_layout(full)
    };
    let (mut updated, mut reference) = (engine(false), engine(true));
    let frame = input();
    let mut edits = Edits::new();
    let scroll = edits.element(super::BODY, "div", &[("id", "scroll")]);
    let classes = [
        variant.nested.then_some("nested"),
        variant.scroller.then_some("scroller"),
        variant.rtl.then_some("rtl"),
    ];
    let class = classes
        .iter()
        .flatten()
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
    let stack = edits.element(scroll, "div", &[("id", "stack"), ("class", &class)]);
    let mut blocks: Vec<(u32, Option<u32>)> = Vec::new();
    for _ in 0..100 + random.below(150) {
        let created = block(&mut edits, &mut random, variant);
        edits.insert(stack, created.0, 0);
        blocks.push(created);
    }
    let mut log = vec![format!("{variant:?} with {} blocks", blocks.len())];
    for step in 0..40 {
        for _ in 0..=random.below(2) {
            let index = random.below(blocks.len());
            let (node, text) = blocks[index];
            match random.below(7) {
                0..=2 => {
                    log.push(format!("style {node}"));
                    let value = style(&mut random, variant);
                    edits.attribute(node, "style", &value);
                }
                3 => {
                    let created = block(&mut edits, &mut random, variant);
                    log.push(format!("insert {} before {node}", created.0));
                    edits.insert(stack, created.0, node);
                    blocks.insert(index, created);
                }
                4 if blocks.len() > 1 => {
                    log.push(format!("remove {node}"));
                    edits.remove(stack, node);
                    blocks.remove(index);
                }
                5 => {
                    let class = ["", "pad"][random.below(2)];
                    log.push(format!("class {node} = {class:?}"));
                    edits.attribute(node, "class", class);
                }
                _ => {
                    if let Some(text) = text {
                        log.push(format!("text {text}"));
                        edits.set_text(text, &sentence(random.below(100), 1 + random.below(30)));
                    }
                }
            }
        }
        edits.flush(&mut [&mut updated, &mut reference]);
        updated.update_layout(&frame).unwrap();
        reference.update_layout(&frame).unwrap();
        let (a, b) = (dump(updated.snapshot().0), dump(reference.snapshot().0));
        let metrics = |engine: &mut StaticDocument<'_>| {
            [scroll, stack].map(|node| {
                format!(
                    "{:?}",
                    engine.query(&frame, Query::BoxMetrics(NodeId::from_raw(node)))
                )
            })
        };
        if a != b || metrics(&mut updated) != metrics(&mut reference) {
            let line = a.lines().zip(b.lines()).position(|(a, b)| a != b);
            panic!(
                "seed {seed}, step {step}, first differing fragment {line:?}\n{}\n{:?}\n{:?}",
                log.join("\n"),
                metrics(&mut updated),
                metrics(&mut reference)
            );
        }
    }
}

#[test]
fn random_edits_to_block_stacks_match_a_full_layout() {
    let seeds = std::env::var("VELLIUM_LAYOUT_SEEDS").unwrap_or_else(|_| "0..1".into());
    let (from, to) = seeds.split_once("..").expect("a range of seeds");
    for seed in from.parse().unwrap()..to.parse().unwrap() {
        for variant in VARIANTS {
            run(seed, variant);
        }
    }
}
